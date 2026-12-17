use crate::stateful::{Client, FeatureFlagsSubscription};
use crate::{Analytics, Observer, PostHog};
use rune::{App, AppHandle, QuitCleanup, Tx};
use std::sync::Arc;

/// Access to the app's analytics field for Rune's function-pointer hooks.
/// Each state owns its own client. No client is registered globally.
pub trait PostHogState: 'static {
    /// Return the same field for the lifetime of the app.
    fn analytics(&mut self) -> &mut Analytics;

    /// Runs on Rune's UI thread after a cached or remote flag notification.
    /// The view will rebuild even if you leave this empty. Read current values
    /// with [`Analytics::flag`], including if the user changed in the meantime.
    fn on_flags_changed(&mut self, _tx: &mut Tx) {}

    /// An Early Access catalog finished loading or a local enrollment changed.
    /// Read the current catalog and selections on the Rune UI thread.
    #[cfg(feature = "early-access")]
    fn on_early_access_changed(&mut self, _tx: &mut Tx) {}

    /// Route the original, untrusted URL after optional campaign capture.
    /// Called even when opted out or parsing fails. Requires
    /// the adapter's URL hook. Windows notification activations are handled
    /// separately when automatic opens are enabled.
    fn on_open_url(&mut self, _url: &str, _tx: &mut Tx) {}

    /// Route the original notification click on the UI thread, even when
    /// analytics opted out or skipped a duplicate. Requires automatic opens.
    #[cfg(feature = "push")]
    fn on_notification_click(&mut self, _click: rune_notify::Click, _tx: &mut Tx) {}

    /// Receive Rune's original iOS APNs token result after automatic registration.
    #[cfg(feature = "push")]
    fn on_remote_notification_token(&mut self, _result: Result<Vec<u8>, String>, _tx: &mut Tx) {}
}

impl PostHogState for Analytics {
    fn analytics(&mut self) -> &mut Analytics {
        self
    }
}

/// Adds PostHog to [`App`].
pub trait PostHogAppExt: Sized {
    /// The state passed to the app's view and any screen resolver.
    type State: PostHogState;

    /// Initialize the local SDK and queue installation before the first frame.
    /// Call once. Rune's hook setters replace existing handlers in the same
    /// slot. See the README for the slots used and how to compose them.
    fn posthog(self, options: impl Into<PostHog<Self::State>>) -> Self;
}

impl<S: PostHogState> PostHogAppExt for App<S> {
    type State = S;

    fn posthog(mut self, options: impl Into<PostHog<S>>) -> Self {
        let PostHog {
            mut options,
            resolver,
        } = options.into();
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
        #[cfg(feature = "push")]
        let push = options.push.prepare(&options.config);
        #[cfg(feature = "early-access")]
        let early_access = options
            .early_access
            .then(|| crate::early_access::Host::new(&options.config, self.handle()));
        let screens = options.screens.install(resolver, options.initial_screen);
        if screens.is_some() {
            options.initial_screen = None;
        }
        #[cfg(feature = "native-crashes")]
        options.errors.prepare_native(&mut options.config);
        #[cfg(feature = "surveys")]
        let surveys = options
            .surveys
            .then(|| crate::surveys::Surveys::new(&mut options.config, self.handle()));
        #[cfg(any(feature = "logs", feature = "session-replay"))]
        let logs = options.logs.build(
            &options.config,
            #[cfg(feature = "session-replay")]
            options
                .replay
                .as_ref()
                .is_some_and(crate::ReplaySource::console),
        );
        let installation =
            crate::lifecycle::Installation::prepare(&mut options.config, options.lifecycle);
        let client = Arc::new(Client::init_blocking(options.config));
        if client.is_disabled() {
            #[cfg(feature = "push")]
            return options.push.install(self);
            #[cfg(not(feature = "push"))]
            return self;
        }
        if let Some(installation) = installation {
            installation.record(&client);
        }
        #[cfg(feature = "surveys")]
        if let Some(host) = &surveys {
            host.connect(&client);
        }
        if options.panics {
            options.errors.enable_panic_traces(!client.is_opt_out());
        }
        let analytics = Analytics {
            session_properties: Some(options.session_properties),
            #[cfg(feature = "push")]
            push: crate::push::Push::connect(push, &client),
            #[cfg(any(feature = "logs", feature = "session-replay"))]
            logs: logs.map(|setup| setup.connect(&client, screens.as_ref())),
            client,
            errors: options.errors,
            observer: Observer::new(options.presses),
            #[cfg(feature = "early-access")]
            early_access,
            attribution,
            screens,
            #[cfg(feature = "surveys")]
            surveys,
            #[cfg(feature = "session-replay")]
            replay_state: options.replay_state.install(options.replay.as_ref()),
        };
        #[cfg(feature = "native-crashes")]
        analytics.start_native();
        let installed = analytics.clone();
        self.handle().update(move |s, _| {
            let analytics = s.analytics();
            *analytics = installed;
            #[cfg(feature = "push")]
            analytics.push.start_watching();
        });
        #[cfg(feature = "push")]
        {
            self = options.push.install(self);
            if !options.lifecycle && analytics.push.watches_permission() {
                self = self.on_focus(|s, focused, _| {
                    if focused {
                        s.analytics().push.focused();
                    }
                });
            }
        }

        let tracking = analytics.screens.is_some();
        if tracking {
            self = self
                .turn_scope_with_key(Analytics::begin_screen_turn, Analytics::end_screen_turn)
                .on_close(|s, tx| s.analytics().screen_window_closed(tx.window_key()));
        }
        #[cfg(feature = "session-replay")]
        let watch_visibility = tracking
            || analytics.replay_state.is_some()
            || analytics
                .logs
                .as_ref()
                .is_some_and(|logs| logs.has_console());
        #[cfg(not(feature = "session-replay"))]
        let watch_visibility = tracking;
        if options.lifecycle {
            self = self
                .on_focus(|s, focused, _| s.analytics().focus_changed(focused))
                .on_visibility(|s, visible, _| s.analytics().visibility_changed(visible))
                .on_quit(|s, _| s.analytics().quitting());
        } else {
            if watch_visibility {
                self = self.on_visibility(|s, visible, tx| {
                    s.analytics()
                        .screen_visibility_changed(tx.window_key(), visible);
                    #[cfg(feature = "session-replay")]
                    s.analytics().replay_visibility_changed(visible);
                });
            }
            if tracking {
                self = self.on_quit(|s, _| s.analytics().finish_screens());
            }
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
        #[cfg(feature = "push")]
        if focused {
            self.push.focused();
        }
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
        self.screen_visibility_changed(None, visible);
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
        self.finish_screens();
    }

    /// Hand Rune's cleanup token to a worker. Both SDK shutdown and Rune's
    /// barrier have deadlines. Dropping the token also releases the barrier
    /// if the OS cannot start the worker.
    pub fn shutdown_on_quit(&self, cleanup: QuitCleanup) {
        self.clear_presses();
        let analytics = self.clone();
        let _ = std::thread::Builder::new()
            .name("posthog-rune-shutdown".into())
            .spawn(move || {
                analytics.shutdown_blocking(None);
                cleanup.finish();
            });
    }
}
