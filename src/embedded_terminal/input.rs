//! What waits to reach a program, which may never read it.

use std::{
    collections::VecDeque,
    io::Write,
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

/// Bytes written at a time, and so the most that still arrives after [`Input::clear`].
const PIECE: usize = 512;
/// A write that takes this long waits for the program to read.
const STUCK: Duration = Duration::from_millis(50);

#[derive(Default)]
struct Queue {
    chunks: VecDeque<Vec<u8>>,
    waiting: usize,
    /// Set while a piece is being written.
    writing: Option<Instant>,
    closed: bool,
}

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The editor's end. The writer stops once this is dropped and the queue is empty.
pub(super) struct Input(Arc<Shared>);

/// The end that a thread of its own writes from, because a write can block.
pub(super) struct Writer(Arc<Shared>);

impl Input {
    pub(super) fn new() -> (Self, Writer) {
        let shared = Arc::new(Shared::default());
        (Self(shared.clone()), Writer(shared))
    }

    /// Queues `bytes`, or drops them if they would make more than `limit` wait.
    pub(super) fn push(&self, bytes: Vec<u8>, limit: usize) {
        let mut queue = self.0.lock();
        if queue.closed || bytes.is_empty() || queue.waiting + bytes.len() > limit {
            return;
        }
        queue.waiting += bytes.len();
        queue.chunks.push_back(bytes);
        self.0.changed.notify_one();
    }

    /// Whether the program has stopped reading.
    pub(super) fn is_stuck(&self) -> bool {
        self.0
            .lock()
            .writing
            .is_some_and(|since| since.elapsed() >= STUCK)
    }

    /// Drops everything that is not being written yet.
    pub(super) fn clear(&self) {
        let mut queue = self.0.lock();
        queue.chunks.clear();
        queue.waiting = 0;
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        self.0.lock().closed = true;
        self.0.changed.notify_one();
    }
}

impl Writer {
    /// The next piece to write, or `None` when nothing will come any more.
    fn next(&self) -> Option<Vec<u8>> {
        let mut queue = self.0.lock();
        queue.writing = None;
        while queue.chunks.is_empty() {
            if queue.closed {
                return None;
            }
            queue = self
                .0
                .changed
                .wait(queue)
                .unwrap_or_else(PoisonError::into_inner);
        }
        queue.writing = Some(Instant::now());
        let chunk = queue.chunks.front_mut()?;
        let rest = chunk.split_off(chunk.len().min(PIECE));
        let piece = std::mem::replace(chunk, rest);
        if chunk.is_empty() {
            queue.chunks.pop_front();
        }
        queue.waiting -= piece.len();
        Some(piece)
    }

    pub(super) fn run(self, mut program: impl Write) {
        while let Some(piece) = self.next() {
            let written = program.write_all(&piece).and_then(|()| program.flush());
            if written.is_err() {
                self.0.lock().closed = true;
                return;
            }
        }
    }

    /// Everything queued now, in place of writing it.
    #[cfg(test)]
    pub(super) fn take(&self) -> Vec<u8> {
        let mut queue = self.0.lock();
        queue.waiting = 0;
        queue.chunks.drain(..).flatten().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_program_does_not_read_is_limited_and_can_be_dropped() {
        let (input, writer) = Input::new();
        for _ in 0..1000 {
            input.push(vec![b'a'; 700], 10_000);
        }
        // Someone who types may have more waiting than the answers do.
        input.push(b"typed".to_vec(), 20_000);
        assert!(!input.is_stuck());
        assert_eq!(writer.next().unwrap(), [b'a'; PIECE]);
        std::thread::sleep(STUCK);
        assert!(input.is_stuck());
        let rest = writer.take();
        assert_eq!(rest.len(), 14 * 700 - PIECE + 5);
        assert!(rest.ends_with(b"typed"));

        input.push(b"rm".to_vec(), 10);
        input.clear();
        input.push(b"ls".to_vec(), 10);
        drop(input);
        assert_eq!(writer.next().unwrap(), b"ls");
        assert_eq!(writer.next(), None);
    }

    #[test]
    fn a_long_chunk_is_written_whole_and_in_order() {
        let (input, writer) = Input::new();
        let long: Vec<u8> = (0..5000).map(|byte| (byte % 251) as u8).collect();
        input.push(long.clone(), usize::MAX);
        input.push(b"end".to_vec(), usize::MAX);
        drop(input);
        let mut written = Vec::new();
        writer.run(&mut written);
        assert_eq!(written, [long, b"end".to_vec()].concat());
    }
}
