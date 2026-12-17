//! App-scoped log routing. The global Rune facade is installed only by an
//! explicit call and keeps a weak reference to a single destination.
mod bridge;
#[cfg(feature = "session-replay")]
mod console;
#[cfg(feature = "logs")]
mod export;
#[cfg(feature = "logs")]
mod otlp;

use crate::stateful::{Client, Config};
use crate::{Analytics, PostHog, screens};
pub use bridge::{InstallLoggerError, RuneLogger};
#[cfg(feature = "logs")]
pub use export::LogStats;
use rune_log::{Level, LevelFilter};
use serde_json::Value;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{
    Arc, Weak,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::{Duration, SystemTime};

/// An application message. The replay console receives the level and body.
/// PostHog Logs additionally receives the target, attributes and SDK context.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct LogRecord {
    /// Rune severity.
    pub level: Level,
    /// Human-readable message.
    pub body: String,
    /// The emitting subsystem, e.g. `"editor::autosave"`.
    pub target: String,
    /// Structured fields. Nested arrays and objects are supported.
    pub attributes: BTreeMap<String, Value>,
    /// W3C trace ID, 32 hexadecimal digits. Only sent to PostHog Logs.
    pub trace_id: Option<String>,
    /// W3C span ID, 16 hexadecimal digits. Only sent to PostHog Logs.
    pub span_id: Option<String>,
    /// W3C trace flags. Bit 0 is the sampled flag. `None` omits the field.
    pub trace_flags: Option<u8>,
}

impl LogRecord {
    /// Create an application record without emitting it.
    pub fn new(level: Level, body: impl Into<String>) -> Self {
        Self {
            level,
            body: body.into(),
            target: String::new(),
            attributes: BTreeMap::new(),
            trace_id: None,
            span_id: None,
            trace_flags: None,
        }
    }

    /// Set the emitting subsystem.
    pub fn target(mut self, target: impl Into<String>) -> Self {
        self.target = target.into();
        self
    }

    /// Add a typed field. A repeated key replaces the previous value.
    pub fn attribute(mut self, key: impl Into<String>, value: impl Into<Value>) -> Self {
        self.attributes.insert(key.into(), value.into());
        self
    }

    /// Attach a 32-digit hexadecimal trace ID. Invalid or all-zero IDs are omitted.
    pub fn trace_id(mut self, id: impl Into<String>) -> Self {
        self.trace_id = Some(id.into());
        self
    }

    /// Attach a 16-digit hexadecimal span ID. Invalid or all-zero IDs are omitted.
    pub fn span_id(mut self, id: impl Into<String>) -> Self {
        self.span_id = Some(id.into());
        self
    }

    /// Set the W3C trace flags, including an explicit zero for an unsampled trace.
    pub fn trace_flags(mut self, flags: u8) -> Self {
        self.trace_flags = Some(flags);
        self
    }
}

/// Which destinations admitted a message. Delivery is asynchronous.
#[must_use]
#[derive(Debug, Default, Copy, Clone, PartialEq, Eq)]
pub struct LogOutcome {
    /// Buffered for a subsequent eligible replay frame.
    pub console: bool,
    /// Queued for PostHog Logs.
    pub structured: bool,
}

type Filter = Box<dyn Fn(LogRecord) -> Option<LogRecord> + Send + Sync>;

pub(crate) struct Settings {
    max: LevelFilter,
    filters: Vec<Filter>,
    #[cfg(feature = "logs")]
    structured: bool,
    #[cfg(feature = "logs")]
    service_name: String,
    #[cfg(feature = "logs")]
    rate_limit: export::RateLimit,
    #[cfg(feature = "session-replay")]
    registration: console::Registration,
}

impl<S> PostHog<S> {
    /// Send structured application logs to the configured ingestion host
    /// via OTLP/HTTP. Off by default and independent of replay recording.
    #[cfg(feature = "logs")]
    pub fn logs(mut self, enabled: bool) -> Self {
        self.options.logs.structured = enabled;
        self
    }

    /// The `service.name` resource in PostHog Logs. Defaults to `posthog-rune`.
    #[cfg(feature = "logs")]
    pub fn log_service_name(mut self, name: impl Into<String>) -> Self {
        self.options.logs.service_name = name.into();
        self
    }

    /// Limit structured logs per client. Defaults to 500 records per 10 seconds.
    /// The first admitted record starts a fixed window. Excess records are
    /// dropped until the window ends, even if the queue is flushed sooner.
    /// A zero maximum or zero duration disables this limit. Replay console
    /// messages are independent. See [`LogStats::rate_limited`].
    #[cfg(feature = "logs")]
    pub fn log_rate_limit(mut self, max_logs: usize, window: Duration) -> Self {
        self.options.logs.rate_limit = export::RateLimit::new(max_logs, window);
        self
    }

    /// Most verbose level to accept for replay and structured logs. Defaults
    /// to `Info`. The Rune macros also respect their compile-time filtering.
    pub fn log_level(mut self, max: LevelFilter) -> Self {
        self.options.logs.max = max;
        self
    }

    /// Transform or drop an application record before either destination.
    /// Filters run in order on the emitting thread. Returning `None`, panicking,
    /// or logging recursively suppresses that record. Use this to sanitize
    /// logs even when they never pass through the analytics event pipeline.
    pub fn before_log(
        mut self,
        filter: impl Fn(LogRecord) -> Option<LogRecord> + Send + Sync + 'static,
    ) -> Self {
        self.options.logs.filters.push(Box::new(filter));
        self
    }
}

impl Settings {
    pub(crate) fn prepare(_config: &mut Config) -> Self {
        Self {
            max: LevelFilter::Info,
            filters: vec![],
            #[cfg(feature = "logs")]
            structured: false,
            #[cfg(feature = "logs")]
            service_name: env!("CARGO_PKG_NAME").to_owned(),
            #[cfg(feature = "logs")]
            rate_limit: export::RateLimit::new(500, Duration::from_secs(10)),
            #[cfg(feature = "session-replay")]
            registration: console::Registration::prepare(_config),
        }
    }

    pub(crate) fn build(
        self,
        _config: &Config,
        #[cfg(feature = "session-replay")] console: bool,
    ) -> Option<Setup> {
        #[cfg(not(feature = "session-replay"))]
        let console = false;
        #[cfg(not(feature = "logs"))]
        let structured = false;
        #[cfg(feature = "logs")]
        let structured = self.structured;
        if !(console || structured) || self.max == LevelFilter::Off {
            return None;
        }
        Some(Setup {
            max: self.max,
            filters: self.filters,
            #[cfg(feature = "session-replay")]
            console: console.then(|| self.registration.install()),
            #[cfg(feature = "logs")]
            export: structured
                .then(|| export::Options::new(_config, self.service_name, self.rate_limit)),
        })
    }
}

pub(crate) struct Setup {
    max: LevelFilter,
    filters: Vec<Filter>,
    #[cfg(feature = "session-replay")]
    console: Option<Arc<console::Console>>,
    #[cfg(feature = "logs")]
    export: Option<export::Options>,
}

impl Setup {
    pub(crate) fn connect(
        self,
        client: &Arc<Client>,
        _screens: Option<&Arc<screens::Tracker>>,
    ) -> Arc<Service> {
        Arc::new(Service {
            client: Arc::downgrade(client),
            max: self.max,
            filters: self.filters,
            closed: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            #[cfg(feature = "session-replay")]
            console: self.console,
            #[cfg(feature = "logs")]
            export: self.export.map(|opt| opt.start(_screens)),
        })
    }
}

pub(crate) struct Service {
    client: Weak<Client>,
    max: LevelFilter,
    filters: Vec<Filter>,
    closed: AtomicBool,
    generation: AtomicU64,
    #[cfg(feature = "session-replay")]
    console: Option<Arc<console::Console>>,
    #[cfg(feature = "logs")]
    export: Option<export::Exporter>,
}

thread_local! {
    static EMITTING: Cell<bool> = const { Cell::new(false) };
}

impl Service {
    fn enabled(&self, level: Level) -> bool {
        level <= self.max
            && !self.closed.load(Ordering::Acquire)
            && !EMITTING.get()
            && self.client.upgrade().is_some_and(|client| {
                if client.is_opt_out() {
                    return false;
                }
                #[cfg(feature = "logs")]
                if self.export.is_some() {
                    return true;
                }
                #[cfg(feature = "session-replay")]
                if let Some(console) = &self.console {
                    return console.active(&client);
                }
                false
            })
    }

    fn emit(&self, level: Level, make: impl FnOnce() -> LogRecord) -> LogOutcome {
        let generation = self.generation.load(Ordering::Acquire);
        if !self.enabled(level) {
            return LogOutcome::default();
        }
        let Some(client) = self.client.upgrade() else {
            return LogOutcome::default();
        };
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default();
        let person = client.get_distinct_id();
        // get_session_id alone can create an automatic foreground session.
        // A background task writing logs is not evidence of user activity.
        let session = client
            .is_session_active()
            .then(|| client.get_session_id())
            .flatten()
            .map(|id| id.to_string());
        #[cfg(feature = "session-replay")]
        let console = self.console.as_ref().filter(|c| c.active(&client));
        // Formatting a Display value or invoking an application hook can
        // itself log, panic, opt out or switch accounts.
        EMITTING.set(true);
        let result = catch_unwind(AssertUnwindSafe(|| {
            let record = make();
            #[cfg(feature = "logs")]
            let record = match &self.export {
                Some(export) => export.with_context(record, &person, session.as_deref()),
                None => record,
            };
            self.filters
                .iter()
                .try_fold(record, |record, filter| filter(record))
        }));
        EMITTING.set(false);
        let Ok(Some(record)) = result else {
            return LogOutcome::default();
        };
        // Recheck under each queue's lock too. Revocation can race the
        // encoding work between a successful filter and queue admission.
        let current = || {
            generation == self.generation.load(Ordering::Acquire)
                && !self.closed.load(Ordering::Acquire)
        };
        if !current() || !self.enabled(record.level) || client.get_distinct_id() != person {
            return LogOutcome::default();
        }
        let mut result = LogOutcome::default();
        #[cfg(feature = "session-replay")]
        if let (Some(console), Some(session)) = (console, session.as_deref())
            && console.active(&client)
        {
            result.console = console.push(&record, now, &person, session, current);
        }
        #[cfg(feature = "logs")]
        if let Some(export) = &self.export {
            result.structured = export.push(record, now, current);
        }
        result
    }

    pub(crate) fn new_identity(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        #[cfg(feature = "logs")]
        self.set_screen(String::new());
        #[cfg(feature = "session-replay")]
        if let Some(console) = &self.console {
            console.clear();
        }
    }

    pub(crate) fn opt_out(&self) {
        self.new_identity();
        #[cfg(feature = "logs")]
        if let Some(export) = &self.export {
            export.discard();
        }
    }

    fn flush(&self) {
        #[cfg(feature = "logs")]
        if let Some(export) = &self.export {
            export.flush(None).wait();
        }
    }

    pub(crate) fn close(&self, _timeout: Option<Duration>) -> Option<Drain> {
        self.closed.store(true, Ordering::Release);
        #[cfg(feature = "logs")]
        if let Some(export) = &self.export {
            return Some(export.close(_timeout));
        }
        None
    }
}

#[cfg(feature = "logs")]
use export::Drain;
#[cfg(not(feature = "logs"))]
pub(crate) type Drain = ();

impl Analytics {
    /// Capture one typed log. This works without installing a global logger.
    pub fn capture_log(&self, record: LogRecord) -> LogOutcome {
        self.logs
            .as_ref()
            .map_or_else(LogOutcome::default, |s| s.emit(record.level, || record))
    }
}
