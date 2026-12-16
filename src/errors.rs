//! Handled Rune failures and explicit Rust errors share the stateful client.
//! The server SDK's global panic capture would report unrelated panics before
//! Rune can classify them, and would not have this client's session context.

mod images;
#[cfg(feature = "native-crashes")]
mod native;
mod stack;

pub use images::NativeFrame;
#[cfg(feature = "native-crashes")]
pub use native::NativeCrashStatus;

use crate::stateful::{Capture, CaptureOutcome};
use crate::{Analytics, PostHog};
use rune::PanicReport;
use serde_json::{Value, json};
use std::any::type_name;
use std::cell::RefCell;
use std::error::Error;
use std::panic::{AssertUnwindSafe, Location, catch_unwind};
use std::sync::Arc;

const MAX_ERRORS: usize = 50;
const MAX_VALUE_BYTES: usize = 2048;
const MAX_NAME_BYTES: usize = 512;

type Sanitizer = dyn Fn(&mut ExceptionReport) -> bool + Send + Sync;

#[derive(Clone, Default)]
pub(crate) struct Settings {
    stacks: bool,
    server_symbols: bool,
    messages: bool,
    sanitizer: Option<Arc<Sanitizer>>,
    listener: Option<stack::Listener>,
    #[cfg(feature = "native-crashes")]
    native: native::Options,
    #[cfg(feature = "native-crashes")]
    registration: Option<Arc<native::Registration>>,
}

#[derive(Clone, Copy)]
enum Origin<'a> {
    Manual,
    Rune(&'a PanicReport),
    #[cfg(feature = "native-crashes")]
    Native(&'a posthog_rune_crash::Report),
}

impl Settings {
    pub(crate) fn enable_panic_traces(&mut self, active: bool) {
        if self.stacks {
            self.listener = Some(stack::Listener::install(active));
        }
    }

    pub(crate) fn set_active(&self, active: bool) {
        if let Some(listener) = &self.listener {
            listener.set_active(active);
        }
    }
}

/// A recoverable error or a source in its causal chain.
#[derive(Clone, Debug)]
pub struct Exception {
    /// Rust type name, `RunePanic`, or `Error` for type-erased causes.
    pub exception_type: String,
    /// The allowed message, or a generic description when messages are off.
    pub value: String,
}

/// A Rust or native frame. Source information depends on the build.
#[derive(Clone, Debug)]
pub struct ExceptionFrame {
    /// Demangled name, a fallback label, or empty for an unresolved address.
    pub function: String,
    /// Source basename. Absolute build and home paths are omitted.
    pub filename: Option<String>,
    /// One-based source line when known.
    pub line: Option<u32>,
    /// One-based source column when known.
    pub column: Option<u32>,
    /// Whether PostHog should consider the frame application code.
    pub in_app: bool,
    /// Optional native instruction and image data for uploaded release symbols.
    /// Set this to `None` to send only the locally resolved information.
    pub native: Option<NativeFrame>,
}

/// Mutable error data passed to [`PostHog::sanitize_exception`].
///
/// This is built before the SDK adds the session, identity and screen. For
/// filtering the complete event use the SDK's `before_send` hook.
#[derive(Clone, Debug)]
pub struct ExceptionReport {
    /// The reported error first, followed by its sources.
    pub exceptions: Vec<Exception>,
    /// Oldest caller first, capture or panic site last.
    pub frames: Vec<ExceptionFrame>,
    /// A stable grouping override, or `None` for PostHog's default grouping.
    pub fingerprint: Option<String>,
    /// Rune recovery phase, absent for manually captured errors.
    pub rune_phase: Option<&'static str>,
    /// True for a fatal native crash recovered from a previous process.
    pub native_crash: bool,
}

/// Per-call options for [`Analytics::capture_exception_with`].
#[derive(Clone, Debug, Default)]
#[must_use]
pub struct ExceptionOptions {
    fingerprint: Option<String>,
}

impl ExceptionOptions {
    /// Use PostHog's default issue grouping.
    pub fn new() -> Self {
        Self::default()
    }

    /// Group occurrences using this stable, non-sensitive identifier.
    /// Blank fingerprints fall back to PostHog's grouping.
    pub fn fingerprint(mut self, value: impl Into<String>) -> Self {
        self.fingerprint = Some(value.into());
        self
    }
}

impl<S> PostHog<S> {
    /// Capture symbolicated Rust stacks for manual errors and recovered Rune
    /// panics (default false). With [`Self::track_panics`], installs a chained
    /// process panic hook. Only a matching Rune recovery emits an event.
    /// Retain line tables in your build for source information beyond the leaf.
    pub fn capture_stack_traces(mut self, enabled: bool) -> Self {
        self.options.errors.stacks = enabled;
        self
    }

    /// Attach instruction addresses, load addresses and build IDs when
    /// collecting stacks (default false). Upload symbols from the exact
    /// build to PostHog before stripping the binary. No source is uploaded
    /// from the app. Enable [`Self::capture_stack_traces`] separately.
    pub fn server_side_symbolication(mut self, enabled: bool) -> Self {
        self.options.errors.server_symbols = enabled;
        self
    }

    /// Include panic messages and the `Display` values of errors and their
    /// sources (default false). These strings can contain user data.
    pub fn capture_error_messages(mut self, enabled: bool) -> Self {
        self.options.errors.messages = enabled;
        self
    }

    /// Inspect or edit the report before it reaches the SDK. Return `false`
    /// to discard it. A panicking callback also drops the report. A later
    /// registration replaces the previous callback. Keep this synchronous
    /// callback fast and avoid capturing more events from it.
    ///
    /// ```
    /// use posthog_rune::PostHog;
    /// let options = PostHog::new("phc_...")
    ///     .track_panics(true)
    ///     .capture_stack_traces(true)
    ///     .capture_error_messages(true)
    ///     .sanitize_exception(|report| {
    ///         for error in &mut report.exceptions {
    ///             if error.value.contains("token=") {
    ///                 error.value = "Private request failed".into();
    ///             }
    ///         }
    ///         true
    ///     });
    /// ```
    pub fn sanitize_exception(
        mut self,
        sanitizer: impl Fn(&mut ExceptionReport) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.options.errors.sanitizer = Some(Arc::new(sanitizer));
        self
    }
}

impl Analytics {
    /// Capture a handled Rust error and its [`Error::source`] chain. The stack,
    /// when enabled, describes where the error was reported. The SDK attaches
    /// the same screen and session context as for other events.
    #[inline(always)]
    #[track_caller]
    pub fn capture_exception<E: Error + ?Sized>(&self, error: &E) -> CaptureOutcome {
        self.capture_exception_with(error, ExceptionOptions::new())
    }

    /// Capture a handled Rust error with an optional grouping override.
    ///
    /// ```
    /// use posthog_rune::{Analytics, ExceptionOptions};
    /// fn report(client: &Analytics, error: &std::io::Error) {
    ///     client.capture_exception_with(
    ///         error,
    ///         ExceptionOptions::new().fingerprint("document-save"),
    ///     );
    /// }
    /// ```
    #[inline(always)]
    #[track_caller]
    pub fn capture_exception_with<E: Error + ?Sized>(
        &self,
        error: &E,
        options: ExceptionOptions,
    ) -> CaptureOutcome {
        self.report_error(error, options, Location::caller())
    }

    // This stable entry point is a boundary for removing the capture
    // machinery when a stripped build no longer has function names.
    #[inline(never)]
    fn report_error<E: Error + ?Sized>(
        &self,
        error: &E,
        options: ExceptionOptions,
        location: &Location<'_>,
    ) -> CaptureOutcome {
        self.send_exception(Origin::Manual, || {
            let frames = if self.errors.stacks {
                stack::manual(
                    location,
                    self.errors.server_symbols,
                    Self::report_error::<E> as *const (),
                )
            } else {
                vec![]
            };
            ExceptionReport {
                exceptions: chain(error, self.errors.messages),
                frames,
                fingerprint: options.fingerprint,
                rune_phase: None,
                native_crash: false,
            }
        })
    }

    /// Forward a recovered panic from a custom Rune `on_panic` handler.
    /// [`PostHog::track_panics`] normally calls this for you.
    pub fn report_panic(&self, report: &PanicReport) {
        let pending = self
            .errors
            .listener
            .as_ref()
            .and_then(|l| l.take(report.message()));
        let phase = report.phase().as_str();
        self.send_exception(Origin::Rune(report), || ExceptionReport {
            exceptions: vec![Exception {
                exception_type: "RunePanic".into(),
                value: if self.errors.messages {
                    report.message().to_owned()
                } else {
                    format!("Panic in Rune {phase}")
                },
            }],
            frames: pending.map_or_else(Vec::new, |pending| {
                stack::resolve(pending, self.errors.server_symbols)
            }),
            fingerprint: None,
            rune_phase: Some(phase),
            native_crash: false,
        });
    }

    fn send_exception(
        &self,
        origin: Origin<'_>,
        build: impl FnOnce() -> ExceptionReport,
    ) -> CaptureOutcome {
        if self.is_disabled() {
            return CaptureOutcome::Disabled;
        }
        if self.is_opt_out() {
            return CaptureOutcome::OptedOut;
        }
        // User-supplied Display, source and sanitization can fail or reenter
        // us. Never send the unsanitized version on these paths.
        thread_local! {
            static CAPTURING: RefCell<()> = const { RefCell::new(()) };
        }
        CAPTURING.with(|guard| {
            let Ok(_guard) = guard.try_borrow_mut() else {
                return CaptureOutcome::Reentrant;
            };
            let event = catch_unwind(AssertUnwindSafe(|| {
                let mut report = build();
                if let Some(sanitize) = &self.errors.sanitizer
                    && !sanitize(&mut report)
                {
                    return None;
                }
                report.into_event(origin)
            }));
            match event {
                Ok(Some(event)) => self.capture(event),
                _ => CaptureOutcome::Dropped,
            }
        })
    }
}

fn chain<E: Error + ?Sized>(error: &E, messages: bool) -> Vec<Exception> {
    let name = type_name::<E>().trim_start_matches('&');
    let name = if name.starts_with("dyn ") {
        "Error"
    } else {
        name.split('<').next().unwrap_or("Error")
    };
    let mut items = vec![Exception {
        exception_type: name.to_owned(),
        value: if messages {
            error.to_string()
        } else {
            name.to_owned()
        },
    }];
    let mut seen: Vec<&dyn Error> = Vec::new();
    let mut source = error.source();
    while let Some(cause) = source {
        if items.len() == MAX_ERRORS || seen.iter().any(|&e| std::ptr::eq(e, cause)) {
            break;
        }
        seen.push(cause);
        // Error::source is type-erased. Never infer a type by formatting
        // Debug, which often includes private fields absent from Display.
        let name = if cause.is::<std::io::Error>() {
            "std::io::Error"
        } else {
            "Error"
        };
        items.push(Exception {
            exception_type: name.to_owned(),
            value: if messages {
                cause.to_string()
            } else {
                name.to_owned()
            },
        });
        source = cause.source();
    }
    items
}

fn bounded(mut text: String, limit: usize) -> String {
    text.truncate(text.floor_char_boundary(limit));
    text
}

impl ExceptionReport {
    fn into_event(self, origin: Origin<'_>) -> Option<Capture> {
        if self.exceptions.is_empty() {
            return None;
        }
        let linked = self.exceptions.len() > 1;
        let mut list = Vec::new();
        for (i, item) in self.exceptions.into_iter().take(MAX_ERRORS).enumerate() {
            let (kind, handled) = match origin {
                _ if i != 0 => ("chained", true),
                Origin::Rune(_) => ("panic", true),
                Origin::Manual => ("generic", true),
                #[cfg(feature = "native-crashes")]
                Origin::Native(_) => (native::MECHANISM, false),
            };
            let mut mechanism = json!({"type":kind, "handled":handled, "synthetic":false});
            if linked {
                mechanism["exception_id"] = i.into();
                if i > 0 {
                    mechanism["parent_id"] = (i - 1).into();
                }
            }
            let mut item_type = bounded(item.exception_type, MAX_NAME_BYTES);
            if item_type.trim().is_empty() {
                item_type = "Error".into();
            }
            let value = if item.value.is_empty() {
                item_type.clone()
            } else {
                bounded(item.value, MAX_VALUE_BYTES)
            };
            list.push(json!({"type":item_type,"value":value,"mechanism":mechanism}));
        }
        let mut event = Capture::new("$exception");
        let props = &mut event.properties;
        let (frames, images) = images::encode(self.frames);
        if !frames.is_empty() {
            list[0]["stacktrace"] = json!({"type":"raw","frames":frames});
        }
        if !images.is_empty() {
            props.insert("$debug_images".into(), Value::Array(images));
        }
        props.insert("$exception_level".into(), "error".into());
        props.insert("$exception_list".into(), Value::Array(list));
        if let Some(key) = self
            .fingerprint
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty())
        {
            props.insert("$exception_fingerprint".into(), key.into());
        }
        if let Origin::Rune(report) = origin {
            if let Some(phase) = self.rune_phase {
                props.insert("rune_phase".into(), phase.into());
            }
            props.insert("rune_count".into(), report.count().into());
            props.insert("rune_repeat".into(), report.is_repeat().into());
        }
        #[cfg(feature = "native-crashes")]
        if let Origin::Native(report) = origin {
            native::restore(&mut event, report)?;
        }
        Some(event)
    }
}

impl ExceptionFrame {
    fn into_json(self) -> Value {
        let mut frame = json!({
            "lang":"rust", "platform":"native", "client_resolved":true,
            "in_app":self.in_app, "synthetic":false,
        });
        if !self.function.is_empty() {
            frame["function"] = bounded(self.function, MAX_NAME_BYTES).into();
        }
        if let Some(file) = self.filename {
            frame["filename"] = bounded(file, MAX_NAME_BYTES).into();
        }
        if let Some(line) = self.line {
            frame["lineno"] = line.into();
        }
        if let Some(column) = self.column {
            frame["colno"] = column.into();
        }
        frame
    }
}
