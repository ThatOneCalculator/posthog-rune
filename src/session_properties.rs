//! Session-scoped event defaults. The SDK's regular register() persists
//! properties across sessions, so these stay outside its identity store.
use crate::Analytics;
use crate::stateful::{Client, Config};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub(crate) struct SessionProperties(Mutex<Option<Session>>);

struct Session {
    id: String,
    values: HashMap<String, Value>,
}

impl SessionProperties {
    pub(crate) fn prepare(config: &mut Config) -> Arc<Self> {
        let store = Arc::new(Self::default());
        let hook = store.clone();
        config.before_send(move |mut event| {
            // Use the event's own session, including for captures crossing a
            // rotation. Looking up a live ID here can itself start a session.
            if event.event_name() != "$snapshot"
                && let Some(id) = event
                    .properties()
                    .get("$session_id")
                    .and_then(Value::as_str)
                && let Some(session) = hook.0.lock().unwrap().as_ref()
                && session.id == id
            {
                for (key, value) in &session.values {
                    if !event.properties().contains_key(key) {
                        let _ = event.insert_prop(key, value);
                    }
                }
            }
            Some(event)
        });
        store
    }

    pub(crate) fn clear(&self) {
        *self.0.lock().unwrap() = None;
    }
}

impl Analytics {
    /// Add in-memory event defaults for the current PostHog session. Reusing
    /// a key replaces its session value. Explicit and SDK-supplied values win.
    /// The app's `before_send` filters see the resulting properties.
    ///
    /// Automatic foreground mode can start a session. In manual mode call
    /// `start_session()` first. Returns false when there is no session, the
    /// client is opted out, or the adapter hook wasn't installed (for example
    /// with [`Self::from_client`]).
    pub fn register_for_session(&self, properties: HashMap<String, Value>) -> bool {
        let Some(store) = &self.session_properties else {
            return false;
        };
        let mut current = store.0.lock().unwrap();
        if properties.is_empty() || self.is_opt_out() {
            return false;
        }
        let Some(id) = self.get_session_id() else {
            return false;
        };
        let id = id.to_string();
        match current.as_mut() {
            Some(session) if session.id == id => session.values.extend(properties),
            _ => {
                *current = Some(Session {
                    id,
                    values: properties,
                })
            }
        }
        true
    }

    /// Remove a session default without affecting persistent properties or
    /// starting another session. Returns whether a key was removed.
    pub fn unregister_for_session(&self, key: &str) -> bool {
        self.session_properties.as_ref().is_some_and(|store| {
            let mut current = store.0.lock().unwrap();
            current
                .as_mut()
                .is_some_and(|session| session.values.remove(key).is_some())
        })
    }

    // Serialize synchronous SDK session changes with registration on other
    // clones. Otherwise a late clear could erase the new session's defaults.
    // Never hold this lock across capture, shutdown or application callbacks.
    pub(crate) fn change_session(&self, change: fn(&Client)) {
        let current = self
            .session_properties
            .as_ref()
            .map(|store| store.0.lock().unwrap());
        change(&self.client);
        if let Some(mut current) = current {
            *current = None;
        }
    }

    /// End the SDK session and discard its event defaults.
    pub fn end_session(&self) {
        self.change_session(Client::end_session);
    }

    /// Rotate the SDK session ID and discard its event defaults.
    pub fn reset_session(&self) {
        self.change_session(Client::reset_session);
    }
}
