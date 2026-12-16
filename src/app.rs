use crate::stateful::{Capture, Client, FeatureFlagsSubscription};
use crate::{Analytics, Observer, PostHog};
use rune::{App, AppHandle, PanicReport, QuitCleanup, Tx};
use serde_json::json;
use std::sync::Arc;

/// Access to the app's analytics field for Rune's function-pointer hooks.
/// Each state owns its own client. No process-wide registration is used.
pub trait PostHogState: 'static {
    /// Return the same field for the lifetime of the app.
    fn analytics(&mut self) -> &mut Analytics;

    /// Runs on Rune's UI thread after a cached or remote flag notification.
    /// The view will rebuild even if you leave this empty. Read current values
    /// with [`Analytics::flag`], including if the user changed in the meantime.
    fn on_flags_changed(&mut self, _tx: &mut Tx) {}

    /// Route the original, untrusted URL after optional campaign capture.
    /// Called even when opted out or parsing fails. Requires
    /// [`PostHog::deep_link_attribution`] and the adapter's URL hook.
    fn on_open_url(&mut self, _url: &str, _tx: &mut Tx) {}
}

impl PostHogState for Analytics {
    fn analytics(&mut self) -> &mut Analytics {
        self
    }
}

/// Adds PostHog to [`App`].
pub trait PostHogAppExt: Sized {
    /// Initialize the local SDK and queue installation before the first frame.
    /// Call once. Rune's hook setters replace existing handlers in the same
    /// slot. See the README for the slots used and how to compose them.
    fn posthog(self, options: PostHog) -> Self;
}

impl<S: PostHogState> PostHogAppExt for App<S> {
    fn posthog(mut self, mut options: PostHog) -> Self {
        if options.deep_links {
            self = self.on_open_url(|s, url, tx| {
                s.analytics().capture_deep_link(url);
                s.on_open_url(url, tx);
            });
        }
        let attribution = options
            .deep_links
            .then(|| options.attribution.install(&mut options.config));
        let timeout = options.config.shutdown_timeout;
        let client = Arc::new(Client::init_blocking(options.config));
        if client.is_disabled() {
            return self;
        }
        let analytics = Analytics {
            client,
            observer: Observer::new(options.presses),
            attribution,
            #[cfg(feature = "session-replay")]
            replay_state: options.replay_state.install(options.replay.as_ref()),
        };
        let installed = analytics.clone();
        self.handle().update(move |s, _| *s.analytics() = installed);

        if options.lifecycle {
            self = self
                .on_focus(|s, focused, _| s.analytics().focus_changed(focused))
                .on_visibility(|s, visible, _| s.analytics().visibility_changed(visible))
                .on_quit(|s, _| s.analytics().quitting());
        }
        #[cfg(feature = "session-replay")]
        if !options.lifecycle && analytics.replay_state.is_some() {
            self = self.on_visibility(|s, visible, _| {
                s.analytics().replay_visibility_changed(visible);
            });
        }
        if options.panics {
            self = self.on_panic(|s, report, _| s.analytics().report_panic(report));
        }
        if !timeout.is_zero() {
            self = self.on_quit_cleanup(timeout, |s, cleanup, _| {
                s.analytics().shutdown_on_quit(cleanup);
            });
        }
        #[cfg(feature = "session-replay")]
        if let Some(replay) = options.replay {
            self = replay.install(self, &analytics);
        }
        if options.lifecycle
            || options.initial_screen.is_some()
            || options.reactive_flags
            || options.presses.dead
        {
            let mut flags = options.reactive_flags.then(|| self.handle());
            let mut checks = options.presses.dead.then(|| self.handle());
            self = self.on_ready(move |_| {
                // Native windows may be recreated. Subscribe once for the whole app.
                analytics.clear_presses();
                if let Some(handle) = checks.take() {
                    analytics.watch_dead_clicks(handle);
                }
                if let Some(handle) = flags.take() {
                    analytics.watch_flags(handle);
                }
                if options.lifecycle {
                    analytics.ready();
                }
                if let Some(name) = options.initial_screen {
                    analytics.screen(name);
                }
            });
        }
        self
    }
}

impl Analytics {
    /// Subscribe a Rune app to SDK flag completions. Each notification queues a
    /// UI update, without copying a potentially stale snapshot into app state.
    /// The SDK retains this listener until shutdown or explicit unsubscribe.
    pub fn watch_flags<S: PostHogState>(&self, handle: AppHandle<S>) -> FeatureFlagsSubscription {
        self.client.on_feature_flags(move |_| {
            handle.update(|state, tx| state.on_flags_changed(tx));
        })
    }

    /// Record a native window becoming ready. Useful with a custom `on_ready`.
    pub fn ready(&self) {
        self.capture("Application Opened");
    }

    /// Record a focus transition without treating loss of focus as invisibility.
    pub fn focus_changed(&self, focused: bool) {
        if !focused {
            self.clear_presses();
        }
        self.capture(if focused {
            "Application Focused"
        } else {
            "Application Blurred"
        });
    }

    /// Record a visibility transition and update automatic session handling.
    pub fn visibility_changed(&self, visible: bool) {
        #[cfg(feature = "session-replay")]
        self.replay_visibility_changed(visible);
        if !visible {
            self.clear_presses();
        }
        self.set_app_in_background(!visible);
        self.capture(if visible {
            "Application Foregrounded"
        } else {
            "Application Backgrounded"
        });
    }

    /// Record an accepted quit before cleanup closes SDK admission.
    pub fn quitting(&self) {
        self.clear_presses();
        self.capture("Application Quit");
    }

    /// Report a caught Rune panic. The panic payload may contain user data,
    /// so only the phase, count and repeat bit are read.
    pub fn report_panic(&self, report: &PanicReport) {
        let phase = report.phase().as_str();
        let mut event = Capture::new("$exception");
        event
            .properties
            .insert("$exception_level".into(), "error".into());
        event.properties.insert(
            "$exception_list".into(),
            json!([{
                "type": "RunePanic",
                "value": format!("Panic in Rune {phase}"),
                "mechanism": {"type": "panic", "handled": true, "synthetic": false}
            }]),
        );
        event.properties.insert("rune_phase".into(), phase.into());
        event
            .properties
            .insert("rune_count".into(), report.count().into());
        event
            .properties
            .insert("rune_repeat".into(), report.is_repeat().into());
        self.capture(event);
    }

    /// Hand Rune's cleanup token to a worker. Both SDK shutdown and Rune's
    /// barrier have deadlines. Dropping the token also releases the barrier
    /// if the OS cannot start the worker.
    pub fn shutdown_on_quit(&self, cleanup: QuitCleanup) {
        self.clear_presses();
        let client = self.client.clone();
        let _ = std::thread::Builder::new()
            .name("posthog-rune-shutdown".into())
            .spawn(move || {
                client.shutdown_blocking(None);
                cleanup.finish();
            });
    }
}
