use mio::Token;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// How long a client may stay connected before sending its request. This is
/// generous because `portal recv` connects first and only then asks the user
/// to type the passphrase.
pub const MAX_WAIT: Duration = Duration::from_secs(5 * 60);

/// How many clients may be in that state at once. Beyond this the one that has
/// waited longest is dropped, so that new clients are always served.
pub const MAX_WAITING: usize = 512;

/// Clients that are connected but have not sent a request yet. They are
/// watched by the event loop and do not occupy a registration thread.
pub struct Waiting<T> {
    clients: HashMap<Token, (T, Instant)>,
}

impl<T> Waiting<T> {
    pub fn new() -> Self {
        Self {
            clients: HashMap::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.clients.is_empty()
    }

    /// Add a client, returning the one it displaced if the limit was reached
    pub fn insert(&mut self, token: Token, client: T, now: Instant) -> Option<T> {
        let mut displaced = None;
        if self.clients.len() >= MAX_WAITING {
            let oldest = self
                .clients
                .iter()
                .min_by_key(|(_, (_, since))| *since)
                .map(|(token, _)| *token);
            displaced = oldest.and_then(|token| self.take(token));
        }
        self.clients.insert(token, (client, now));
        displaced
    }

    /// Remove and return a client, if it was waiting
    pub fn take(&mut self, token: Token) -> Option<T> {
        self.clients.remove(&token).map(|(client, _)| client)
    }

    /// Drop every client that has waited too long, returning how many
    pub fn expire(&mut self, now: Instant) -> usize {
        let before = self.clients.len();
        self.clients
            .retain(|_, (_, since)| now.duration_since(*since) < MAX_WAIT);
        before - self.clients.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expires_only_old_clients() {
        let start = Instant::now();
        let mut waiting = Waiting::new();
        waiting.insert(Token(1), "old", start);
        waiting.insert(Token(2), "new", start + MAX_WAIT / 2);

        assert_eq!(waiting.expire(start + MAX_WAIT / 2), 0);
        assert_eq!(waiting.expire(start + MAX_WAIT), 1);
        assert_eq!(waiting.take(Token(1)), None);
        assert_eq!(waiting.take(Token(2)), Some("new"));
        assert!(waiting.is_empty());
    }

    #[test]
    fn displaces_the_oldest_when_full() {
        let start = Instant::now();
        let mut waiting = Waiting::new();
        for i in 0..MAX_WAITING {
            let now = start + Duration::from_millis(i as u64);
            assert_eq!(waiting.insert(Token(i), i, now), None);
        }
        let displaced = waiting.insert(Token(MAX_WAITING), MAX_WAITING, start + MAX_WAIT);
        assert_eq!(displaced, Some(0));
        assert_eq!(waiting.clients.len(), MAX_WAITING);
    }
}
