//! Ends the editor in order when the system or another program tells it to stop.
//!
//! Without a handler, SIGTERM, SIGHUP and SIGINT end the process at once and leave the
//! terminal in raw mode on the editor's screen. The handlers only leave a note. The event
//! loop reads it, gives the terminal back and writes the recovery snapshot. If that takes
//! too long, for example because the terminal takes no more output, a thread ends the process.
//! It waits for nothing that can block: not for the event loop, the terminal or a lock.
//!
//! A terminal can also close without a signal, for example when the shell in it doesn't pass
//! the hangup on. The thread looks for that itself, or the editor would go on unseen.

#[cfg(unix)]
mod unix {
    use std::{
        io::{self, IsTerminal as _},
        os::fd::{AsFd, AsRawFd as _, BorrowedFd},
        sync::{
            atomic::{AtomicBool, AtomicI32, Ordering},
            mpsc,
        },
        thread,
        time::{Duration, Instant},
    };

    use nix::sys::signal::{raise, signal as set_handler, SigHandler, Signal};
    use tokio::{
        runtime::Builder,
        signal::unix::{signal, SignalKind},
        time::{sleep, timeout},
    };

    /// How long the editor may take to end by itself.
    const GRACE: Duration = Duration::from_secs(5);

    /// Signals this close together are one request. `timeout` sends its signal to the program
    /// and then to its group, and a parent can pass on what the program got as well.
    const ONE_REQUEST: Duration = Duration::from_millis(300);

    /// How long it may then take to give the terminal back.
    const RESTORE_GRACE: Duration = Duration::from_secs(1);

    /// How often to look whether the terminal is still there.
    const TERMINAL_CHECK: Duration = Duration::from_secs(1);

    static REQUESTED: AtomicI32 = AtomicI32::new(0);

    /// Whether a terminal shows the editor, as opposed to a pipe or a file.
    static ON_TERMINAL: AtomicBool = AtomicBool::new(false);

    /// Starts to listen. `restore` gives the terminal back if the editor hangs.
    pub fn watch(restore: fn()) -> io::Result<()> {
        ON_TERMINAL.store(io::stdout().is_terminal(), Ordering::Relaxed);
        // The editor's own threads may all be busy or blocked.
        let runtime = Builder::new_current_thread().enable_all().build()?;
        let context = runtime.enter();
        let mut terminate = signal(SignalKind::terminate())?;
        let mut hangup = signal(SignalKind::hangup())?;
        let mut interrupt = signal(SignalKind::interrupt())?;
        let mut next = async move || {
            tokio::select! {
                _ = terminate.recv() => Signal::SIGTERM,
                _ = hangup.recv() => Signal::SIGHUP,
                _ = interrupt.recv() => Signal::SIGINT,
            }
        };
        drop(context);
        thread::Builder::new()
            .name("termination".into())
            .spawn(move || {
                let number = runtime.block_on(async {
                    let first = tokio::select! {
                        signal = next() => signal,
                        () = terminal_closes() => Signal::SIGHUP,
                    };
                    REQUESTED.store(first as i32, Ordering::Relaxed);
                    let start = Instant::now();
                    // Someone who asks again doesn't want to wait any longer. A hangup is
                    // never that: when a window closes, the system and the shell send one each.
                    let again = async {
                        loop {
                            let signal = next().await;
                            if signal != Signal::SIGHUP && start.elapsed() >= ONE_REQUEST {
                                return signal;
                            }
                        }
                    };
                    timeout(GRACE, again).await.unwrap_or(first)
                });
                restore_briefly(restore);
                end_now(number);
            })?;
        Ok(())
    }

    async fn terminal_closes() {
        while !terminal_is_closed() {
            sleep(TERMINAL_CHECK).await;
        }
    }

    fn terminal_is_closed() -> bool {
        ON_TERMINAL.load(Ordering::Relaxed) && hung_up(io::stdout().as_fd())
    }

    /// Reading a closed terminal only gives no bytes on macOS, which looks like no key.
    fn hung_up(terminal: BorrowedFd<'_>) -> bool {
        let mut terminal = nix::libc::pollfd {
            fd: terminal.as_raw_fd(),
            // macOS says nothing if this is empty.
            events: nix::libc::POLLHUP,
            revents: 0,
        };
        // SAFETY: the descriptor is borrowed, and the call gets one valid entry and doesn't wait.
        let changed = unsafe { nix::libc::poll(&mut terminal, 1, 0) };
        changed == 1 && terminal.revents & nix::libc::POLLHUP != 0
    }

    /// `restore` writes to the terminal, which can block forever, as can its lock.
    fn restore_briefly(restore: fn()) {
        let (done, wait) = mpsc::channel();
        let started = thread::Builder::new().spawn(move || {
            restore();
            let _ = done.send(());
        });
        if started.is_ok() {
            let _ = wait.recv_timeout(RESTORE_GRACE);
        }
    }

    /// Whether the editor was told to end.
    pub fn requested() -> bool {
        REQUESTED.load(Ordering::Relaxed) != 0
    }

    /// After the editor has cleaned up, ends the process with the signal that it got, so
    /// that its parent sees the real reason.
    pub fn finish() {
        // The editor can notice a closed terminal first, by an error that nobody can read now.
        if !requested() && terminal_is_closed() {
            end_now(Signal::SIGHUP);
        }
        if let Ok(number) = Signal::try_from(REQUESTED.load(Ordering::Relaxed)) {
            end_now(number);
        }
    }

    fn end_now(number: Signal) -> ! {
        // SAFETY: this restores the default action and installs no Rust handler.
        let _ = unsafe { set_handler(number, SigHandler::SigDfl) };
        let _ = raise(number);
        // `std::process::exit` would write what is left in the buffer of stdout.
        // SAFETY: this ends the process without running any code of ours.
        unsafe { nix::libc::_exit(128 + number as i32) }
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
