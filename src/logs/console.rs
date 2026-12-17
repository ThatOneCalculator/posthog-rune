//! Attach rrweb plugin events to the next matching mobile screenshot, ahead
//! of app filters. Do not create analytics events or trigger extra draws.
use super::{Client, Config, LogRecord, Ordering};
use posthog::Event;
use rune_log::Level;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock, Weak, atomic::AtomicBool};
use std::time::Duration;

const MAX_RECORDS: usize = 64;
const MAX_AGE_MS: u64 = 5_000;
const MAX_CHARS: usize = 2_000;

pub(super) struct Registration(Arc<OnceLock<Weak<Console>>>);

impl Registration {
    pub(super) fn prepare(config: &mut Config) -> Self {
        let slot = Arc::new(OnceLock::<Weak<Console>>::new());
        let hook = slot.clone();
        config.before_send(move |mut event| {
            if event.event_name() == "$snapshot"
                && let Some(console) = hook.get().and_then(Weak::upgrade)
            {
                console.attach(&mut event);
            }
            Some(event)
        });
        Self(slot)
    }

    pub(super) fn install(self) -> Arc<Console> {
        let console = Arc::new(Console {
            visible: AtomicBool::new(true),
            queue: Mutex::default(),
        });
        let _ = self.0.set(Arc::downgrade(&console));
        console
    }
}

pub(super) struct Console {
    visible: AtomicBool,
    queue: Mutex<Queue>,
}

#[derive(Default)]
struct Queue {
    person: String,
    session: String,
    messages: VecDeque<(u64, Value)>,
}

impl Console {
    pub(super) fn active(&self, client: &Client) -> bool {
        self.visible.load(Ordering::Acquire) && client.session_replay().is_active()
    }

    pub(super) fn clear(&self) {
        *self.queue.lock().unwrap() = Queue::default();
    }

    pub(super) fn push(
        &self,
        record: &LogRecord,
        now: Duration,
        person: &str,
        session: &str,
        current: impl FnOnce() -> bool,
    ) -> bool {
        let at = now.as_millis() as u64;
        let level = match record.level {
            Level::Error => "error",
            Level::Warn => "warn",
            Level::Info => "info",
            Level::Debug => "debug",
            Level::Trace => "trace",
        };
        let text = match record.body.char_indices().nth(MAX_CHARS) {
            Some((end, _)) => format!("{}...[truncated]", &record.body[..end]),
            None => record.body.clone(),
        };
        // Same native payload shape as PostHog iOS. Structured fields
        // (including source paths and identifiers) stay out of the console.
        let plugin = json!({"type":6, "timestamp":at, "data":{
            "plugin":"rrweb/console@1", "payload":{"level":level, "payload":text}
        }});
        let mut q = self.queue.lock().unwrap();
        if !current() || !self.visible.load(Ordering::Acquire) {
            return false;
        }
        if q.person != person || q.session != session {
            q.messages.clear();
            q.person = person.to_owned();
            q.session = session.to_owned();
        }
        if q.messages.len() == MAX_RECORDS {
            q.messages.pop_front();
        }
        q.messages.push_back((at, plugin));
        true
    }

    fn attach(&self, event: &mut Event) {
        let props = event.properties();
        let Some(data) = props.get("$snapshot_data").and_then(Value::as_array) else {
            return;
        };
        let [meta, full, ..] = data.as_slice() else {
            return;
        };
        let Some(at) = meta["timestamp"].as_u64() else {
            return;
        };
        if props.get("$snapshot_source").and_then(Value::as_str) != Some("mobile")
            || meta["type"] != 4
            || full["type"] != 2
            || full["data"]["wireframes"][0]["type"] != "screenshot"
        {
            return;
        }
        let mut q = self.queue.lock().unwrap();
        if q.messages.is_empty()
            || q.person != event.distinct_id()
            || props.get("$session_id").and_then(Value::as_str) != Some(q.session.as_str())
        {
            return;
        }
        let Some(Value::Array(mut frames)) = event.remove_prop("$snapshot_data") else {
            return;
        };
        // Concurrent formatters can finish out of order. Retain records
        // emitted while the frame was being copied from the GPU.
        q.messages.make_contiguous().sort_by_key(|(time, _)| *time);
        let end = q.messages.partition_point(|(time, _)| *time <= at);
        for (time, record) in q.messages.drain(..end) {
            if at - time <= MAX_AGE_MS {
                frames.push(record);
            }
        }
        drop(q);
        let _ = event.insert_prop("$snapshot_data", frames);
    }
}

impl super::Service {
    pub(crate) fn has_console(&self) -> bool {
        self.console.is_some()
    }

    pub(crate) fn visibility(&self, visible: bool) {
        if let Some(console) = &self.console {
            console.visible.store(visible, Ordering::Release);
            if !visible {
                console.clear();
            }
        }
    }
}
