extern crate portal_lib as portal;
use criterion::{criterion_group, criterion_main, Criterion};
use portal::{Direction, Portal, DEFAULT_PORT, NO_PROGRESS_CALLBACK};
use std::error::Error;
use std::fs::File;
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use tempdir::TempDir;

const SIZE: u64 = 100_000_000;

/// Stops the relay when the benchmark ends, even if it fails
struct Relay(Child);

impl Drop for Relay {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start_relay() -> Relay {
    // If something else has the port, we would measure that instead
    assert!(
        TcpStream::connect(("127.0.0.1", DEFAULT_PORT)).is_err(),
        "port {} is already in use",
        DEFAULT_PORT
    );
    let mut relay = Relay(
        Command::new(env!("CARGO_BIN_EXE_portal-relay"))
            .env("RUST_LOG", "error")
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    for _ in 0..50 {
        thread::sleep(Duration::from_millis(100));
        if let Some(status) = relay.0.try_wait().unwrap() {
            panic!("the relay exited: {}", status);
        }
        if TcpStream::connect(("127.0.0.1", DEFAULT_PORT)).is_ok() {
            return relay;
        }
    }
    panic!("the relay did not start");
}

/// Connect to the relay and pair with the peer that uses the same id
fn connect(direction: Direction, id: &str) -> Result<(Portal, TcpStream), Box<dyn Error>> {
    let mut stream = TcpStream::connect(("127.0.0.1", DEFAULT_PORT))?;
    let mut portal = Portal::init(direction, id.to_string(), "test".to_string())?;
    portal.handshake(&mut stream)?;
    Ok((portal, stream))
}

/// The relay turns a receiver away if the sender is not there yet, so retry
fn connect_receiver(id: &str) -> (Portal, TcpStream) {
    for _ in 0..500 {
        if let Ok(connected) = connect(Direction::Receiver, id) {
            return connected;
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("the receiver was not paired");
}

/// Encrypt, relay, decrypt & store one file. The sender, the receiver and
/// the relay share this machine, so this is not a network measurement.
fn bench_transfer(c: &mut Criterion) {
    let _relay = start_relay();
    let tmp_dir = TempDir::new("sending").unwrap();
    let out_dir = TempDir::new("receiving").unwrap();
    let path = tmp_dir.path().join("testfile.raw");
    File::create(&path).unwrap().set_len(SIZE).unwrap();
    let mut session = 0;

    let mut group = c.benchmark_group("relay");
    group.measurement_time(Duration::from_secs(60));
    group.sample_size(10);
    group.bench_function("transfer 100M", |b| {
        b.iter_custom(|iters| {
            let mut total_time = Duration::ZERO;
            for _i in 0..iters {
                session += 1;
                total_time += transfer(format!("bench-{}", session), &path, out_dir.path());
            }
            total_time
        })
    });
    group.finish();
}

/// Returns the time from the handshake's end until the file is stored
fn transfer(id: String, path: &Path, out_dir: &Path) -> Duration {
    let path = path.to_path_buf();
    let sender_id = id.clone();
    let sender = thread::spawn(move || {
        let (mut portal, mut stream) = connect(Direction::Sender, &sender_id).unwrap();
        portal
            .send_file(&mut stream, &path, NO_PROGRESS_CALLBACK)
            .unwrap();
        // Keep the connection open until the receiver has everything
        stream
    });

    let (mut portal, mut stream) = connect_receiver(&id);
    let start = Instant::now();
    let metadata = portal
        .recv_file(&mut stream, out_dir, None, NO_PROGRESS_CALLBACK)
        .unwrap();
    let elapsed = start.elapsed();
    assert_eq!(metadata.filesize, SIZE);
    drop(sender.join().unwrap());
    elapsed
}

criterion_group!(benches, bench_transfer);
criterion_main!(benches);
