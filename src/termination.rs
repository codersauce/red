//! Ends the editor in order when the system or another program tells it to stop.
//!
//! Without a handler, SIGTERM, SIGHUP and SIGINT end the process at once and leave the
//! terminal in raw mode on the editor's screen. The handlers only leave a note. The event
//! loop reads it, gives the terminal back and writes the recovery snapshot. A thread does
//! the first part if the loop doesn't react in time.

#[cfg(unix)]
mod unix {
    use std::{
        io,
        sync::atomic::{AtomicI32, Ordering},
        time::Duration,
    };

    use nix::sys::signal::{raise, signal as set_handler, SigHandler, Signal};
    use tokio::signal::unix::{signal, SignalKind};

    /// How long the editor may take to end by itself.
    const GRACE: Duration = Duration::from_secs(5);

    static REQUESTED: AtomicI32 = AtomicI32::new(0);

    /// Starts to listen. `restore` gives the terminal back if the editor hangs.
    pub fn watch(restore: fn()) -> io::Result<()> {
        let mut terminate = signal(SignalKind::terminate())?;
        let mut hangup = signal(SignalKind::hangup())?;
        let mut interrupt = signal(SignalKind::interrupt())?;
        tokio::spawn(async move {
            loop {
                let number = tokio::select! {
                    _ = terminate.recv() => Signal::SIGTERM,
                    _ = hangup.recv() => Signal::SIGHUP,
                    _ = interrupt.recv() => Signal::SIGINT,
                };
                if REQUESTED.swap(number as i32, Ordering::Relaxed) != 0 {
                    // The second request doesn't wait any longer.
                    restore();
                    end_now(number);
                }
                std::thread::spawn(move || {
                    std::thread::sleep(GRACE);
                    restore();
                    end_now(number);
                });
            }
        });
        Ok(())
    }

    /// Whether the editor was told to end.
    pub fn requested() -> bool {
        REQUESTED.load(Ordering::Relaxed) != 0
    }

    /// After the editor has cleaned up, ends the process with the signal that it got, so
    /// that its parent sees the real reason.
    pub fn finish() {
        if let Ok(number) = Signal::try_from(REQUESTED.load(Ordering::Relaxed)) {
            end_now(number);
        }
    }

    fn end_now(number: Signal) -> ! {
        // SAFETY: this restores the default action and installs no Rust handler.
        let _ = unsafe { set_handler(number, SigHandler::SigDfl) };
        let _ = raise(number);
        std::process::exit(128 + number as i32)
    }
}

#[cfg(unix)]
pub use unix::{finish, requested, watch};

#[cfg(not(unix))]
pub fn watch(_restore: fn()) -> std::io::Result<()> {
    Ok(())
}

#[cfg(not(unix))]
pub fn requested() -> bool {
    false
}

#[cfg(not(unix))]
pub fn finish() {}
