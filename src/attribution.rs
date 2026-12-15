//! Capture incoming URLs and keep campaign context separate from the open event.
use crate::{
    Analytics,
    stateful::{Capture, CaptureOutcome, Config},
};
use posthog::Event;
use serde_json::{Map, Value};
use std::sync::{Arc, Mutex};
use std::thread::{self, ThreadId};
use url::Url;

const OPENED: &str = "Deep Link Opened";
const FIELDS: [&str; 5] = [
    "utm_source",
    "utm_medium",
    "utm_campaign",
    "utm_content",
    "utm_term",
];

fn campaign(url: &Url) -> Map<String, Value> {
    let mut values = Map::new();
    for (key, value) in url.query_pairs() {
        let value = value.trim();
        if FIELDS.contains(&key.as_ref()) && !value.is_empty() {
            values
                .entry(key.into_owned())
                .or_insert_with(|| value.into());
        }
    }
    values
}

// One registered property replaces the whole campaign atomically, with no
// collisions with UTM properties registered by the application. Both internal
// keys are removed before application hooks, even after an upgrade or opt-out.
const SAVED: &str = "$posthog_rune_campaign";
const INCOMING: &str = "$posthog_rune_incoming";

#[derive(Default)]
pub(crate) struct Attribution {
    pending: Mutex<Option<Pending>>,
}

struct Pending {
    thread: ThreadId,
    filtered: Map<String, Value>,
}

impl Attribution {
    // Install before user-configured filters. The SDK exposes restored context
    // via enriched events only. Disabled apps discard the sole strong reference
    // before client initialization, so restored values can never be projected.
    pub(crate) fn prepare(config: &mut Config) -> Arc<Self> {
        let state = Arc::new(Self::default());
        let enabled = Arc::downgrade(&state);
        config.before_send(move |mut event| {
            let saved = event.remove_prop(SAVED);
            let incoming = event.remove_prop(INCOMING);
            if let Some(latest) = incoming.as_ref().or(saved.as_ref())
                && enabled.strong_count() != 0
            {
                attach_campaign(&mut event, saved.as_ref(), latest, incoming.is_some());
            }
            Some(event)
        });
        state
    }

    // Observe only this adapter's synchronous link capture after application
    // filters. Never hold the lock while calling the SDK or user code.
    pub(crate) fn install(self: Arc<Self>, config: &mut Config) -> Arc<Self> {
        let state = self.clone();
        config.before_send(move |event| {
            if event.event_name() == OPENED
                && let Some(pending) = state.pending.lock().unwrap().as_mut()
                && pending.thread == thread::current().id()
            {
                for key in FIELDS {
                    for name in [key.to_owned(), format!("$initial_{key}")] {
                        if let Some(value) = event.properties().get(&name).filter(|v| v.is_string())
                        {
                            pending.filtered.insert(name, value.clone());
                        }
                    }
                }
            }
            Some(event)
        });
        self
    }
}

fn attach_campaign(event: &mut Event, saved: Option<&Value>, latest: &Value, opened: bool) {
    // Respect the SDK profile policy. Anonymous campaigns become person
    // properties on identification, with explicit application values winning.
    let update_person = (opened || event.event_name() == "$identify")
        && event
            .options()
            .get("process_person_profile")
            .and_then(Value::as_bool)
            == Some(true);
    let mut first = Map::new();
    let mut current = Map::new();
    for key in FIELDS {
        let initial = format!("$initial_{key}");
        if opened {
            // A tag registered by an app must not become part of an incoming
            // campaign. It still takes precedence on ordinary events.
            event.remove_prop(key);
            event.remove_prop(&initial);
        }
        if let Some(value) = latest.get(key) {
            if !event.properties().contains_key(key) {
                let _ = event.insert_prop(key, value);
            }
            if update_person {
                current.insert(key.to_owned(), value.clone());
            }
        }
        // A later partial campaign must not fill holes in the first one.
        let initial_value = match saved {
            Some(saved) => saved.get(&initial),
            None => latest.get(key),
        };
        if let Some(value) = initial_value {
            if !event.properties().contains_key(&initial) {
                let _ = event.insert_prop(&initial, value);
            }
            if update_person {
                first.insert(initial, value.clone());
            }
        }
    }
    for (key, mut fields) in [("$set_once", first), ("$set", current)] {
        if fields.is_empty() {
            continue;
        }
        if let Some(existing) = event.properties().get(key) {
            let Some(map) = existing.as_object() else {
                continue;
            };
            fields.extend(map.clone());
        }
        let _ = event.insert_prop(key, fields);
    }
}

impl Analytics {
    /// Capture the full absolute URL on `Deep Link Opened`, including its
    /// query and fragment. Only campaign fields are saved for future events.
    /// Requires [`crate::PostHog::deep_link_attribution`]. Call from your own
    /// `App::on_open_url` only if replacing the adapter's URL hook.
    pub fn capture_deep_link(&self, raw: &str) -> CaptureOutcome {
        self.capture_link(raw, None)
    }

    /// Like [`Self::capture_deep_link`], with a referring URL or source app
    /// identifier. Rune's automatic URL hook supplies no referrer.
    pub fn capture_deep_link_with_referrer(&self, raw: &str, referrer: &str) -> CaptureOutcome {
        self.capture_link(raw, Some(referrer))
    }

    fn capture_link(&self, raw: &str, referrer: Option<&str>) -> CaptureOutcome {
        let Some(state) = &self.attribution else {
            return CaptureOutcome::Disabled;
        };
        if self.is_opt_out() {
            return CaptureOutcome::OptedOut;
        }
        let Ok(url) = Url::parse(raw) else {
            return CaptureOutcome::Invalid;
        };
        let mut event = Capture::new(OPENED);
        event.properties.insert("url".into(), raw.into());
        if let Some(source) = referrer {
            event.properties.insert("$referrer".into(), source.into());
            if let Ok(source) = Url::parse(source)
                && let Some(host) = source.host_str()
            {
                event
                    .properties
                    .insert("$referring_domain".into(), host.into());
            }
        }
        event
            .properties
            .insert(INCOMING.into(), Value::Object(campaign(&url)));
        {
            let mut pending = state.pending.lock().unwrap();
            if pending.is_some() {
                return CaptureOutcome::Reentrant;
            }
            *pending = Some(Pending {
                thread: thread::current().id(),
                filtered: Map::new(),
            });
        }
        self.clear_presses();
        let owner = self.get_anonymous_id();
        let result = self.capture(event);
        let pending = state
            .pending
            .lock()
            .unwrap()
            .take()
            .expect("link capture in progress");
        if matches!(result, CaptureOutcome::Accepted { .. })
            && FIELDS.iter().any(|&k| pending.filtered.contains_key(k))
            && !self.is_opt_out()
            && owner == self.get_anonymous_id()
        {
            self.register([(SAVED.into(), Value::Object(pending.filtered))].into());
        }
        result
    }
}
