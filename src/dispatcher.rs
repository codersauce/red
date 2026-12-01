//! Synchronous request and response channels used by the plugin host bridge.
//!
//! [`Dispatcher`] exposes independently clonable channel endpoints behind a shared
//! receiver lock. The current global plugin dispatcher assumes its channels remain
//! connected for the process lifetime; send, blocking receive, and poisoned-lock
//! failures therefore panic rather than representing recoverable plugin errors.

use std::sync::{mpsc, Arc, Mutex, Weak};

struct Envelope<T> {
    payload: T,
    generation: Option<Weak<()>>,
}
impl<T> Envelope<T> {
    fn live(self) -> Option<T> {
        self.generation
            .is_none_or(|weak| weak.strong_count() != 0)
            .then_some(self.payload)
    }
}

#[allow(unused)]
/// Paired synchronous channels for host requests and their responses.
pub struct Dispatcher<T, U> {
    request_tx: mpsc::Sender<Envelope<T>>,
    request_rx: Arc<Mutex<mpsc::Receiver<Envelope<T>>>>,
    response_tx: mpsc::Sender<U>,
    response_rx: Arc<Mutex<mpsc::Receiver<U>>>,
}

#[allow(unused)]
impl<T, U> Default for Dispatcher<T, U> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T, U> Dispatcher<T, U> {
    /// Creates empty request and response channels.
    pub fn new() -> Self {
        let (request_tx, request_rx) = mpsc::channel();
        let (response_tx, response_rx) = mpsc::channel();

        Self {
            request_tx,
            request_rx: Arc::new(Mutex::new(request_rx)),
            response_tx,
            response_rx: Arc::new(Mutex::new(response_rx)),
        }
    }

    /// Enqueues a request.
    ///
    /// The process-lifetime dispatcher treats a disconnected receiver as a programming
    /// error and panics.
    pub fn send_request(&self, request: T) {
        self.send_scoped(request, None);
    }

    pub(crate) fn send_scoped(&self, payload: T, generation: Option<Weak<()>>) {
        self.request_tx
            .send(Envelope {
                payload,
                generation,
            })
            .unwrap();
    }

    /// Blocks until the next request arrives.
    ///
    /// A disconnected channel or poisoned receiver lock panics.
    pub fn recv_request(&self) -> T {
        let rx = self.request_rx.lock().unwrap();
        loop {
            if let Some(v) = rx.recv().unwrap().live() {
                return v;
            }
        }
    }

    /// Returns the next request without blocking.
    ///
    /// Empty and disconnected channels both return `None`; a poisoned lock panics.
    pub fn try_recv_request(&self) -> Option<T> {
        let rx = self.request_rx.lock().unwrap();
        loop {
            if let Some(v) = rx.try_recv().ok()?.live() {
                return Some(v);
            }
        }
    }

    /// Enqueues a response, panicking if its receiver has disconnected.
    pub fn send_response(&self, response: U) {
        self.response_tx.send(response).unwrap();
    }

    /// Blocks until the next response arrives.
    ///
    /// A disconnected channel or poisoned receiver lock panics.
    pub fn recv_response(&self) -> U {
        self.response_rx.lock().unwrap().recv().unwrap()
    }
}
