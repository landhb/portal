//! Clients that connect without sending anything must not affect others.
use portal_lib::{Direction, Portal, TransferInfoBuilder, DEFAULT_PORT};
use std::error::Error;
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command};
use std::thread::{sleep, spawn};
use std::time::Duration;

struct Relay(Child);

impl Drop for Relay {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn connect() -> TcpStream {
    for _ in 0..50 {
        if let Ok(stream) = TcpStream::connect(("127.0.0.1", DEFAULT_PORT)) {
            let timeout = Some(Duration::from_secs(20));
            stream.set_read_timeout(timeout).unwrap();
            stream.set_write_timeout(timeout).unwrap();
            return stream;
        }
        sleep(Duration::from_millis(100));
    }
    panic!("the relay did not start");
}

fn portal(direction: Direction) -> Portal {
    Portal::init(direction, "id".into(), "password".into()).unwrap()
}

fn send(path: &Path) -> Result<(), String> {
    let run = || -> Result<(), Box<dyn Error>> {
        let mut stream = connect();
        let mut portal = portal(Direction::Sender);
        portal.handshake(&mut stream)?;
        let info = TransferInfoBuilder::new().add_file(path)?.finalize();
        for (fullpath, _) in portal.outgoing(&mut stream, &info)? {
            portal.send_file(&mut stream, fullpath, None::<fn(usize)>)?;
        }
        Ok(())
    };
    run().map_err(|e| e.to_string())
}

#[test]
fn transfer_works_beside_idle_connections() {
    let _relay = Relay(
        Command::new(env!("CARGO_BIN_EXE_portal-relay"))
            .spawn()
            .unwrap(),
    );

    // More than the relay has registration threads
    let _idle: Vec<TcpStream> = (0..32).map(|_| connect()).collect();

    // `portal recv` connects before asking for the passphrase
    let mut receiver_stream = connect();

    let dir = std::env::temp_dir().join(format!("portal-relay-test-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("out")).unwrap();
    let file = dir.join("data.bin");
    let data: Vec<u8> = (0..5_000_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(&file, &data).unwrap();

    let source = file.clone();
    let sender = spawn(move || send(&source));
    sleep(Duration::from_secs(1));

    let mut receiver = portal(Direction::Receiver);
    receiver.handshake(&mut receiver_stream).unwrap();
    let accept: Option<fn(&portal_lib::TransferInfo) -> bool> = None;
    for metadata in receiver.incoming(&mut receiver_stream, accept).unwrap() {
        receiver
            .recv_file(
                &mut receiver_stream,
                &dir.join("out"),
                Some(&metadata),
                None::<fn(usize)>,
            )
            .unwrap();
    }

    sender.join().unwrap().unwrap();
    let received = std::fs::read(dir.join("out/data.bin")).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(received == data, "the file changed in transit");
}
