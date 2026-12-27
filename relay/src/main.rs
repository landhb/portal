extern crate portal_lib as portal;

use env_logger::Env;
use mio::net::{TcpListener, TcpStream};
use mio::{Events, Poll, PollOpt, Ready, Token};
use mio_extras::channel::channel;
use os_pipe::{PipeReader, PipeWriter};
use portal::Direction;
use std::cell::RefCell;
use std::collections::HashMap;
use std::error::Error;
use std::fs::OpenOptions;
use std::net::SocketAddr;
use std::rc::Rc;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};
use structopt::StructOpt;
use threadpool::ThreadPool;

#[macro_use]
extern crate lazy_static;

mod handlers;
mod networking;

extern crate env_logger;

mod protocol;
mod waiting;

use protocol::register;
use waiting::Waiting;

// Some tokens to allow us to identify which event is for which socket.
const SERVER: Token = Token(0);
const CHANNEL: Token = Token(1);

/* From the cloudfare blog:
 * There is no "good" splice buffer size. Anecdotical evidence
 * says that it should be no larger than 512KiB since this is
 * the max we can expect realistically to fit into cpu
 * cache. */
const MAX_SPLICE_SIZE: usize = 512 * 1024;

lazy_static! {
    static ref PENDING_ENDPOINTS: Mutex<HashMap<String, Endpoint>> = Mutex::new(HashMap::new());
}

#[derive(Debug)]
pub struct Endpoint {
    id: String,
    dir: portal::Direction,
    stream: TcpStream,
    peer_writer: Option<PipeWriter>,
    peer_reader: Option<PipeReader>,
    has_peer: bool,
    interest: Ready, // the events we currently ask the kernel for
    time_added: SystemTime,
}

#[derive(Debug)]
pub struct EndpointPair {
    sender: Endpoint,
    sender_token: Token,

    receiver: Endpoint,
    receiver_token: Token,
}

#[derive(Debug, StructOpt)]
#[structopt(name = "portal-relay", about = "A relay for Portal.")]
struct Opt {
    /// Activate daemon mode
    /// short and long flags (-b, --background)
    #[structopt(short, long)]
    background: bool,
}

fn daemonize() -> Result<(), Box<dyn Error>> {
    use daemonize::Daemonize;

    let stdout = OpenOptions::new()
        .append(true)
        .create(true)
        .open("/tmp/relay.out")?;
    let stderr = OpenOptions::new()
        .append(true)
        .create(true)
        .open("/tmp/relay.err")?;

    let daemonize = Daemonize::new()
        .pid_file("/tmp/relay.pid")
        .chown_pid_file(false)
        .working_directory("/tmp")
        .umask(0o777)
        .stdout(stdout) // Redirect stdout to `/tmp/relay.out`.
        .stderr(stderr); // Redirect stderr to `/tmp/relay.err`.

    Ok(daemonize.start()?)
}

/// Ask only for events that can be acted on. While data for the peer is stuck in
/// the pipe we stop reading from this endpoint, and instead wait for the peer to
/// become writable. Otherwise the unread data would wake us up in a busy loop.
fn update_interest(
    poll: &Poll,
    token: Token,
    endpoint: &mut Endpoint,
    peer: &Endpoint,
) -> std::io::Result<()> {
    let mut interest = Ready::empty();
    if !handlers::has_pending(peer) {
        interest |= Ready::readable();
    }
    if handlers::has_pending(endpoint) {
        interest |= Ready::writable();
    }
    if interest == endpoint.interest {
        return Ok(());
    }

    // The kernel always reports hangups. Report them once while paused, they
    // are handled when reading resumes.
    let opts = if interest.is_empty() {
        PollOpt::edge()
    } else {
        PollOpt::level()
    };
    poll.reregister(&endpoint.stream, token, interest, opts)?;
    endpoint.interest = interest;
    Ok(())
}

// increment the polling token by one
// for each new client connection
pub fn next(current: &mut Token) -> Token {
    let next = current.0;
    current.0 += 1;
    Token(next)
}

fn main() -> Result<(), Box<dyn Error>> {
    let opt = Opt::from_args();

    // Only daemonize if given --background
    if opt.background {
        daemonize()?;
    }

    // Initialize logging
    env_logger::Builder::from_env(Env::default().default_filter_or("info"))
        .default_format()
        .format_target(false)
        .init();

    log::info!("Starting portal relay");

    // Create a poll instance.
    let poll = Poll::new()?;

    // Create storage for events.
    let mut events = Events::with_capacity(128);

    // Setup the server socket.
    let addr = format!("0.0.0.0:{}", portal::DEFAULT_PORT).parse()?;
    let server = TcpListener::bind(&addr)?;

    log::info!("Listening on {}", addr);

    // Start listening for incoming connections.
    poll.register(&server, SERVER, Ready::readable(), PollOpt::edge())?;

    // Pre-allocate a few registration threads
    let thread_pool = ThreadPool::new(4);

    // Create a channel to receive pairs from threads
    let (tx, rx) = channel::<EndpointPair>();
    poll.register(&rx, CHANNEL, Ready::readable(), PollOpt::edge())?;

    // Active endpoint pairs
    let id_lookup: Rc<RefCell<HashMap<Token, String>>> = Rc::new(RefCell::new(HashMap::new()));
    let endpoints: Rc<RefCell<HashMap<String, EndpointPair>>> =
        Rc::new(RefCell::new(HashMap::new()));

    // Connected clients that have not sent their request yet
    let mut waiting: Waiting<(TcpStream, SocketAddr)> = Waiting::new();

    let mut unique_token = Token(CHANNEL.0 + 1);

    // Start an event loop.
    loop {
        // Poll Mio for events, blocking until we get an event. While clients are
        // waiting, also wake up regularly to drop those that waited too long.
        let timeout = if waiting.is_empty() {
            None
        } else {
            Some(Duration::from_secs(5))
        };
        poll.poll(&mut events, timeout)?;

        let expired = waiting.expire(Instant::now());
        if expired > 0 {
            log::info!("Dropped {} connections that never sent a request", expired);
        }

        // Process each event.
        for event in events.iter() {
            match event.token() {
                /*
                 * Accept incoming connections, and wait in this loop until they send
                 * their request. A client can take minutes to do that, for example
                 * while its user types the passphrase.
                 */
                SERVER => loop {
                    // If this is an event for the server, it means a connection
                    // is ready to be accepted.
                    let (connection, addr) = match server.accept() {
                        Ok((s, addr)) => (s, addr),
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            // go back to polling for connections
                            break;
                        }
                        Err(e) => {
                            return Err(Box::new(e));
                        }
                    };

                    log::debug!("[+] New connection from {:?}", addr);

                    let token = next(&mut unique_token);
                    poll.register(&connection, token, Ready::readable(), PollOpt::level())?;
                    if waiting
                        .insert(token, (connection, addr), Instant::now())
                        .is_some()
                    {
                        log::warn!("Too many idle connections, dropped the oldest");
                    }
                },
                /*
                 * When a worker thread has completed pairing two peers, the EndpointPair
                 * will be sent over an MPSC channel to be added to the list of file descriptors
                 * we're polling
                 */
                CHANNEL => {
                    while let Ok(mut pair) = rx.try_recv() {
                        pair.sender_token = next(&mut unique_token);
                        pair.receiver_token = next(&mut unique_token);

                        poll.register(
                            &pair.sender.stream,
                            pair.sender_token,
                            Ready::readable(),
                            PollOpt::level(),
                        )?;
                        poll.register(
                            &pair.receiver.stream,
                            pair.receiver_token,
                            Ready::readable(),
                            PollOpt::level(),
                        )?;
                        pair.sender.interest = Ready::readable();
                        pair.receiver.interest = Ready::readable();

                        // Both pipes already hold the initial messages
                        update_interest(
                            &poll,
                            pair.sender_token,
                            &mut pair.sender,
                            &pair.receiver,
                        )?;
                        update_interest(
                            &poll,
                            pair.receiver_token,
                            &mut pair.receiver,
                            &pair.sender,
                        )?;

                        id_lookup
                            .borrow_mut()
                            .entry(pair.sender_token)
                            .or_insert_with(|| pair.sender.id.clone());
                        id_lookup
                            .borrow_mut()
                            .entry(pair.receiver_token)
                            .or_insert_with(|| pair.sender.id.clone());
                        endpoints
                            .borrow_mut()
                            .entry(pair.sender.id.clone())
                            .or_insert_with(|| pair);
                    }
                }
                /*
                 * Any other events indicate there is data we need to channel between two TCP connections
                 * at this time we primarily use splice() to do that
                 */
                token => {
                    // A waiting client sent its request (or went away). Use the
                    // threadpool to handle it without blocking the main loop
                    if let Some((connection, addr)) = waiting.take(token) {
                        poll.deregister(&connection)?;
                        let tx_new = tx.clone();
                        thread_pool.execute(move || match register(addr, connection, tx_new) {
                            Ok(_) => {}
                            Err(_e) => {
                                log::error!("Error creating portal: {}", _e);
                            }
                        });
                        continue;
                    }

                    let mut ref_endpoints = endpoints.borrow_mut();
                    let lookup = id_lookup.borrow();

                    let id = match lookup.get(&token) {
                        Some(id) => id,
                        None => {
                            continue;
                        }
                    }
                    .clone();

                    // get the EndpointPair that generated the event
                    let pair = match ref_endpoints.get_mut(&id) {
                        Some(p) => p,
                        None => {
                            continue;
                        }
                    };

                    drop(lookup);

                    // determine which Endpoint triggered the event
                    let (side, endpoint, peer, peer_token) = match token {
                        x if x == pair.sender_token => (
                            Direction::Sender,
                            &mut pair.sender,
                            &mut pair.receiver,
                            pair.receiver_token,
                        ),
                        x if x == pair.receiver_token => (
                            Direction::Receiver,
                            &mut pair.receiver,
                            &mut pair.sender,
                            pair.sender_token,
                        ),
                        _ => {
                            continue;
                        }
                    };

                    log::debug!("[{:.6}] {:?} Event: {:?}", id, side, event);

                    let mut done = false;

                    // if we received data on this endpoint, splice it to the peer
                    if event.readiness().is_readable() {
                        done = handlers::tcp_splice(endpoint, peer)?;
                    }

                    // if we got a writable event, then there is pending data in the intermediary pipe
                    if event.readiness().is_writable() {
                        done |= handlers::drain_pipe(endpoint)?;
                    }

                    // Pause or resume reading on either side, unless one is gone already
                    if !done && endpoint.has_peer {
                        update_interest(&poll, token, endpoint, peer)?;
                        update_interest(&poll, peer_token, peer, endpoint)?;
                    }

                    log::debug!("[{:.6}] Handler finished. Done: {:?}", id, done);

                    // If this connection is finished, or our peer has disconnected
                    // shutdown the connection
                    if done {
                        // There may still be some data in the Receiver's pipe, drain it
                        // before closing the peer connection. We must register for writeable
                        // events in case the Receiver's socket is still blocking.
                        // A remaining Sender may be paused, resume it so that it notices.
                        if endpoint.has_peer {
                            let (interest, opts) = match side {
                                Direction::Sender => (Ready::writable(), PollOpt::edge()),
                                Direction::Receiver => (Ready::readable(), PollOpt::level()),
                            };
                            match poll.reregister(&peer.stream, peer_token, interest, opts) {
                                Ok(_) => {}
                                Err(e) => {
                                    log::error!("[{:.6}] Error: {:?}", id, e);
                                }
                            }
                        }

                        log::info!(
                            "[{:.6}] Removing {:?} connection",
                            endpoint.id,
                            endpoint.dir
                        );

                        // Shutdown this endpoint
                        poll.deregister(&endpoint.stream)?;
                        let id = id_lookup.borrow_mut().remove(&token);
                        _ = endpoint.stream.shutdown(std::net::Shutdown::Both); // ignore shutdown errors

                        // close the write end of the pipe, otherwise splice() will continually
                        // return EWOULDBLOCK intead of knowing when there is no data left
                        let old_writer = endpoint.peer_writer.take();
                        drop(old_writer);

                        // indicate to the peer that this endpoint is gone
                        peer.has_peer = false;

                        // If our peer is also gone, remove the entire EndpointPair
                        if !endpoint.has_peer {
                            let _ = ref_endpoints.remove(&id.unwrap_or_else(|| "none".to_string()));
                        }
                    }
                }
            }
        }
    }
}
