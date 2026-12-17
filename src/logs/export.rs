//! A bounded, in-memory OTLP queue per client. One worker owns HTTP and
//! retry state. Log callers never wait for the network or for queue space.
use super::{Config, LogRecord, Service, otlp, screens};
use crate::Analytics;
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

const MAX_BATCH_BYTES: usize = 512 * 1024;
const MAX_QUEUE_BYTES: usize = 4 * 1024 * 1024;

/// Per-client OTLP delivery counters. No messages or credentials are retained.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogStats {
    /// Records admitted to the queue.
    pub accepted: u64,
    /// Records acknowledged by the HTTP endpoint.
    pub sent: u64,
    /// Admitted records discarded or rejected during delivery.
    pub failed: u64,
    /// Records rejected before admission because of rate, size, capacity or
    /// an unavailable transport. Filtered and opted-out calls are excluded.
    pub dropped: u64,
    /// Subset of [`Self::dropped`] rejected by the structured log rate limit.
    pub rate_limited: u64,
}

/// Owned by the queue so all producers spend the same allowance. Rolling
/// the window on admission needs neither a timer nor a wall clock.
#[derive(Default)]
pub(super) struct RateLimit {
    max_logs: usize,
    window: Duration,
    start: Option<Instant>,
    used: usize,
}

impl RateLimit {
    pub(super) fn new(max_logs: usize, window: Duration) -> Self {
        Self {
            max_logs,
            window,
            ..Self::default()
        }
    }

    fn in_window(&self, now: Instant) -> bool {
        self.start
            .is_some_and(|at| now.duration_since(at) < self.window)
    }

    fn exhausted(&self, now: Instant) -> bool {
        self.used >= self.max_logs && self.in_window(now)
    }

    fn record(&mut self, now: Instant) {
        if self.max_logs == 0 || self.window.is_zero() {
            return;
        }
        if !self.in_window(now) {
            self.start = Some(now);
            self.used = 0;
        }
        self.used += 1;
    }
}

pub(super) struct Options {
    destination: Option<otlp::Destination>,
    capacity: usize,
    batch: usize,
    interval: Duration,
    timeout: Duration,
    rate_limit: RateLimit,
}

impl Options {
    pub(super) fn new(config: &Config, name: String, rate_limit: RateLimit) -> Self {
        let capacity = config.max_queue_size.clamp(1, 4096);
        Self {
            destination: otlp::Destination::new(config, name),
            capacity,
            batch: config
                .flush_at
                .clamp(1, config.max_batch_size.clamp(1, capacity.min(256))),
            interval: config
                .flush_interval
                .clamp(Duration::from_millis(1), Duration::from_secs(3600)),
            timeout: config.shutdown_timeout.min(Duration::from_secs(60)),
            rate_limit,
        }
    }

    pub(super) fn start(self, tracker: Option<&Arc<screens::Tracker>>) -> Exporter {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                rate_limit: self.rate_limit,
                ..State::default()
            }),
            changed: Condvar::new(),
        });
        let worker = shared.clone();
        let batch = self.batch;
        let interval = self.interval;
        let spawned = self.destination.and_then(|destination| {
            std::thread::Builder::new()
                .name("posthog-rune-logs".into())
                .spawn(move || {
                    if let Some(transport) = destination.connect() {
                        worker.run(transport, batch, interval);
                    }
                    worker.finish();
                })
                .ok()
        });
        if spawned.is_none() {
            shared.finish();
        }
        Exporter {
            shared,
            capacity: self.capacity,
            timeout: self.timeout,
            tracker: tracker.map(Arc::downgrade),
            manual: Mutex::default(),
        }
    }
}

pub(super) struct Exporter {
    shared: Arc<Shared>,
    capacity: usize,
    timeout: Duration,
    tracker: Option<Weak<screens::Tracker>>,
    manual: Mutex<String>,
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

struct Entry {
    id: u64,
    enqueued: Instant,
    bytes: Vec<u8>,
}

#[derive(Default)]
struct State {
    queue: VecDeque<Entry>,
    queued_bytes: usize,
    rate_limit: RateLimit,
    in_flight: Option<u64>,
    generation: u64,
    flush_through: u64,
    deadline: Option<Instant>,
    stopped: bool,
    stats: LogStats,
}

impl State {
    fn reject_if_limited(&mut self, now: Instant) -> bool {
        if !self.rate_limit.exhausted(now) {
            return false;
        }
        self.stats.dropped += 1;
        self.stats.rate_limited += 1;
        true
    }

    fn admit(&mut self, bytes: Option<Vec<u8>>, capacity: usize, enqueued: Instant) -> bool {
        if self.reject_if_limited(enqueued) {
            return false;
        }
        let Some(bytes) = bytes.filter(|bytes| {
            !self.stopped
                && self.deadline.is_none()
                && self.queue.len() < capacity
                && self.queued_bytes + bytes.len() <= MAX_QUEUE_BYTES
        }) else {
            self.stats.dropped += 1;
            return false;
        };
        self.rate_limit.record(enqueued);
        self.stats.accepted += 1;
        self.queued_bytes += bytes.len();
        self.queue.push_back(Entry {
            id: self.stats.accepted,
            bytes,
            enqueued,
        });
        true
    }

    fn discard(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.stats.failed += self.queue.len() as u64;
        self.queue.clear();
        self.queued_bytes = 0;
    }

    fn pending(&self, target: u64) -> bool {
        self.in_flight.is_some_and(|id| id <= target)
            || self.queue.front().is_some_and(|entry| entry.id <= target)
    }

    fn remaining(&self) -> Duration {
        self.deadline.map_or(Duration::MAX, |at| {
            at.saturating_duration_since(Instant::now())
        })
    }
}

pub(crate) struct Drain {
    shared: Arc<Shared>,
    deadline: Instant,
    target: u64,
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
                |state| state.pending(self.target),
            )
            .unwrap();
        !state.pending(self.target)
    }
}

impl Exporter {
    pub(super) fn with_context(
        &self,
        mut record: LogRecord,
        person: &str,
        session: Option<&str>,
    ) -> LogRecord {
        let attrs = &mut record.attributes;
        attrs.insert("posthogDistinctId".into(), person.into());
        attrs.remove("sessionId");
        if let Some(id) = session {
            attrs.insert("sessionId".into(), id.into());
        }
        if let Some(tracker) = self.tracker.as_ref().and_then(Weak::upgrade) {
            if let Some((window, name)) = tracker.log_context() {
                attrs.insert("screen.name".into(), name.into());
                attrs.insert("rune_window".into(), window.into());
            }
        } else {
            let screen = self.manual.lock().unwrap();
            if !screen.is_empty() {
                attrs.insert("screen.name".into(), screen.as_str().into());
            }
        }
        record
    }

    pub(super) fn push(
        &self,
        record: LogRecord,
        time: Duration,
        current: impl Fn() -> bool,
    ) -> bool {
        // Skip JSON encoding during a burst when we can check without waiting.
        // Another producer may take the last slot while we encode.
        if let Ok(mut state) = self.shared.state.try_lock()
            && (!current() || state.reject_if_limited(Instant::now()))
        {
            return false;
        }
        let bytes = otlp::record(record, time);
        let mut state = self.shared.state.lock().unwrap();
        if !current() || !state.admit(bytes, self.capacity, Instant::now()) {
            return false;
        }
        self.shared.changed.notify_all();
        true
    }

    pub(super) fn discard(&self) {
        self.shared.state.lock().unwrap().discard();
        self.shared.changed.notify_all();
    }

    fn drain(&self, timeout: Option<Duration>, close: bool) -> Drain {
        let mut state = self.shared.state.lock().unwrap();
        let mut deadline =
            Instant::now() + timeout.unwrap_or(self.timeout).min(Duration::from_secs(60));
        state.flush_through = state.stats.accepted;
        if close {
            deadline = *state.deadline.get_or_insert(deadline);
        }
        self.shared.changed.notify_all();
        Drain {
            shared: self.shared.clone(),
            target: state.flush_through,
            deadline,
        }
    }

    pub(super) fn flush(&self, timeout: Option<Duration>) -> Drain {
        self.drain(timeout, false)
    }
    pub(super) fn close(&self, timeout: Option<Duration>) -> Drain {
        self.drain(timeout, true)
    }
}

impl Drop for Exporter {
    fn drop(&mut self) {
        self.close(None);
    }
}

impl Shared {
    fn finish(&self) {
        let mut state = self.state.lock().unwrap();
        state.stopped = true;
        state.discard();
        self.changed.notify_all();
    }

    fn run(&self, transport: otlp::Transport, batch: usize, interval: Duration) {
        loop {
            let mut state = self.state.lock().unwrap();
            loop {
                if state.remaining().is_zero() {
                    return;
                }
                if let Some(first) = state.queue.front() {
                    let delay = interval.saturating_sub(first.enqueued.elapsed());
                    if delay.is_zero()
                        || state.queue.len() >= batch
                        || first.id <= state.flush_through
                        || state.queued_bytes >= MAX_BATCH_BYTES
                    {
                        break;
                    }
                    state = self.changed.wait_timeout(state, delay).unwrap().0;
                } else if state.deadline.is_some() {
                    return;
                } else {
                    state = self.changed.wait(state).unwrap();
                }
            }
            let generation = state.generation;
            state.in_flight = state.queue.front().map(|e| e.id);
            let mut records = Vec::new();
            let mut size = 0;
            while records.len() < batch
                && state
                    .queue
                    .front()
                    .is_some_and(|e| size + e.bytes.len() <= MAX_BATCH_BYTES)
            {
                let entry = state.queue.pop_front().unwrap();
                size += entry.bytes.len();
                records.push(entry.bytes);
            }
            state.queued_bytes -= size;
            drop(state);

            let count = records.len();
            let body = transport.body(&records);
            let sent = self.send(&transport, &body, count, generation);
            let mut state = self.state.lock().unwrap();
            state.in_flight = None;
            state.stats.sent += sent as u64;
            state.stats.failed += (count - sent) as u64;
            self.changed.notify_all();
        }
    }

    fn send(
        &self,
        transport: &otlp::Transport,
        body: &[u8],
        count: usize,
        generation: u64,
    ) -> usize {
        for delay in [0, 200, 800] {
            let state = self.state.lock().unwrap();
            let (state, _) = self
                .changed
                .wait_timeout_while(state, Duration::from_millis(delay), |s| {
                    s.generation == generation && s.deadline.is_none()
                })
                .unwrap();
            let remaining = state.remaining();
            if generation != state.generation || remaining.is_zero() {
                break;
            }
            drop(state);
            match transport.send(body, remaining) {
                otlp::Response::Complete { rejected } => return count.saturating_sub(rejected),
                otlp::Response::Failed => break,
                otlp::Response::Retry => {}
            }
        }
        0
    }
}

impl Service {
    pub(crate) fn set_screen(&self, name: String) {
        if let Some(export) = &self.export {
            *export.manual.lock().unwrap() = name;
        }
    }
}

impl Analytics {
    /// Request log delivery and wait up to `timeout` for the records already
    /// admitted. Returns false on timeout. Check [`Self::log_stats`] for failures.
    pub fn flush_logs_blocking(&self, timeout: Duration) -> bool {
        self.logs
            .as_ref()
            .and_then(|s| s.export.as_ref())
            .is_none_or(|export| export.flush(Some(timeout)).wait())
    }

    /// OTLP counters for this app. Returns zeroes if export is disabled.
    pub fn log_stats(&self) -> LogStats {
        self.logs
            .as_ref()
            .and_then(|s| s.export.as_ref())
            .map(|export| export.shared.state.lock().unwrap().stats)
            .unwrap_or_default()
    }
}

impl Service {
    pub(crate) fn begin_flush(&self) -> Option<Drain> {
        self.export.as_ref().map(|export| export.flush(None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_windows_reset_at_the_boundary_without_carrying_unused_capacity() {
        let start = Instant::now();
        let window = Duration::from_millis(25);
        let mut state = State {
            rate_limit: RateLimit::new(2, window),
            ..State::default()
        };
        let mut admit = |now| state.admit(Some(vec![]), 10, now);
        assert!(admit(start));
        let last = start + window - Duration::from_nanos(1);
        assert!(admit(last));
        assert!(!admit(last));
        assert!(admit(start + window));
        let after_idle = start + window * 100;
        assert!(admit(after_idle));
        assert!(admit(after_idle));
        assert!(!admit(after_idle));
        assert_eq!(state.stats.rate_limited, 2);
    }

    #[test]
    fn a_zero_count_or_duration_disables_the_cap() {
        let now = Instant::now();
        for rate_limit in [
            RateLimit::new(0, Duration::from_secs(10)),
            RateLimit::new(1, Duration::ZERO),
        ] {
            let mut state = State {
                rate_limit,
                ..State::default()
            };
            assert!((0..3).all(|_| state.admit(Some(vec![]), 3, now)));
        }
    }
}
