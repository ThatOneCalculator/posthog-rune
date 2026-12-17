use super::{LogRecord, Service};
use crate::Analytics;
use rune_log::{Log, Metadata, Record};
use std::sync::{Arc, Mutex, OnceLock, Weak};

/// An app-specific sink. Forward `rune_log::Record` to it from an existing
/// logger. Keeping a sink does not extend the lifetime of the app.
#[derive(Clone, Default)]
pub struct RuneLogger(Weak<Service>);

impl Log for RuneLogger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        self.0
            .upgrade()
            .is_some_and(|service| service.enabled(metadata.level()))
    }

    fn log(&self, record: &Record<'_>) {
        if let Some(service) = self.0.upgrade() {
            let _ = service.emit(record.level(), || {
                let mut log = LogRecord::new(record.level(), record.args().to_string())
                    .target(record.target());
                if let Some(module) = record.module_path() {
                    log = log.attribute("code.module.name", module);
                }
                if let Some(file) = record.file() {
                    log = log.attribute("code.file.path", file);
                }
                if let Some(line) = record.line() {
                    log = log.attribute("code.line.number", line);
                }
                log
            });
        }
    }

    fn flush(&self) {
        if let Some(service) = self.0.upgrade() {
            service.flush();
        }
    }
}

/// Reason the process-wide Rune facade could not be connected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallLoggerError {
    /// Neither log destination is configured or the client has shut down.
    Disabled,
    /// Another logger or another live Rune app already owns the facade.
    InUse,
}

impl std::fmt::Display for InstallLoggerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Disabled => "no active PostHog log destination",
            Self::InUse => "the global Rune logger is already in use",
        })
    }
}

impl std::error::Error for InstallLoggerError {}

// Rune only accepts a static logger. Clone the weak handle under the lock,
// then release it before touching the SDK, formatting or calling filters.
struct Global(Mutex<Weak<Service>>);
static GLOBAL: Global = Global(Mutex::new(Weak::new()));

impl Global {
    fn sink(&self) -> RuneLogger {
        RuneLogger(self.0.lock().unwrap().clone())
    }
}

impl Log for Global {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        self.sink().enabled(metadata)
    }
    fn log(&self, record: &Record<'_>) {
        self.sink().log(record);
    }
    fn flush(&self) {
        self.sink().flush();
    }
}

impl Analytics {
    /// A weak per-app adapter implementing [`rune_log::Log`]. Does not
    /// change the global logger or level. Safe to call when disabled.
    pub fn rune_logger(&self) -> RuneLogger {
        RuneLogger(self.logs.as_ref().map(Arc::downgrade).unwrap_or_default())
    }

    /// Connect `rune_log::info!` and the other Rune macros to this app.
    /// Call once **after** the PostHog installation update. Rune permits a
    /// single process-wide logger. An existing logger is always preserved.
    /// Use [`Self::rune_logger`] for forwarding or multiple concurrent apps.
    pub fn install_rune_logger(&self) -> Result<(), InstallLoggerError> {
        static INSTALLED: OnceLock<bool> = OnceLock::new();
        let service = self
            .logs
            .as_ref()
            .filter(|s| !s.closed.load(super::Ordering::Acquire))
            .ok_or(InstallLoggerError::Disabled)?;
        let mut slot = GLOBAL.0.lock().unwrap();
        if !*INSTALLED.get_or_init(|| rune_log::set_logger(&GLOBAL).is_ok())
            || slot.upgrade().is_some_and(|active| {
                !active.closed.load(super::Ordering::Acquire) && !Arc::ptr_eq(&active, service)
            })
        {
            return Err(InstallLoggerError::InUse);
        }
        *slot = Arc::downgrade(service);
        rune_log::set_max_level(service.max);
        Ok(())
    }
}
