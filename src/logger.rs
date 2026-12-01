//! Minimal process-wide file logging used by editor subsystems and background services.
//!
//! A [`Logger`] serializes append operations with a mutex and filters messages before
//! acquiring the file. Logging intentionally ignores individual write failures so an
//! unavailable diagnostic sink cannot terminate an editor session; construction errors
//! remain visible to startup configuration recovery.

use std::{
    fmt,
    fs::{File, OpenOptions},
    io::Write,
    path::Path,
    sync::Mutex,
};

use once_cell::sync::OnceCell;

/// Startup supplies the configured logger. Embedded hosts use a lazy default.
pub static LOGGER: OnceCell<Option<Logger>> = OnceCell::new();

#[doc(hidden)]
pub fn global() -> Option<&'static Logger> {
    LOGGER
        .get_or_init(|| Logger::try_new("red.log").ok())
        .as_ref()
}

#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => {{
        if let Some(logger) = $crate::logger::global() {
            logger.log(&format!($($arg)*));
        }
    }};
}

#[macro_export]
macro_rules! log_warn {
    ($($arg:tt)*) => {{
        if let Some(logger) = $crate::logger::global() {
            logger.log_with_level($crate::logger::LogLevel::Warn, &format!($($arg)*));
        }
    }};
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevel {
    Debug = 0,
    Info = 1,
    Warn = 2,
    Error = 3,
}

impl fmt::Display for LogLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LogLevel::Debug => write!(f, "DEBUG"),
            LogLevel::Info => write!(f, "INFO"),
            LogLevel::Warn => write!(f, "WARN"),
            LogLevel::Error => write!(f, "ERROR"),
        }
    }
}

impl LogLevel {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_uppercase().as_str() {
            "DEBUG" => Some(LogLevel::Debug),
            "INFO" => Some(LogLevel::Info),
            "WARN" => Some(LogLevel::Warn),
            "ERROR" => Some(LogLevel::Error),
            _ => None,
        }
    }
}

pub struct Logger {
    file: Mutex<File>,
    min_level: LogLevel,
}

impl Logger {
    pub fn try_new(file: impl AsRef<Path>) -> std::io::Result<Self> {
        let file = OpenOptions::new()
            .create(true)
            .append(true) // implies .write(true)
            .open(file)?;

        Ok(Logger {
            file: Mutex::new(file),
            min_level: LogLevel::Debug, // Default to showing all logs
        })
    }

    pub fn new(file: impl AsRef<Path>) -> Self {
        Self::try_new(file).expect("log file opens fine")
    }

    pub fn set_level(&mut self, level: LogLevel) {
        self.min_level = level;
    }

    pub fn log(&self, message: &str) {
        self.log_with_level(LogLevel::Info, message);
    }

    pub fn log_with_level(&self, level: LogLevel, message: &str) {
        if level < self.min_level {
            return;
        }

        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let formatted = format!("[{}] [{}] {}", timestamp, level, message);

        if let Ok(mut file) = self.file.lock() {
            let _ = writeln!(file, "{}", formatted);
        }
    }

    pub fn debug(&self, message: &str) {
        self.log_with_level(LogLevel::Debug, message);
    }

    pub fn info(&self, message: &str) {
        self.log_with_level(LogLevel::Info, message);
    }

    pub fn warn(&self, message: &str) {
        self.log_with_level(LogLevel::Warn, message);
    }

    pub fn error(&self, message: &str) {
        self.log_with_level(LogLevel::Error, message);
    }
}
