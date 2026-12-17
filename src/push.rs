//! PostHog Workflows push subscriptions and Rune notification responses.
mod open;
mod subscriptions;
mod transport;

use crate::stateful::{Client, Config, PersonProfiles};
use crate::{Analytics, PostHog, PostHogState};
use rune::{App, Tx};
use rune_notify::{Click, Permission};
use std::sync::Arc;
use std::time::Duration;

pub use open::PushOpen;
pub use subscriptions::PushSubscriptionStatus;
use subscriptions::{Drain, Setup, Subscriptions};

type IdentityProvider = Box<dyn Fn(&str, &str) -> Option<String> + Send + Sync>;

#[derive(Default)]
pub(crate) struct Settings {
    opens: bool,
    app_id: Option<String>,
    apns: bool,
    watch_permission: bool,
    identity: Option<IdentityProvider>,
}

impl<S> PostHog<S> {
    /// Install Rune Notify's single process-wide `on_click` callback. Every
    /// click (including a local notification) is captured and then passed to
    /// [`PostHogState::on_notification_click`]. On Windows this also handles
    /// toast activation URLs. Leave off to keep the app's own handler and
    /// call [`Analytics::capture_push_notification_opened`] from it.
    pub fn capture_push_notification_opened(mut self, enabled: bool) -> Self {
        self.options.push.opens = enabled;
        self
    }

    /// Enable Workflows registration for one APNs bundle ID or Firebase
    /// project ID. Provide the real device token using
    /// [`Analytics::register_push_notification_token`]. This never prompts
    /// for permission. Leave off for apps using only local notifications.
    pub fn push_subscriptions(mut self, app_id: impl Into<String>) -> Self {
        self.options.push.app_id = Some(app_id.into());
        self.options.push.apns = false;
        self
    }

    /// Enable iOS APNs registration using Rune's `on_remote_notification_token`.
    /// Checks existing permission via `rune-notify` without prompting. For
    /// Firebase, use [`Self::push_subscriptions`] with its project ID instead.
    pub fn apns_subscriptions(mut self, bundle_id: impl Into<String>) -> Self {
        self.options.push.app_id = Some(bundle_id.into());
        self.options.push.apns = true;
        self
    }

    /// Check system notification permission at startup and on focus. On Linux
    /// also install Rune Notify's process-wide `on_permission_change` handler.
    /// Optional for app-supplied tokens. Automatic APNs always checks permission.
    pub fn watch_push_permission(mut self, enabled: bool) -> Self {
        self.options.push.watch_permission = enabled;
        self
    }

    /// Request a signed identity token from the app's backend for the given
    /// distinct ID and app ID. Runs on a subscription worker, also for removal.
    /// Return `None` for an unsigned request. Never embed a signing key.
    pub fn push_identity_provider(
        mut self,
        provider: impl Fn(&str, &str) -> Option<String> + Send + Sync + 'static,
    ) -> Self {
        self.options.push.identity = Some(Box::new(provider));
        self
    }
}

impl Settings {
    pub(crate) fn prepare(&mut self, config: &Config) -> Option<Setup> {
        let app_id = self.app_id.as_deref()?.trim();
        if app_id.is_empty() || matches!(config.person_profiles, PersonProfiles::Never) {
            return None;
        }
        Setup::new(
            config,
            app_id,
            self.identity.take(),
            self.watch_permission || self.apns,
            self.apns,
        )
    }

    pub(crate) fn install<S: PostHogState>(&self, mut app: App<S>) -> App<S> {
        if self.opens {
            let handle = app.handle();
            // iOS can drain buffered cold-launch clicks synchronously. Queue
            // the analytics installation first, then route on the UI thread.
            rune_notify::on_click(move |click| {
                handle.update(move |state, tx| route_click(state, click, tx));
            });
            #[cfg(windows)]
            {
                app = app.on_open_url(|state, url, tx| {
                    if let Some(click) = rune_notify::click_from_url(url) {
                        route_click(state, click, tx);
                    } else {
                        state.analytics().capture_deep_link(url);
                        state.on_open_url(url, tx);
                    }
                });
            }
        }
        if self.apns {
            app = app.on_remote_notification_token(|state, result, tx| {
                if let Ok(bytes) = &result {
                    state.analytics().register_apns_token(bytes);
                } else if let Some(service) = &state.analytics().push.subscriptions {
                    service.apns_failed();
                }
                state.on_remote_notification_token(result, tx);
            });
        }
        app
    }
}

fn route_click<S: PostHogState>(state: &mut S, click: Click, tx: &mut Tx) {
    state.analytics().capture_push_notification_opened(&click);
    state.on_notification_click(click, tx);
}

#[derive(Default, Clone)]
pub(crate) struct Push {
    recent: Arc<open::Recent>,
    subscriptions: Option<Arc<Subscriptions>>,
}

impl Push {
    pub(crate) fn connect(setup: Option<Setup>, client: &Client) -> Self {
        Self {
            subscriptions: setup.and_then(|setup| setup.start(client)),
            ..Self::default()
        }
    }

    // Install on the first app update. The iOS application and its
    // notification delegate need to exist before requesting a device token.
    pub(crate) fn start_watching(&self) {
        if let Some(service) = &self.subscriptions
            && service.watch_permission
        {
            #[cfg(target_os = "linux")]
            {
                let weak = Arc::downgrade(service);
                rune_notify::on_permission_change(move |permission| {
                    if let Some(service) = weak.upgrade() {
                        service.permission(permission);
                    }
                });
            }
            service.refresh_permission();
        }
    }

    pub(crate) fn watches_permission(&self) -> bool {
        self.subscriptions
            .as_ref()
            .is_some_and(|s| s.watch_permission)
    }

    pub(crate) fn focused(&self) {
        if let Some(service) = &self.subscriptions
            && service.watch_permission
        {
            service.refresh_permission();
        }
    }

    pub(crate) fn identity_changed(&self, client: &Client) {
        if let Some(service) = &self.subscriptions {
            service.identity_changed(client);
        }
    }

    pub(crate) fn reset(&self, client: &Client) {
        self.recent.clear();
        self.identity_changed(client);
    }

    pub(crate) fn drain(&self, timeout: Option<Duration>, close: bool) -> Option<Drain> {
        self.subscriptions.as_ref().map(|s| s.drain(timeout, close))
    }
}

impl Analytics {
    /// Register or rotate an APNs (hex) or Firebase device token for the
    /// configured app ID. Returns true on local admission, including repeats.
    /// Use [`Self::push_subscription_status`] to inspect remote delivery.
    pub fn register_push_notification_token(&self, token: impl Into<String>) -> bool {
        let token = token.into();
        let token = token.trim();
        !token.is_empty()
            && !self.is_opt_out()
            && self
                .push
                .subscriptions
                .as_ref()
                .is_some_and(|s| s.register(Some(token.to_owned())))
    }

    /// Convert the raw bytes from Rune's APNs token hook to lowercase hex.
    pub fn register_apns_token(&self, bytes: &[u8]) -> bool {
        use std::fmt::Write;
        let mut token = String::with_capacity(bytes.len() * 2);
        for byte in bytes {
            write!(&mut token, "{byte:02x}").unwrap();
        }
        self.register_push_notification_token(token)
    }

    /// Forget the current token and queue removal of any server registration.
    /// This does not change OS permissions or disable future registrations.
    pub fn unregister_push_notification_token(&self) -> bool {
        self.push
            .subscriptions
            .as_ref()
            .is_some_and(|s| s.register(None))
    }

    /// Forward a Rune Notify permission result. Denial pauses the subscription
    /// and removes its remote binding. Allowed and provisional resume it.
    /// Backend unavailability alone does not revoke a subscription.
    pub fn set_push_permission(&self, permission: Permission) {
        if let Some(service) = &self.push.subscriptions {
            service.permission(permission);
        }
    }

    /// Recheck the project's push channels and retry pending subscription work.
    pub fn refresh_push_subscriptions(&self) {
        if let Some(service) = &self.push.subscriptions {
            service.refresh();
        }
    }

    /// Inspect the current registration, without exposing the device token.
    pub fn push_subscription_status(&self) -> PushSubscriptionStatus {
        self.push
            .subscriptions
            .as_ref()
            .map_or(PushSubscriptionStatus::Disabled, |s| s.status())
    }

    /// Wait for pending registration and removal work. Returns false on
    /// timeout or a failed attempt. A completed check may still report
    /// [`PushSubscriptionStatus::NoChannel`].
    pub fn flush_push_blocking(&self, timeout: Duration) -> bool {
        self.push
            .drain(Some(timeout), false)
            .is_none_or(Drain::wait)
    }
}
