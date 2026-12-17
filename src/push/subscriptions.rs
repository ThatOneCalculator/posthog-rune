//! One serialized registration per app. Keep the desired token separate from
//! the last possible server binding so an offline logout, token rotation or
//! lost POST response can still be followed by the correct DELETE.
use super::IdentityProvider;
use super::transport::{Outcome, Transport};
use crate::local_state::LocalState;
use crate::stateful::{Client, Config};
use rune_notify::Permission;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Workflows device registration for this client. No token values are exposed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PushSubscriptionStatus {
    /// No subscription configuration or the client cannot use person profiles.
    Disabled,
    /// No device token registered.
    Idle,
    /// Checking permissions or the channel, or updating the registration.
    Pending,
    /// The service accepted this token for the current distinct ID.
    Registered,
    /// Consent or OS permission prevents registration.
    Paused,
    /// The project has no push channel matching the configured app ID.
    NoChannel,
    /// A temporary failure is waiting for retry.
    Retrying,
    /// A rejected request, invalid response or storage failure needs attention.
    Failed,
    /// The client has started shutting down.
    Closed,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Binding {
    pub app_id: String,
    pub distinct_id: String,
    pub device_token: String,
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    app_id: String,
    token: Option<String>,
    denied: bool,
    channel: Option<bool>,
    binding: Option<Binding>,
    confirmed: bool,
}

pub(crate) struct Setup {
    app_id: String,
    transport: Transport,
    storage: LocalState,
    timeout: Duration,
    watch_permission: bool,
    apns: bool,
}

impl Setup {
    pub(super) fn new(
        config: &Config,
        app_id: &str,
        identity: Option<IdentityProvider>,
        watch_permission: bool,
        apns: bool,
    ) -> Option<Self> {
        Some(Self {
            app_id: app_id.to_owned(),
            transport: Transport::new(config, identity)?,
            storage: LocalState::open(config, "posthog-rune-push"),
            timeout: config.shutdown_timeout,
            watch_permission,
            apns,
        })
    }

    pub(super) fn start(self, client: &Client) -> Option<Arc<Subscriptions>> {
        let mut saved: Saved = self.storage.load();
        let changed_channel = !saved.app_id.is_empty() && saved.app_id != self.app_id;
        if saved.app_id != self.app_id {
            // Never offer a previous channel's device token to a different one.
            saved = Saved {
                app_id: self.app_id,
                binding: saved.binding,
                ..Saved::default()
            };
        }
        let shared = Arc::new(Shared {
            storage: self.storage,
            state: Mutex::new(State {
                saved,
                user: user(client),
                dirty: changed_channel,
                permission_pending: self.watch_permission,
                check_channel: true,
                ..State::default()
            }),
            changed: Condvar::new(),
        });
        let worker = shared.clone();
        std::thread::Builder::new()
            .name("posthog-rune-push".into())
            .spawn(move || {
                worker.run(self.transport);
            })
            .ok()?;
        Some(Arc::new(Subscriptions {
            shared,
            timeout: self.timeout,
            watch_permission: self.watch_permission,
            apns: self.apns,
        }))
    }
}

fn user(client: &Client) -> Option<String> {
    (!client.is_opt_out()).then(|| client.get_distinct_id())
}

pub(super) struct Subscriptions {
    shared: Arc<Shared>,
    timeout: Duration,
    pub watch_permission: bool,
    apns: bool,
}

struct Shared {
    storage: LocalState,
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    saved: Saved,
    user: Option<String>,
    permission_pending: bool,
    permission_generation: u64,
    apns_requested: bool,
    check_channel: bool,
    dirty: bool,
    busy: bool,
    failures: u32,
    retry: Option<Instant>,
    failed: bool,
    storage_error: bool,
    closing: Option<Instant>,
}

#[derive(PartialEq, Eq)]
enum Task {
    Channel,
    Delete(Binding),
    Register(Binding),
}

impl State {
    fn changed(&mut self) {
        self.dirty = true;
        self.failed = false;
        self.retry = None;
        self.failures = 0;
    }

    fn task(&self) -> Option<Task> {
        let saved = &self.saved;
        let target = self
            .user
            .as_ref()
            .zip(saved.token.as_ref())
            .filter(|_| !saved.denied);
        if let Some(binding) = &saved.binding
            && !target.is_some_and(|(user, token)| {
                binding.distinct_id == *user
                    && binding.device_token == *token
                    && binding.app_id == saved.app_id
            })
        {
            return Some(Task::Delete(binding.clone()));
        }
        let (user, token) = target?;
        if self.permission_pending {
            return None;
        }
        if self.check_channel {
            return Some(Task::Channel);
        }
        if saved.confirmed || saved.channel == Some(false) {
            return None;
        }
        Some(Task::Register(Binding {
            app_id: saved.app_id.clone(),
            distinct_id: user.clone(),
            device_token: token.clone(),
        }))
    }

    fn pending(&self) -> bool {
        self.busy
            || self.dirty
            || (self.permission_pending && self.saved.token.is_some() && self.closing.is_none())
            || (!self.failed && self.retry.is_none() && self.task().is_some())
    }

    fn status(&self) -> PushSubscriptionStatus {
        use PushSubscriptionStatus::*;
        if self.closing.is_some() {
            Closed
        } else if self.storage_error || self.failed {
            Failed
        } else if self.retry.is_some() {
            Retrying
        } else if self.pending() || self.permission_pending {
            Pending
        } else if self.saved.token.is_none() {
            Idle
        } else if self.user.is_none() || self.saved.denied {
            Paused
        } else if self.saved.channel == Some(false) {
            NoChannel
        } else {
            Registered
        }
    }
}

impl Subscriptions {
    fn change(&self, apply: impl FnOnce(&mut State) -> bool) -> bool {
        let mut state = self.shared.state.lock().unwrap();
        if state.closing.is_some() {
            return false;
        }
        if apply(&mut state) {
            state.changed();
            self.shared.changed.notify_all();
        }
        true
    }

    pub fn register(&self, token: Option<String>) -> bool {
        self.change(|state| {
            if state.saved.token == token {
                return false;
            }
            state.saved.token = token;
            true
        })
    }

    pub fn identity_changed(self: &Arc<Self>, client: &Client) {
        let mut recheck = false;
        self.change(|state| {
            let current = user(client);
            if state.user == current {
                return false;
            }
            recheck = self.watch_permission && state.user.is_none() && current.is_some();
            state.permission_pending |= recheck;
            if current.is_none() {
                state.apns_requested = false;
            }
            state.user = current;
            true
        });
        if recheck {
            self.refresh_permission();
        }
    }

    pub fn refresh(&self) {
        self.change(|state| {
            state.check_channel = true;
            true
        });
    }

    pub fn refresh_permission(self: &Arc<Self>) {
        let generation = {
            let mut state = self.shared.state.lock().unwrap();
            if state.closing.is_some() {
                return;
            }
            state.permission_generation += 1;
            state.permission_generation
        };
        let weak = Arc::downgrade(self);
        rune_notify::permission(move |permission| {
            if let Some(service) = weak.upgrade() {
                service.apply_permission(permission, Some(generation));
            }
        });
    }

    pub fn permission(&self, permission: Permission) {
        self.apply_permission(permission, None);
    }

    pub fn apns_failed(&self) {
        // Let the next permission check retry a failed native registration.
        self.shared.state.lock().unwrap().apns_requested = false;
    }

    fn apply_permission(&self, permission: Permission, generation: Option<u64>) {
        let mut request_token = false;
        self.change(|state| {
            if generation.is_some_and(|v| state.permission_generation != v) {
                return false;
            }
            state.permission_generation += 1;
            let was_pending = std::mem::take(&mut state.permission_pending);
            let denied = match permission {
                Permission::Denied | Permission::NotDetermined => true,
                Permission::Allowed | Permission::Provisional => false,
                _ => return was_pending,
            };
            // An unavailable backend may have completed the initial check.
            // Request on the first actual grant, then only after a revocation.
            let eligible = self.apns && !denied && state.user.is_some();
            request_token = eligible && !state.apns_requested;
            state.apns_requested = eligible;
            let changed = state.saved.denied != denied;
            state.saved.denied = denied;
            was_pending || changed
        });
        if request_token {
            #[cfg(target_os = "ios")]
            rune::ios::register_remote_notifications();
        }
    }

    pub fn status(&self) -> PushSubscriptionStatus {
        self.shared.state.lock().unwrap().status()
    }

    pub fn drain(&self, timeout: Option<Duration>, close: bool) -> Drain {
        let mut state = self.shared.state.lock().unwrap();
        let mut deadline =
            Instant::now() + timeout.unwrap_or(self.timeout).min(Duration::from_secs(60));
        if close {
            deadline = *state.closing.get_or_insert(deadline);
            // A slow provider or HTTP request must not strand a logout until
            // it returns. Checkpoint changes before closing the SDK identity.
            if state.dirty {
                self.shared.checkpoint(&mut state);
            }
            self.shared.changed.notify_all();
        }
        Drain {
            shared: self.shared.clone(),
            deadline,
        }
    }
}

impl Drop for Subscriptions {
    fn drop(&mut self) {
        self.drain(None, true);
    }
}

pub(crate) struct Drain {
    shared: Arc<Shared>,
    deadline: Instant,
}

impl Drain {
    pub(crate) fn wait(self) -> bool {
        let state = self.shared.state.lock().unwrap();
        let (state, _) = self
            .shared
            .changed
            .wait_timeout_while(
                state,
                self.deadline.saturating_duration_since(Instant::now()),
                |s| s.pending(),
            )
            .unwrap();
        !state.pending() && !state.failed && !state.storage_error && state.retry.is_none()
    }
}

impl Shared {
    fn checkpoint(&self, state: &mut State) {
        state.storage_error = self.storage.save(&state.saved).is_err();
        state.dirty = false;
    }

    // Called after the optional identity provider, just before HTTP. Record
    // only a token that might actually reach the server. A lost response
    // then leaves enough information for a later removal.
    fn prepare_request(&self, task: &Task) -> bool {
        let mut state = self.state.lock().unwrap();
        if state.closing.is_some_and(|end| Instant::now() >= end)
            || state.task().as_ref() != Some(task)
        {
            return false;
        }
        match task {
            Task::Register(device) if state.saved.binding.is_none() => {
                state.saved.binding = Some(device.clone());
                self.checkpoint(&mut state);
            }
            Task::Delete(_) if state.saved.confirmed => {
                state.saved.confirmed = false;
                self.checkpoint(&mut state);
            }
            _ => {}
        }
        true
    }

    fn run(&self, transport: Transport) {
        // reqwest::blocking creates its own runtime. Keep construction and
        // destruction off both Rune's UI thread and any caller's async runtime.
        let client = transport.client();
        let mut state = self.state.lock().unwrap();
        loop {
            if state.dirty {
                self.checkpoint(&mut state);
                self.changed.notify_all();
            }
            if state.closing.is_some_and(|end| Instant::now() >= end) {
                return;
            }
            if let Some(at) = state.retry {
                if state.closing.is_some() {
                    return;
                }
                if let Some(delay) = at.checked_duration_since(Instant::now()) {
                    state = self.changed.wait_timeout(state, delay).unwrap().0;
                    continue;
                }
                state.retry = None;
            }
            let Some(task) = state.task().filter(|_| !state.failed) else {
                if state.closing.is_some() {
                    return;
                }
                state = self.changed.wait(state).unwrap();
                continue;
            };
            let Some(client) = &client else {
                state.failed = true;
                self.changed.notify_all();
                continue;
            };
            state.busy = true;
            match &task {
                Task::Channel => {
                    state.check_channel = false;
                    let app_id = state.saved.app_id.clone();
                    drop(state);
                    let channel = transport.channel(client, &app_id);
                    state = self.state.lock().unwrap();
                    if let Some(enabled) = channel
                        && state.closing.is_none_or(|at| Instant::now() < at)
                    {
                        state.saved.channel = Some(enabled);
                        if !enabled {
                            state.saved.confirmed = false;
                        }
                        state.dirty = true;
                    }
                }
                Task::Delete(device) | Task::Register(device) => {
                    let remove = matches!(task, Task::Delete(_));
                    let first_attempt = !remove && state.saved.binding.is_none();
                    drop(state);
                    let reply =
                        transport.send(client, device, remove, || self.prepare_request(&task));
                    state = self.state.lock().unwrap();
                    if state.closing.is_some_and(|at| Instant::now() >= at) {
                        state.busy = false;
                        self.changed.notify_all();
                        return;
                    }
                    if first_attempt && matches!(reply, Outcome::Rejected) {
                        state.saved.binding = None;
                        state.dirty = true;
                    }
                    // A new intent can arrive during HTTP. Commit the actual
                    // server result, then re-evaluate against the latest intent.
                    match reply {
                        Outcome::Sent => {
                            if remove {
                                state.saved.binding = None;
                            }
                            state.saved.confirmed = !remove;
                            state.changed();
                        }
                        Outcome::NoChannel => {
                            state.saved.binding = None;
                            state.saved.confirmed = false;
                            state.saved.channel = Some(false);
                            state.changed();
                        }
                        _ if state.task().as_ref() != Some(&task) => {}
                        Outcome::Retry(after) => {
                            let backoff = Duration::from_secs(1 << state.failures.min(6));
                            let delay = after
                                .unwrap_or(backoff)
                                .clamp(Duration::from_secs(1), Duration::from_secs(3600));
                            state.failures = state.failures.saturating_add(1);
                            state.retry = Some(Instant::now() + delay);
                        }
                        Outcome::Rejected | Outcome::Failed => state.failed = true,
                        Outcome::Superseded => {}
                    }
                }
            }
            state.busy = false;
            self.changed.notify_all();
        }
    }
}
