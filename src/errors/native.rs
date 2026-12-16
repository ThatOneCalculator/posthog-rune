//! Integrate the optional process-wide crash monitor with an app-scoped
//! stateful client. The SDK is only called from a healthy process.
use super::{Exception, ExceptionFrame, ExceptionReport, Origin, Settings, bounded, images};
use crate::stateful::{Capture, CaptureOutcome, Config, DeliveryOutcome, DrainReport, Persistence};
use crate::{Analytics, PostHog};
use posthog_rune_crash::{Context, Monitor, Report};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;
use uuid::Uuid;

mod outbox;

pub(super) const MECHANISM: &str = if cfg!(target_os = "macos") {
    "mach"
} else if cfg!(windows) {
    "seh"
} else {
    "signal"
};

/// State of this app's opt-in, process-wide native crash handler.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum NativeCrashStatus {
    /// Native crash capture was not requested, or the app has shut down.
    #[default]
    Disabled,
    /// The current user has opted out of collection.
    OptedOut,
    /// The helper is running and the handler is attached.
    Active,
    /// The helper, registration or private storage was unavailable.
    /// Other analytics continue working.
    Unavailable(String),
}

#[derive(Clone, Default)]
pub(super) struct Options {
    enabled: bool,
    handler: Option<PathBuf>,
    directory: Option<PathBuf>,
}

impl PostHog {
    /// Monitor fatal native crashes in a separate process. Off by default.
    /// Requires the matching helper executable and a writable crash directory.
    /// Only one handler can be installed in a process. A later opted-in launch
    /// recovers the reports through the usual exception sanitizer and SDK.
    pub fn native_crash_reporting(mut self, enabled: bool) -> Self {
        self.errors.native.enabled = enabled;
        self
    }

    /// Path to the trusted helper executable. Defaults to the sibling
    /// `posthog-rune-crash-handler` (with an .exe suffix on Windows).
    pub fn native_crash_handler(mut self, path: impl Into<PathBuf>) -> Self {
        self.errors.native.handler = Some(path.into());
        self
    }

    /// Choose the root for private crash reports. By default this follows
    /// the SDK persistence root. Memory-only clients require an explicit
    /// directory and a stable bootstrap ID for cross-launch recovery.
    pub fn native_crash_directory(mut self, path: impl Into<PathBuf>) -> Self {
        self.errors.native.directory = Some(path.into());
        self
    }
}

#[derive(Default)]
struct State {
    monitor: Option<Monitor>,
    context: Context,
    status: NativeCrashStatus,
    lease: Option<File>,
}

impl State {
    fn refresh(&mut self) {
        if let Some(monitor) = self.monitor.as_mut()
            && let Err(error) = monitor.update(self.context.clone())
        {
            self.status = NativeCrashStatus::Unavailable(error.to_string());
            self.monitor = None;
        }
    }
}

pub(super) struct Registration {
    directory: Result<PathBuf, String>,
    handler: Option<PathBuf>,
    version: Option<String>,
    state: Mutex<State>,
    storage_unavailable: AtomicBool,
    delivery_failed: AtomicBool,
}

fn digest(parts: &[&str]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part.as_bytes());
    }
    format!("{:x}", hash.finalize())
}

fn label(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(|v| bounded(v.to_owned(), 512))
}

impl Settings {
    pub(crate) fn prepare_native(&mut self, config: &mut Config) {
        if !self.native.enabled || config.disabled {
            return;
        }
        let registration = Arc::new(Registration {
            directory: outbox::directory(config, self.native.directory.take())
                .map_err(|err| err.to_string()),
            handler: self.native.handler.take(),
            version: label(config.platform_context.get("$app_version")),
            state: Mutex::default(),
            storage_unavailable: AtomicBool::new(false),
            delivery_failed: AtomicBool::new(false),
        });
        let weak = Arc::downgrade(&registration);
        // Register last so the helper receives the filtered screen/version.
        // Snapshots may have been encoded after a screen or identity change.
        config.before_send(move |event| {
            let props = event.properties();
            if event.event_name() != "$snapshot"
                && !props.contains_key("rune_native_crash")
                && let Some(registration) = weak.upgrade()
            {
                let mut state = registration.state.lock().unwrap();
                if state.monitor.is_some() {
                    state.context.identity_hash = digest(&[event.distinct_id()]);
                    state.context.session =
                        label(props.get("$session_id")).filter(|id| Uuid::try_parse(id).is_ok());
                    state.context.screen = label(props.get("$screen_name"));
                    state.context.version = label(props.get("$app_version"));
                    state.refresh();
                }
            }
            Some(event)
        });
        let weak = Arc::downgrade(&registration);
        config.on_error(move |error| {
            use posthog::{PostHogError, StorageOperation};
            if let Some(registration) = weak.upgrade() {
                if let PostHogError::Storage(failure) = error
                    && matches!(
                        failure.operation(),
                        StorageOperation::Open | StorageOperation::Read
                    )
                {
                    registration
                        .storage_unavailable
                        .store(true, Ordering::Release);
                }
                if matches!(error, PostHogError::Storage(_) | PostHogError::Capture(_)) {
                    registration.delivery_failed.store(true, Ordering::Release);
                }
            }
        });
        self.registration = Some(registration);
    }
}

impl Analytics {
    /// Inspect registration failures without disabling ordinary analytics.
    pub fn native_crash_status(&self) -> NativeCrashStatus {
        let Some(reg) = &self.errors.registration else {
            return NativeCrashStatus::Disabled;
        };
        let mut state = reg.state.lock().unwrap();
        if state.monitor.as_mut().is_some_and(|m| !m.is_active()) {
            state.monitor = None;
            state.status = NativeCrashStatus::Unavailable("crash helper disconnected".into());
        }
        state.status.clone()
    }

    pub(crate) fn start_native(&self) {
        let Some(reg) = &self.errors.registration else {
            return;
        };
        if reg.storage_unavailable.load(Ordering::Acquire) {
            reg.state.lock().unwrap().status =
                NativeCrashStatus::Unavailable("SDK storage unavailable".into());
            return;
        }
        if self.client.is_opt_out() {
            self.stop_native(true);
            return;
        }
        let directory = match &reg.directory {
            Ok(path) => path,
            Err(reason) => {
                reg.state.lock().unwrap().status = NativeCrashStatus::Unavailable(reason.clone());
                return;
            }
        };
        let context = Context {
            identity_hash: digest(&[&self.get_distinct_id()]),
            session: self.get_session_id().map(|id| id.to_string()),
            screen: None,
            version: reg.version.clone(),
            stacks: self.errors.stacks,
            symbols: self.errors.stacks && self.errors.server_symbols,
        };
        // Some Windows dump writers omit CodeView records. Keep the exact
        // crashing build's ID in the helper, never look it up on relaunch.
        let main_image = if cfg!(windows) && context.symbols {
            images::loaded()
                .into_iter()
                .find(|i| i.main)
                .map(|i| posthog_rune_crash::Image {
                    base: i.base,
                    size: i.size,
                    debug_id: i.debug_id.clone(),
                    code_id: i.code_id.clone(),
                })
        } else {
            None
        };
        let mut state = reg.state.lock().unwrap();
        if state.monitor.is_some() || self.client.is_opt_out() {
            return;
        }
        if state.lease.is_none() {
            match outbox::acquire(directory) {
                Ok(lease) => state.lease = Some(lease),
                Err(err) => {
                    state.status = NativeCrashStatus::Unavailable(err.to_string());
                    return;
                }
            }
        }
        state.context = context.clone();
        let helper = match reg.handler.as_ref() {
            Some(path) => fs::canonicalize(path),
            None => std::env::current_exe().map(|path| {
                path.with_file_name(format!(
                    "posthog-rune-crash-handler{}",
                    std::env::consts::EXE_SUFFIX
                ))
            }),
        };
        state.status = match helper
            .and_then(|path| Monitor::start(&path, directory, context.clone(), main_image))
        {
            Ok(monitor) => {
                state.monitor = Some(monitor);
                NativeCrashStatus::Active
            }
            Err(err) => NativeCrashStatus::Unavailable(err.to_string()),
        };
        // Never hold monitor locks across app callbacks or SDK admission.
        drop(state);
        self.recover_native(directory, reg, &context);
    }

    pub(crate) fn stop_native(&self, purge: bool) {
        let Some(reg) = &self.errors.registration else {
            return;
        };
        let mut state = reg.state.lock().unwrap();
        state.monitor = None;
        state.context = Context::default();
        state.status = if purge {
            NativeCrashStatus::OptedOut
        } else {
            NativeCrashStatus::Disabled
        };
        if purge
            && let Ok(directory) = &reg.directory
            && directory.is_dir()
        {
            if state.lease.is_none() {
                state.lease = outbox::acquire(directory).ok();
            }
            if state.lease.is_some() {
                outbox::purge(directory);
            }
        }
        state.lease = None;
    }

    pub(crate) fn refresh_native_identity(&self) {
        let Some(reg) = &self.errors.registration else {
            return;
        };
        let id = digest(&[&self.get_distinct_id()]);
        let mut state = reg.state.lock().unwrap();
        if state.monitor.is_some() && state.context.identity_hash != id {
            state.context.identity_hash = id;
            state.refresh();
        }
    }

    /// Detach the crash monitor before waiting for SDK shutdown.
    pub fn shutdown_blocking(&self, timeout: Option<Duration>) -> DrainReport {
        self.stop_native(false);
        self.client.shutdown_blocking(timeout)
    }

    fn recover_native(&self, directory: &Path, reg: &Arc<Registration>, context: &Context) {
        let mut accepted = Vec::new();
        reg.delivery_failed.store(false, Ordering::Release);
        for (path, report) in outbox::pending(directory, &context.identity_hash) {
            if self.is_opt_out() || digest(&[&self.get_distinct_id()]) != context.identity_hash {
                break;
            }
            match self.send_exception(Origin::Native(&report), || recover(&report, context)) {
                CaptureOutcome::Accepted { .. } => accepted.push(path),
                CaptureOutcome::Dropped | CaptureOutcome::Invalid => {
                    let _ = fs::remove_file(path);
                }
                _ => break,
            }
        }
        if accepted.is_empty() {
            return;
        }
        // Acceptance only enqueues work. Give the SDK a chance to durably
        // write it before removing our copy. A crash before that point may
        // retry the same event UUID. Never wait for the network on Rune's UI.
        let client = self.client.clone();
        let reg = Arc::downgrade(reg);
        let _ = std::thread::Builder::new()
            .name("posthog-crash-drain".into())
            .spawn(move || {
                let drain = client.flush_blocking();
                if matches!(drain.delivery, DeliveryOutcome::Attempted)
                    && let Some(reg) = reg.upgrade()
                    && !reg.delivery_failed.load(Ordering::Acquire)
                {
                    for path in accepted {
                        let _ = fs::remove_file(path);
                    }
                }
            });
    }
}

fn recover(report: &Report, current: &Context) -> ExceptionReport {
    let mut frames = Vec::new();
    if current.stacks && report.context.stacks {
        for frame in &report.frames {
            let native = frame
                .image
                .as_ref()
                .filter(|_| current.symbols && report.context.symbols)
                .and_then(|image| {
                    let address = image.base.checked_add(frame.offset)?;
                    Arc::new(images::Image {
                        name: frame.file.clone(),
                        main: frame.in_app,
                        debug_id: image.debug_id.clone(),
                        code_id: image.code_id.clone(),
                        base: image.base,
                        size: image.size,
                        vmaddr: None,
                        arch: images::arch(),
                        kind: images::kind(),
                    })
                    .address(address, None)
                });
            frames.push(ExceptionFrame {
                function: if native.is_none() {
                    format!("{}+0x{:x}", frame.file, frame.offset)
                } else {
                    String::new()
                },
                filename: Some(frame.file.clone()),
                line: None,
                column: None,
                in_app: frame.in_app,
                native,
            });
        }
    }
    ExceptionReport {
        exceptions: vec![Exception {
            exception_type: report.reason.clone(),
            value: format!("Fatal native crash ({})", report.reason),
        }],
        frames,
        fingerprint: None,
        rune_phase: None,
        native_crash: true,
    }
}

pub(super) fn restore(event: &mut Capture, report: &Report) -> Option<()> {
    event.uuid = Some(Uuid::try_parse(&report.id).ok()?);
    event.timestamp = Some(chrono::DateTime::from_timestamp_millis(
        report.timestamp_ms,
    )?);
    let props = &mut event.properties;
    props.insert("$exception_level".into(), "fatal".into());
    props.insert("rune_native_crash".into(), true.into());
    // Null suppresses enrichment with a new launch's session, screen or version.
    for (name, value) in [
        ("$session_id", &report.context.session),
        ("$screen_name", &report.context.screen),
        ("$app_version", &report.context.version),
    ] {
        props.insert(
            name.into(),
            value.clone().map_or(Value::Null, Value::String),
        );
    }
    Some(())
}
