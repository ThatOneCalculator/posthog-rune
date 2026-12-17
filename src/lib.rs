//! PostHog for Rune desktop applications.
//!
//! Give your app state an [`Analytics`] field and implement [`PostHogState`].
//! [`PostHogAppExt::posthog`] installs a stateful client and optional Rune hooks.
//! [`PostHogElExt`] adds named events and configurable press observation.
//!
//! ```no_run
//! use posthog_rune::{Analytics, PostHog, PostHogAppExt, PostHogElExt, PostHogState};
//! use rune::{App, AppSpec, el};
//!
//! #[derive(Default)]
//! struct State {
//!     analytics: Analytics,
//!     saved: bool,
//! }
//!
//! impl PostHogState for State {
//!     fn analytics(&mut self) -> &mut Analytics { &mut self.analytics }
//! }
//!
//! let spec = AppSpec::new("Notes", (480., 320.), State::default, |_, _| {
//!     el().key("save").size(96., 36.).label("Save")
//!         .track("document_saved")
//!         .on_press(|s: &mut State| s.saved = true)
//! });
//! App::new(spec)
//!     .posthog(PostHog::new("phc_...").track_lifecycle(true).initial_screen("Editor"))
//!     .run();
//! ```

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod ai;
mod app;
mod attribution;
#[cfg(feature = "early-access")]
mod early_access;
mod element;
#[cfg(any(
    feature = "early-access",
    feature = "surveys",
    feature = "logs",
    feature = "push"
))]
mod endpoint;
mod errors;
mod interactions;
mod lifecycle;
mod local_state;
#[cfg(any(feature = "logs", feature = "session-replay"))]
mod logs;
#[cfg(feature = "push")]
mod push;
#[cfg(any(feature = "early-access", feature = "surveys"))]
mod remote;
#[cfg(feature = "session-replay")]
mod replay;
mod screens;
mod session_properties;
#[cfg(feature = "surveys")]
mod surveys;

pub use app::{PostHogAppExt, PostHogState};
#[cfg(feature = "early-access")]
pub use early_access::{EarlyAccessCatalog, EarlyAccessFeature, EarlyAccessStage};
pub use element::{PostHogElExt, Tracked};
#[cfg(feature = "native-crashes")]
pub use errors::NativeCrashStatus;
pub use errors::{Exception, ExceptionFrame, ExceptionOptions, ExceptionReport, NativeFrame};
#[cfg(feature = "logs")]
pub use logs::LogStats;
#[cfg(any(feature = "logs", feature = "session-replay"))]
pub use logs::{InstallLoggerError, LogOutcome, LogRecord, RuneLogger};
pub use posthog::{FlagValue, PostHogError, stateful};
#[cfg(feature = "push")]
pub use push::{PushOpen, PushSubscriptionStatus};
#[cfg(feature = "session-replay")]
pub use replay::{Replay, ReplaySource, WindowReplay};
#[cfg(any(feature = "logs", feature = "session-replay"))]
pub use rune_log;
#[cfg(feature = "push")]
pub use rune_notify;
pub use screens::PostHogSharedWindowExt;
#[cfg(feature = "surveys")]
pub use surveys::SurveyStatus;

use interactions::{Observer, PressOptions};
use stateful::{Client, Config, FeatureFlagResult};
use std::ops::Deref;
use std::sync::Arc;
use std::time::Duration;

/// Configuration for one Rune app. No SDK workers start until installation.
///
/// Explicit capture and the SDK's normal persistence, consent, sessions and
/// flag loading are available by default. Lifecycle, presses, link attribution,
/// panics, screens and replay each require opting in. Adding a screen resolver
/// binds the configuration to its Rune state type `S`.
#[must_use]
pub struct PostHog<S = ()> {
    options: Options,
    resolver: Option<screens::Resolver<S>>,
}

struct Options {
    config: Config,
    session_properties: Arc<session_properties::SessionProperties>,
    lifecycle: bool,
    panics: bool,
    errors: errors::Settings,
    presses: PressOptions,
    deep_links: bool,
    #[cfg(feature = "push")]
    push: push::Settings,
    attribution: Arc<attribution::Attribution>,
    reactive_flags: bool,
    initial_screen: Option<&'static str>,
    screens: screens::Registration,
    #[cfg(feature = "early-access")]
    early_access: bool,
    #[cfg(feature = "surveys")]
    surveys: bool,
    #[cfg(feature = "session-replay")]
    replay: Option<ReplaySource>,
    #[cfg(feature = "session-replay")]
    replay_state: replay::Registration,
    #[cfg(any(feature = "logs", feature = "session-replay"))]
    logs: logs::Settings,
}

impl PostHog {
    /// Use a public project token. Never ship a personal API key.
    pub fn new(project_token: impl Into<String>) -> Self {
        let mut config = Config::new(project_token);
        config.sdk_name = env!("CARGO_PKG_NAME").into();
        config.sdk_version = env!("CARGO_PKG_VERSION").into();
        config.shutdown_timeout = Duration::from_secs(2);
        Self {
            resolver: None,
            options: Options {
                attribution: attribution::Attribution::prepare(&mut config),
                screens: screens::Registration::prepare(&mut config),
                session_properties: session_properties::SessionProperties::prepare(&mut config),
                #[cfg(feature = "session-replay")]
                replay_state: replay::Registration::prepare(&mut config),
                #[cfg(any(feature = "logs", feature = "session-replay"))]
                logs: logs::Settings::prepare(&mut config),
                config,
                lifecycle: false,
                panics: false,
                errors: errors::Settings::default(),
                presses: PressOptions::default(),
                deep_links: false,
                #[cfg(feature = "push")]
                push: push::Settings::default(),
                reactive_flags: true,
                initial_screen: None,
                #[cfg(feature = "early-access")]
                early_access: false,
                #[cfg(feature = "surveys")]
                surveys: false,
                #[cfg(feature = "session-replay")]
                replay: None,
            },
        }
    }
}

impl<S> PostHog<S> {
    /// Set the SDK ingestion host, for example `https://eu.i.posthog.com`.
    pub fn host(mut self, host: impl Into<String>) -> Self {
        self.options.config.host = host.into();
        self
    }

    /// Apply native SDK options, e.g. storage, filters, diagnostics or flag seeds.
    pub fn configure(mut self, configure: impl FnOnce(&mut Config)) -> Self {
        configure(&mut self.options.config);
        self
    }

    /// Require opt-in when no explicit choice is stored, including after reset.
    /// The SDK can still request project configuration and flags while opted out.
    pub fn opt_out_by_default(mut self, opt_out: bool) -> Self {
        self.options.config.opt_out = opt_out;
        self
    }

    /// Track install, update, ready, focus, visibility and quit. Install and
    /// update detection requires disk storage. Set [`Self::app_version`] and
    /// optionally [`Self::app_build`] so the app can detect release changes.
    /// Visibility drives the main window's foreground/background session handling.
    pub fn track_lifecycle(mut self, enabled: bool) -> Self {
        self.options.lifecycle = enabled;
        self
    }

    /// Report recovered panics. Enables Rune's panic recovery UI, which
    /// changes how the application handles unwinding. Messages and stack
    /// traces are separate opt-ins. See [`Self::capture_stack_traces`].
    pub fn track_panics(mut self, enabled: bool) -> Self {
        self.options.panics = enabled;
        self
    }

    /// Set the application version attached to events, including crash reports.
    /// For Cargo applications, pass `env!("CARGO_PKG_VERSION")` from the app.
    pub fn app_version(mut self, version: impl Into<String>) -> Self {
        self.options
            .config
            .platform_context
            .insert("$app_version".into(), version.into().into());
        self
    }

    /// Set the app build number or label. Numeric build numbers are sent as
    /// integers, including when supplied as strings.
    pub fn app_build(mut self, build: impl ToString) -> Self {
        let build = build.to_string();
        let value = build
            .parse::<i64>()
            .map_or_else(|_| build.into(), Into::into);
        self.options
            .config
            .platform_context
            .insert("$app_build".into(), value);
        self
    }

    /// Record interactive controls under [`PostHogElExt::observe_all_presses`]
    /// or [`PostHogElExt::observe_presses`].
    pub fn autocapture(mut self, enabled: bool) -> Self {
        self.options.presses.autocapture = enabled;
        self
    }

    /// Include control text and values in press events (default true).
    /// Applies to all four press collectors independently of autocapture.
    /// Disabling this keeps developer IDs such as [`PostHogElExt::posthog_label`].
    /// Explicit events and session replay are unaffected.
    pub fn capture_autocapture_element_text(mut self, enabled: bool) -> Self {
        self.options.presses.capture_text = enabled;
        self
    }

    /// Report three rapid, nearby primary presses on the same target.
    /// Requires a press observer, independently of autocapture.
    pub fn rage_clicks(mut self, enabled: bool) -> Self {
        self.options.presses.rage = enabled;
        self
    }

    /// Check for unresponsive targets on the main window after it becomes ready.
    /// Requires a press observer, independently of autocapture.
    pub fn dead_clicks(mut self, enabled: bool) -> Self {
        self.options.presses.dead = enabled;
        self
    }

    /// Set the grace period for a UI response (default three seconds).
    /// Clamped to 50 ms through 60 s. Does not enable dead click collection.
    pub fn dead_click_timeout(mut self, timeout: Duration) -> Self {
        self.options.presses.timeout =
            timeout.clamp(Duration::from_millis(50), Duration::from_secs(60));
        self
    }

    /// Capture normalized primary press coordinates as `rune_heatmap` events.
    /// Requires a press observer.
    pub fn heatmaps(mut self, enabled: bool) -> Self {
        self.options.presses.heatmaps = enabled;
        self
    }

    /// Install Rune's single `on_open_url` hook and capture full URLs and
    /// campaign attribution. URLs may include tokens or other sensitive data.
    /// Use [`PostHogState::on_open_url`] for routing, or register your own hook
    /// after installation and call [`Analytics::capture_deep_link`] from it.
    pub fn deep_link_attribution(mut self, enabled: bool) -> Self {
        self.options.deep_links = enabled;
        self
    }

    /// Report this screen on each native window ready. With automatic
    /// tracking this is the primary window's fallback name instead.
    pub fn initial_screen(mut self, name: &'static str) -> Self {
        self.options.initial_screen = Some(name);
        self
    }

    /// Request a Rune update when flags load, starting at first ready (default on).
    /// Disabling this leaves the SDK's own cache and fetch policy unchanged.
    pub fn reactive_flags(mut self, enabled: bool) -> Self {
        self.options.reactive_flags = enabled;
        self
    }

    /// Budget for interactive quit cleanup (default two seconds). Use zero
    /// to leave Rune's cleanup hook to the application.
    pub fn shutdown_timeout(mut self, timeout: Duration) -> Self {
        self.options.config.shutdown_timeout = timeout;
        self
    }
}

/// A cheap, cloneable handle to this app's [stateful SDK client](Client).
///
/// Dereferences to [`Client`] for the SDK's remaining methods. Use this
/// handle's identity, consent and screen methods to clear pending press
/// observations. The default is disabled until Rune drains the installation
/// update. Clone it after that point.
#[derive(Clone)]
pub struct Analytics {
    client: Arc<Client>,
    session_properties: Option<Arc<session_properties::SessionProperties>>,
    #[cfg(feature = "push")]
    push: push::Push,
    errors: errors::Settings,
    observer: Option<Arc<Observer>>,
    attribution: Option<Arc<attribution::Attribution>>,
    screens: Option<Arc<screens::Tracker>>,
    #[cfg(feature = "early-access")]
    early_access: Option<Arc<early_access::Host>>,
    #[cfg(feature = "surveys")]
    surveys: Option<surveys::Surveys>,
    #[cfg(feature = "session-replay")]
    replay_state: Option<Arc<replay::WindowState>>,
    #[cfg(any(feature = "logs", feature = "session-replay"))]
    logs: Option<Arc<logs::Service>>,
}

impl Default for Analytics {
    fn default() -> Self {
        let mut config = Config::new("");
        config.disabled = true;
        Self::from_client(Arc::new(Client::init_blocking(config)))
    }
}

impl Analytics {
    /// Wrap an existing client when managing hooks and shutdown yourself.
    pub fn from_client(client: Arc<Client>) -> Self {
        Self {
            client,
            session_properties: None,
            #[cfg(feature = "push")]
            push: push::Push::default(),
            errors: errors::Settings::default(),
            observer: None,
            attribution: None,
            screens: None,
            #[cfg(feature = "early-access")]
            early_access: None,
            #[cfg(feature = "surveys")]
            surveys: None,
            #[cfg(feature = "session-replay")]
            replay_state: None,
            #[cfg(any(feature = "logs", feature = "session-replay"))]
            logs: None,
        }
    }

    /// Stop collection and discard any in-progress burst or dead click check.
    pub fn opt_out(&self) {
        self.errors.set_active(false);
        #[cfg(feature = "native-crashes")]
        self.stop_native(true);
        self.change_session(Client::opt_out);
        #[cfg(feature = "push")]
        self.push.reset(&self.client);
        #[cfg(any(feature = "logs", feature = "session-replay"))]
        if let Some(service) = &self.logs {
            service.opt_out();
        }
        #[cfg(feature = "early-access")]
        self.clear_early_access(false);
        #[cfg(feature = "surveys")]
        self.cancel_survey();
        self.reset_screens();
        self.clear_presses();
    }

    /// Enable collection, including any configured Rune panic tracking.
    pub fn opt_in(&self) {
        self.client.opt_in();
        #[cfg(feature = "push")]
        self.push.identity_changed(&self.client);
        self.errors.set_active(!self.client.is_opt_out());
        #[cfg(feature = "native-crashes")]
        self.start_native();
    }

    /// Reset the SDK identity, consent choice, campaign, navigation and interaction context.
    pub fn reset(&self) {
        self.clear_presses();
        #[cfg(any(feature = "logs", feature = "session-replay"))]
        if let Some(service) = &self.logs {
            service.new_identity();
        }
        #[cfg(feature = "native-crashes")]
        self.stop_native(true);
        #[cfg(feature = "surveys")]
        if let Some(host) = &self.surveys {
            host.before_reset();
        }
        self.change_session(Client::reset);
        #[cfg(feature = "push")]
        self.push.reset(&self.client);
        #[cfg(feature = "early-access")]
        self.clear_early_access(false);
        self.reset_screens();
        self.errors.set_active(!self.client.is_opt_out());
        #[cfg(feature = "native-crashes")]
        self.start_native();
    }

    /// Identify a user without carrying pending presses across identities.
    pub fn identify(&self, input: impl Into<stateful::Identify>) {
        self.clear_presses();
        #[cfg(any(
            feature = "push",
            feature = "surveys",
            feature = "early-access",
            feature = "logs",
            feature = "session-replay"
        ))]
        let previous = self.get_distinct_id();
        self.client.identify(input);
        #[cfg(any(
            feature = "push",
            feature = "surveys",
            feature = "early-access",
            feature = "logs",
            feature = "session-replay"
        ))]
        if self.get_distinct_id() != previous {
            #[cfg(feature = "push")]
            self.push.identity_changed(&self.client);
            #[cfg(any(feature = "logs", feature = "session-replay"))]
            if let Some(service) = &self.logs {
                service.new_identity();
            }
            #[cfg(feature = "early-access")]
            self.clear_early_access(false);
            #[cfg(feature = "surveys")]
            self.cancel_survey();
        }
        #[cfg(feature = "native-crashes")]
        self.refresh_native_identity();
    }

    /// Report a screen and start a new interaction context for it. With
    /// automatic tracking, targets the current Rune window (main outside
    /// a turn). Repeat names return [`stateful::CaptureOutcome::Dropped`].
    pub fn screen(&self, screen: impl Into<stateful::Screen>) -> stateful::CaptureOutcome {
        if let Some(tracker) = &self.screens {
            return tracker.manual(self, screen.into());
        }
        self.clear_presses();
        let screen = screen.into();
        #[cfg(feature = "logs")]
        let name = screen.name.clone();
        let result = self.client.screen(screen);
        #[cfg(feature = "logs")]
        if let Some(logs) = &self.logs
            && matches!(result, stateful::CaptureOutcome::Accepted { .. })
        {
            logs.set_screen(name);
        }
        result
    }

    /// Request delivery from the SDK and any enabled log or push workers.
    /// The report covers SDK delivery. Each optional worker has its own status.
    #[cfg(any(feature = "logs", feature = "push"))]
    pub fn flush_blocking(&self) -> stateful::DrainReport {
        #[cfg(feature = "logs")]
        let logs = self.logs.as_ref().and_then(|service| service.begin_flush());
        #[cfg(feature = "push")]
        let push = self.push.drain(None, false);
        let report = self.client.flush_blocking();
        #[cfg(feature = "logs")]
        if let Some(drain) = logs {
            drain.wait();
        }
        #[cfg(feature = "push")]
        if let Some(drain) = push {
            drain.wait();
        }
        report
    }

    /// Finish tracked visits and detach any crash monitor before waiting
    /// for SDK shutdown. Pass `None` to use the configured timeout.
    pub fn shutdown_blocking(&self, timeout: Option<Duration>) -> stateful::DrainReport {
        #[cfg(feature = "early-access")]
        self.clear_early_access(true);
        #[cfg(feature = "surveys")]
        self.stop_surveys();
        self.finish_screens();
        #[cfg(feature = "native-crashes")]
        self.stop_native(false);
        #[cfg(feature = "push")]
        let push = self.push.drain(timeout, true);
        #[cfg(any(feature = "logs", feature = "session-replay"))]
        let _drain = self
            .logs
            .as_ref()
            .and_then(|service| service.close(timeout));
        let result = self.client.shutdown_blocking(timeout);
        if let Some(store) = &self.session_properties {
            store.clear();
        }
        #[cfg(feature = "logs")]
        if let Some(drain) = _drain {
            drain.wait();
        }
        #[cfg(feature = "push")]
        if let Some(drain) = push {
            drain.wait();
        }
        result
    }

    /// Cancel the most recent pending dead click check. Useful for actions
    /// such as copying to the clipboard that can succeed with no visible change.
    pub fn acknowledge_click(&self) {
        if let Some(observer) = &self.observer {
            observer.acknowledge();
        }
    }

    fn clear_presses(&self) {
        #[cfg(feature = "session-replay")]
        if let Some(inputs) = &self.replay_state {
            inputs.clear();
        }
        if let Some(observer) = &self.observer {
            observer.clear();
        }
    }

    /// Read an enabled or disabled cached flag without emitting an exposure
    /// event on every render. `None` means there is no result for this key.
    pub fn flag(&self, key: &str) -> Option<FeatureFlagResult> {
        self.feature_flag(key).send_event(false).get()
    }
}

impl Deref for Analytics {
    type Target = Client;

    fn deref(&self) -> &Client {
        &self.client
    }
}
