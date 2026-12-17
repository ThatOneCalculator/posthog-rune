//! Notification responses use the normal SDK capture path, including consent,
//! session attribution and the app's before_send hooks.
use crate::Analytics;
use crate::stateful::{Capture, CaptureOutcome};
use rune_notify::Click;
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A notification the user opened. Pass a Rune [`Click`] directly when possible.
/// For provider callbacks, supply the original payload and any desired display
/// text. Only the `posthog` entry of the payload is mapped to event properties.
#[derive(Default)]
#[must_use]
pub struct PushOpen {
    title: Option<String>,
    subtitle: Option<String>,
    body: Option<String>,
    action: Option<String>,
    delivery_id: Option<String>,
    attribution: Option<Value>,
}

impl PushOpen {
    /// Start an open without display text or attribution.
    pub fn new() -> Self {
        Self::default()
    }

    /// Include the displayed notification title.
    pub fn title(mut self, value: impl Into<String>) -> Self {
        self.title = Some(value.into());
        self
    }

    /// Include the displayed notification subtitle.
    pub fn subtitle(mut self, value: impl Into<String>) -> Self {
        self.subtitle = Some(value.into());
        self
    }

    /// Include the displayed notification body.
    pub fn body(mut self, value: impl Into<String>) -> Self {
        self.body = Some(value.into());
        self
    }

    /// Include a button identifier. Omit for a default tap.
    pub fn action(mut self, value: impl Into<String>) -> Self {
        self.action = Some(value.into());
        self
    }

    /// Distinguish repeated deliveries of the same workflow action locally.
    /// This identifier is never attached to the event.
    pub fn delivery_id(mut self, value: impl Into<String>) -> Self {
        self.delivery_id = Some(value.into());
        self
    }

    /// Extract `posthog` from an APNs or FCM payload. The entry may be a
    /// JSON object or its string encoding. Other payload fields are ignored.
    pub fn payload(mut self, mut payload: Value) -> Self {
        self.attribution = match payload.get_mut("posthog").map(Value::take) {
            Some(Value::String(s)) => serde_json::from_str(&s).ok(),
            other => other,
        };
        self
    }

    fn event(self) -> Capture {
        let mut event = Capture::new("$push_notification_opened");
        for (key, value) in [
            ("$notification_title", self.title),
            ("$notification_subtitle", self.subtitle),
            ("$notification_body", self.body),
        ] {
            if let Some(value) = value.filter(|s| !s.is_empty()) {
                event.properties.insert(key.into(), value.into());
            }
        }
        if let Some(Value::Object(properties)) = self.attribution {
            for (key, value) in properties {
                event
                    .properties
                    .insert(format!("$notification_{key}"), value);
            }
        }
        if let Some(action) = self
            .action
            .filter(|s| !s.is_empty() && s != "com.apple.UNNotificationDefaultActionIdentifier")
        {
            event
                .properties
                .insert("$notification_action".into(), action.into());
        }
        event
    }
}

impl From<&Click> for PushOpen {
    fn from(click: &Click) -> Self {
        Self {
            action: click.action().map(str::to_owned),
            delivery_id: Some(click.id.clone()),
            attribution: click
                .get("posthog")
                .and_then(|s| serde_json::from_str(s).ok()),
            ..Self::default()
        }
    }
}

impl From<Click> for PushOpen {
    fn from(click: Click) -> Self {
        Self::from(&click)
    }
}

// Mirror the iOS SDK's five-minute, twenty-entry window. Only a PostHog
// invocation identifies a tap across automatic and app-supplied callbacks.
const WINDOW: Duration = Duration::from_secs(300);
const CAPACITY: usize = 20;

#[derive(Default)]
pub(super) struct Recent(Mutex<VecDeque<Entry>>);

struct Entry {
    invocation: String,
    action: String,
    delivery: Option<String>,
    at: Instant,
}

impl Recent {
    pub(super) fn clear(&self) {
        self.0.lock().unwrap().clear();
    }

    fn admit(&self, open: &PushOpen) -> bool {
        let Some(data) = open.attribution.as_ref() else {
            return true;
        };
        let Some(invocation) = data["invocation_id"].as_str().filter(|s| !s.is_empty()) else {
            return true;
        };
        let action = data["action_id"].as_str().unwrap_or_default();
        let delivery = open.delivery_id.as_deref().filter(|s| !s.is_empty());
        let mut entries = self.0.lock().unwrap();
        let now = Instant::now();
        entries.retain(|e| now.duration_since(e.at) < WINDOW);
        if let Some(index) = entries
            .iter()
            .position(|e| e.invocation == invocation && e.action == action)
        {
            let prior = entries[index].delivery.as_deref();
            if !matches!((prior, delivery), (Some(a), Some(b)) if a != b) {
                return false;
            }
            entries.remove(index);
        }
        if entries.len() == CAPACITY {
            entries.pop_front();
        }
        entries.push_back(Entry {
            invocation: invocation.into(),
            action: action.into(),
            delivery: delivery.map(str::to_owned),
            at: now,
        });
        true
    }
}

impl Analytics {
    /// Capture `$push_notification_opened` for a [`Click`] or a [`PushOpen`].
    /// Works without installing a global click callback. Returns
    /// [`CaptureOutcome::Dropped`] for a repeated PostHog tap within five minutes.
    /// A click's action and `posthog` metadata are used. Reply text, activation
    /// tokens and unrelated user info are left with the app.
    pub fn capture_push_notification_opened(&self, input: impl Into<PushOpen>) -> CaptureOutcome {
        if self.is_disabled() {
            return CaptureOutcome::Disabled;
        }
        if self.is_opt_out() {
            return CaptureOutcome::OptedOut;
        }
        let open = input.into();
        if !self.push.recent.admit(&open) {
            return CaptureOutcome::Dropped;
        }
        self.capture(open.event())
    }
}
