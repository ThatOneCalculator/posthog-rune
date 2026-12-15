//! PostHog for Rune desktop applications.
//!
//! Give your app state an [`Analytics`] field and implement [`PostHogState`].
//! [`PostHogAppExt::posthog`] installs a stateful client and optional Rune hooks.
//! [`PostHogElExt`] adds named events and privacy-filtered press observation.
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

mod app;
mod element;
#[cfg(feature = "session-replay")]
mod replay;

pub use app::{PostHogAppExt, PostHogState};
pub use element::{PostHogElExt, Tracked};
pub use posthog::{FlagValue, PostHogError, stateful};
#[cfg(feature = "session-replay")]
pub use replay::Replay;

use stateful::{Client, Config, FeatureFlagResult};
use std::ops::Deref;
use std::sync::Arc;
use std::time::Duration;

/// Configuration for one Rune app. No SDK workers start until installation.
///
/// Explicit capture and the SDK's normal persistence, consent, sessions and
/// flag loading are available by default. Lifecycle, presses, panics, screens
/// and replay each require opting in.
#[must_use]
pub struct PostHog {
    config: Config,
    lifecycle: bool,
    panics: bool,
    autocapture: bool,
    reactive_flags: bool,
    initial_screen: Option<&'static str>,
    #[cfg(feature = "session-replay")]
    replay: Option<Replay>,
}

impl PostHog {
    /// Use a public project token. Never ship a personal API key.
    pub fn new(project_token: impl Into<String>) -> Self {
        let mut config = Config::new(project_token);
        config.sdk_name = env!("CARGO_PKG_NAME").into();
        config.sdk_version = env!("CARGO_PKG_VERSION").into();
        config.shutdown_timeout = Duration::from_secs(2);
        Self {
            config,
            lifecycle: false,
            panics: false,
            autocapture: false,
            reactive_flags: true,
            initial_screen: None,
            #[cfg(feature = "session-replay")]
            replay: None,
        }
    }

    /// Set the SDK ingestion host, for example `https://eu.i.posthog.com`.
    pub fn host(mut self, host: impl Into<String>) -> Self {
        self.config.host = host.into();
        self
    }

    /// Apply native SDK options, e.g. storage, filters, diagnostics or flag seeds.
    pub fn configure(mut self, configure: impl FnOnce(&mut Config)) -> Self {
        configure(&mut self.config);
        self
    }

    /// Require opt-in when no explicit choice is stored, including after reset.
    /// The SDK can still request project configuration and flags while opted out.
    pub fn opt_out_by_default(mut self, opt_out: bool) -> Self {
        self.config.opt_out = opt_out;
        self
    }

    /// Track ready, focus, visibility and quit. Visibility also drives SDK
    /// foreground/background session handling for this app's main window.
    pub fn track_lifecycle(mut self, enabled: bool) -> Self {
        self.lifecycle = enabled;
        self
    }

    /// Report recovered panics without their messages. Enables Rune's panic
    /// recovery UI, which changes how the application handles unwinding.
    pub fn track_panics(mut self, enabled: bool) -> Self {
        self.panics = enabled;
        self
    }

    /// Enable [`PostHogElExt::observe_presses`] on explicitly instrumented views.
    pub fn autocapture(mut self, enabled: bool) -> Self {
        self.autocapture = enabled;
        self
    }

    /// Report this stable, non-sensitive screen name on each native window ready.
    /// Use [`Client::screen`] for subsequent navigation.
    pub fn initial_screen(mut self, name: &'static str) -> Self {
        self.initial_screen = Some(name);
        self
    }

    /// Request a Rune update when flags load, starting at first ready (default on).
    /// Disabling this leaves the SDK's own cache and fetch policy unchanged.
    pub fn reactive_flags(mut self, enabled: bool) -> Self {
        self.reactive_flags = enabled;
        self
    }

    /// Budget for interactive quit cleanup (default two seconds). Use zero
    /// to leave Rune's cleanup hook to the application.
    pub fn shutdown_timeout(mut self, timeout: Duration) -> Self {
        self.config.shutdown_timeout = timeout;
        self
    }
}

/// A cheap, cloneable handle to this app's [stateful SDK client](Client).
///
/// Dereferences to [`Client`] for `capture`, `screen`, `identify`, `opt_in`,
/// `opt_out`, `reset` and the rest of the SDK. The default is disabled until
/// Rune drains the installation update. Clone it after that point.
#[derive(Clone)]
pub struct Analytics {
    client: Arc<Client>,
    autocapture: bool,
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
            autocapture: false,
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
