extern crate portal_lib as portal;
use criterion::{criterion_group, criterion_main, Criterion};
use portal::{Direction, Portal};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

/// Run one side of a session: SPAKE2 key exchange & key confirmation
fn handshake(direction: Direction, mut stream: TcpStream) {
    let mut portal = Portal::init(direction, "id".to_string(), "test".to_string()).unwrap();
    portal.handshake(&mut stream).unwrap();
}

/// Time until both peers hold a confirmed key. The peers are connected
/// directly over loopback, so neither the relay nor a network is included.
fn bench_handshake(c: &mut Criterion) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();

    c.bench_function("handshake", |b| {
        b.iter_custom(|iters| {
            let mut total_time = Duration::ZERO;
            for _i in 0..iters {
                // Each session needs a new connection
                let sender_stream = TcpStream::connect(addr).unwrap();
                let (receiver_stream, _) = listener.accept().unwrap();
                sender_stream.set_nodelay(true).unwrap();
                receiver_stream.set_nodelay(true).unwrap();

                // Begin timing after the setup is done
                let start = Instant::now();
                let sender = thread::spawn(move || handshake(Direction::Sender, sender_stream));
                handshake(Direction::Receiver, receiver_stream);
                sender.join().unwrap();
                total_time += start.elapsed();
            }
            total_time
        })
    });
}

criterion_group!(benches, bench_handshake);
criterion_main!(benches);
