//! A slow reader must not make the relay spin or lose the end of the data.
#![cfg(target_os = "linux")]
use portal_lib::protocol::{ConnectMessage, Direction, PortalMessage};
use portal_lib::DEFAULT_PORT;
use std::io::{Read, Write};
use std::net::TcpStream;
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

impl Relay {
    /// CPU time used so far, in clock ticks (normally 100 per second)
    fn cpu_ticks(&self) -> u64 {
        let stat = std::fs::read_to_string(format!("/proc/{}/stat", self.0.id())).unwrap();
        let fields: Vec<&str> = stat.rsplit(") ").next().unwrap().split(' ').collect();
        fields[11].parse::<u64>().unwrap() + fields[12].parse::<u64>().unwrap()
    }
}

fn join(direction: Direction) -> TcpStream {
    for _ in 0..50 {
        if let Ok(mut stream) = TcpStream::connect(("127.0.0.1", DEFAULT_PORT)) {
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            PortalMessage::Connect(ConnectMessage {
                id: "slow-receiver".into(),
                direction,
            })
            .send(&mut stream)
            .unwrap();
            return stream;
        }
        sleep(Duration::from_millis(100));
    }
    panic!("the relay did not start");
}

/// Send more than all buffers hold, let it stall, then read everything
fn check(relay: &Relay, mut from: TcpStream, mut to: TcpStream) {
    let data: Vec<u8> = (0..30_000_000u32).map(|i| (i % 251) as u8).collect();
    let expected = data.clone();
    let mut keep_open = from.try_clone().unwrap();
    let writer = spawn(move || from.write_all(&data).unwrap());
    sleep(Duration::from_secs(1));

    let before = relay.cpu_ticks();
    sleep(Duration::from_secs(2));
    let used = relay.cpu_ticks() - before;
    assert!(used < 40, "used {} ticks while nothing could move", used);

    let mut received = vec![0; expected.len()];
    to.read_exact(&mut received).unwrap();
    assert!(received == expected, "the data changed in transit");
    writer.join().unwrap();
    keep_open.flush().unwrap();
}

#[test]
fn slow_reader_in_either_direction() {
    let relay = Relay(
        Command::new(env!("CARGO_BIN_EXE_portal-relay"))
            .spawn()
            .unwrap(),
    );
    for reverse in [false, true] {
        let mut sender = join(Direction::Sender);
        sleep(Duration::from_millis(300));
        let mut receiver = join(Direction::Receiver);
        PortalMessage::recv(&mut sender).unwrap();
        PortalMessage::recv(&mut receiver).unwrap();
        if reverse {
            check(&relay, receiver, sender);
        } else {
            check(&relay, sender, receiver);
        }
    }
}
