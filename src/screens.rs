//! Per-app navigation. Rune calls the keyed hooks even when an app never
//! presents a native frame. The SDK's single last-screen slot cannot describe
//! two windows, so in this mode we emit ordinary $screen captures and supply
//! the matching context before application filters.
#[cfg(feature = "session-replay")]
mod replay;
use crate::stateful::{Capture, CaptureOutcome, Config, Screen};
use crate::{Analytics, PostHog, PostHogState};
use posthog::Event;
#[cfg(feature = "session-replay")]
pub(crate) use replay::FrameLabel;
use rune::SharedWindowSpec;
use std::any::Any;
use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

pub(crate) const MAIN: &str = "main";

pub(crate) type Resolver<S> = Box<dyn for<'a> Fn(&'a S, &'a str) -> &'a str + Send + Sync>;

impl<S: PostHogState> From<PostHog> for PostHog<S> {
    fn from(options: PostHog) -> Self {
        Self {
            resolver: None,
            options: options.options,
        }
    }
}

impl<S> PostHog<S> {
    /// Observe the main window and every shared-state Rune window. Without
    /// a resolver the first screen uses the window key (or the primary
    /// [`Self::initial_screen`]). Manual screens and keyed mounts then drive
    /// navigation. Occupies Rune's keyed turn scope, visibility, close and quit hooks.
    pub fn track_screens(mut self, enabled: bool) -> Self {
        self.options.screens.enabled = enabled;
        self
    }

    /// Resolve a borrowed screen name from state at Rune turn boundaries.
    /// Enables [`Self::track_screens`]. Use a fast, side-effect-free function.
    /// A blank result leaves the last screen alone. For different routes in
    /// shared windows use [`Self::window_screen_resolver`].
    ///
    /// ```
    /// use posthog_rune::{Analytics, PostHog, PostHogAppExt, PostHogState};
    /// use rune::{App, AppSpec, el};
    /// #[derive(Default)]
    /// struct State { analytics: Analytics, settings: bool }
    /// impl PostHogState for State {
    ///     fn analytics(&mut self) -> &mut Analytics { &mut self.analytics }
    /// }
    /// let spec = AppSpec::new("Notes", (480., 360.), State::default, |_, _| el());
    /// let options = PostHog::new("phc_...").track_screens(true)
    ///     .screen_resolver(|s: &State| if s.settings { "Settings" } else { "Editor" });
    /// # if false {
    /// App::new(spec).posthog(options).run();
    /// # }
    /// ```
    pub fn screen_resolver<T: PostHogState>(
        self,
        resolve: impl Fn(&T) -> &str + Send + Sync + 'static,
    ) -> PostHog<T> {
        self.window_screen_resolver(move |s: &T, _| resolve(s))
    }

    /// Like [`Self::screen_resolver`], with the Rune window key as the second
    /// argument. The primary key defaults to `"main"`. Return a name borrowed
    /// from the state, the key, or a string literal.
    pub fn window_screen_resolver<T: PostHogState>(
        self,
        resolve: impl for<'a> Fn(&'a T, &'a str) -> &'a str + Send + Sync + 'static,
    ) -> PostHog<T> {
        PostHog {
            resolver: Some(Box::new(resolve)),
            options: self.track_screens(true).options,
        }
    }
}

/// Connect a shared window's own lifecycle to automatic screen tracking.
/// Its routes are observed through the app's turn scope even without this.
pub trait PostHogSharedWindowExt {
    /// Pause elapsed time while hidden and finish the visit on close so a
    /// reopened key starts fresh. Replaces this spec's `on_visibility` and
    /// `on_close`. For combined hooks call [`Analytics::screen_visibility_changed`]
    /// and [`Analytics::screen_window_closed`] with `tx.window_key()`.
    fn track_screens(self) -> Self;
}

impl<S: PostHogState> PostHogSharedWindowExt for SharedWindowSpec<S> {
    fn track_screens(self) -> Self {
        self.on_visibility(|s, visible, tx| {
            s.analytics()
                .screen_visibility_changed(tx.window_key(), visible);
        })
        .on_close(|s, tx| s.analytics().screen_window_closed(tx.window_key()))
    }
}

pub(crate) struct Registration {
    enabled: bool,
    slot: Arc<OnceLock<Weak<Tracker>>>,
}

impl Registration {
    pub(crate) fn prepare(config: &mut Config) -> Self {
        let slot = Arc::new(OnceLock::<Weak<Tracker>>::new());
        let hook = slot.clone();
        config.before_send(move |mut event| {
            if let Some(tracker) = hook.get().and_then(Weak::upgrade) {
                tracker.attach(&mut event);
            }
            Some(event)
        });
        Self {
            enabled: false,
            slot,
        }
    }

    pub(crate) fn install<S: PostHogState>(
        self,
        resolver: Option<Resolver<S>>,
        initial: Option<&'static str>,
    ) -> Option<Arc<Tracker>> {
        if !self.enabled {
            return None;
        }
        let tracker = Arc::new(Tracker {
            resolver: resolver.map(|f| Box::new(f) as Box<dyn Any + Send + Sync>),
            initial,
            state: Mutex::default(),
        });
        let _ = self.slot.set(Arc::downgrade(&tracker));
        Some(tracker)
    }
}

pub(crate) struct Tracker {
    // Analytics is clonable across threads and intentionally not generic.
    // PostHogAppExt enforces the state type at compile time.
    resolver: Option<Box<dyn Any + Send + Sync>>,
    initial: Option<&'static str>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    visits: BTreeMap<String, Visit>,
    hidden: BTreeSet<String>,
    // One event loop has at most one open turn. Keep background captures
    // on the primary window even while a secondary handler is running.
    thread: Option<ThreadId>,
    window: String,
    closing: bool,
    finished: bool,
    #[cfg(feature = "session-replay")]
    frames: std::collections::VecDeque<Arc<replay::Frame>>,
}

struct Visit {
    name: Arc<str>,
    elapsed: Duration,
    since: Option<Instant>,
}

impl Visit {
    fn duration(&self, now: Instant) -> Duration {
        self.elapsed
            + self
                .since
                .map_or(Duration::ZERO, |start| now.saturating_duration_since(start))
    }
}

impl State {
    fn current(&self) -> &str {
        if self.thread == Some(thread::current().id()) {
            &self.window
        } else {
            MAIN
        }
    }

    fn visibility(&mut self, key: &str, visible: bool, now: Instant) {
        if visible {
            if self.window == key {
                self.closing = false;
            }
            if self.hidden.remove(key)
                && let Some(visit) = self.visits.get_mut(key)
            {
                visit.since = Some(now);
            }
        } else if self.hidden.insert(key.to_owned())
            && let Some(visit) = self.visits.get_mut(key)
        {
            visit.elapsed = visit.duration(now);
            visit.since = None;
        }
    }

    fn transition(
        &mut self,
        key: &str,
        name: &str,
        now: Instant,
    ) -> Result<Option<Visit>, CaptureOutcome> {
        if self.finished {
            return Err(CaptureOutcome::Closed);
        }
        if self
            .visits
            .get(key)
            .is_some_and(|visit| visit.name.as_ref() == name)
        {
            return Err(CaptureOutcome::Dropped);
        }
        let visit = Visit {
            name: name.into(),
            elapsed: Duration::ZERO,
            since: (!self.hidden.contains(key)).then_some(now),
        };
        Ok(self.visits.insert(key.to_owned(), visit))
    }
}

impl Tracker {
    #[cfg(feature = "logs")]
    pub(crate) fn log_context(&self) -> Option<(String, String)> {
        let state = self.state.lock().unwrap();
        let key = state.current();
        let visit = state.visits.get(key)?;
        Some((key.to_owned(), visit.name.to_string()))
    }

    fn attach(&self, event: &mut Event) {
        // Recovered crashes carry historical context. Replay is encoded
        // asynchronously and needs the screen at frame acquisition.
        if event.properties().contains_key("rune_native_crash") {
            return;
        }
        if event.event_name() == "$snapshot" {
            #[cfg(feature = "session-replay")]
            self.attach_snapshot(event);
            return;
        }
        let state = self.state.lock().unwrap();
        let window = event.properties().get("rune_window");
        let key = window
            .and_then(|v| v.as_str())
            .unwrap_or_else(|| state.current());
        if let Some(visit) = state.visits.get(key) {
            if window.is_none() {
                let _ = event.insert_prop("rune_window", state.current());
            }
            if !event.properties().contains_key("$screen_name") {
                let _ = event.insert_prop("$screen_name", &*visit.name);
            }
        }
    }

    fn sync<S: PostHogState>(&self, s: &mut S, key: &str) {
        if thread::panicking() || s.analytics().is_opt_out() {
            return;
        }
        let current = {
            let state = self.state.lock().unwrap();
            if state.finished || state.closing || state.hidden.contains(key) {
                return;
            }
            state.visits.get(key).map(|v| v.name.clone())
        };
        let fallback = if key == MAIN && current.is_none() {
            self.initial
        } else {
            None
        };
        // Keep ordinary frames allocation-free. No lock is held while
        // resolving application state or while running SDK hooks.
        let next = match &self.resolver {
            Some(f) => f
                .downcast_ref::<Resolver<S>>()
                .and_then(|resolve| catch_unwind(AssertUnwindSafe(|| resolve(s, key))).ok())
                .filter(|name| !name.trim().is_empty())
                .or(fallback),
            None if current.is_none() => Some(fallback.unwrap_or(key)),
            None => None,
        };
        if let Some(name) = next
            && current.as_deref() != Some(name)
        {
            let screen = Screen::new(name);
            self.change(s.analytics(), key, screen);
        }
    }

    pub(crate) fn manual(&self, client: &Analytics, screen: Screen) -> CaptureOutcome {
        let key = self.state.lock().unwrap().current().to_owned();
        self.change(client, &key, screen)
    }

    fn change(&self, client: &Analytics, key: &str, screen: Screen) -> CaptureOutcome {
        if screen.name.trim().is_empty() {
            return CaptureOutcome::Invalid;
        }
        if client.is_opt_out() {
            return CaptureOutcome::OptedOut;
        }
        let now = Instant::now();
        let previous = match self
            .state
            .lock()
            .unwrap()
            .transition(key, &screen.name, now)
        {
            Ok(previous) => previous,
            Err(outcome) => return outcome,
        };
        client.clear_window_presses(key);
        let mut event = Capture::new("$screen");
        event.properties = screen.properties;
        event.options = screen.options;
        event
            .properties
            .insert("$screen_name".into(), screen.name.into());
        event.properties.insert("rune_window".into(), key.into());
        if let Some(visit) = previous {
            event.properties.insert(
                "rune_previous_screen_duration_ms".into(),
                (visit.duration(now).as_millis() as u64).into(),
            );
            event
                .properties
                .insert("rune_previous_screen".into(), visit.name.as_ref().into());
        }
        client.capture(event)
    }
}

impl Analytics {
    /// Enter a Rune turn. When composing `turn_scope_with_key`, call this
    /// after swapping the active window's state in.
    pub fn begin_screen_turn<S: PostHogState>(s: &mut S, key: Option<&str>) {
        if let Some(tracker) = s.analytics().screens.clone() {
            let key = key.unwrap_or(MAIN);
            {
                let mut state = tracker.state.lock().unwrap();
                state.thread = Some(thread::current().id());
                if state.window != key {
                    state.window.clear();
                    state.window.push_str(key);
                    state.closing = false;
                }
            }
            tracker.sync(s, key);
        }
    }

    /// Finish the turn and resolve any new route. Call before swapping a
    /// window's state out in a combined `turn_scope_with_key` handler.
    pub fn end_screen_turn<S: PostHogState>(s: &mut S, key: Option<&str>) {
        if let Some(tracker) = s.analytics().screens.clone() {
            let key = key.unwrap_or(MAIN);
            tracker.sync(s, key);
            let mut state = tracker.state.lock().unwrap();
            state.thread = None;
            // Rune can deliver several cancellation turns between on_close
            // and the final hide. Suppress them all, then release the key.
            if state.closing && state.hidden.remove(key) {
                state.closing = false;
            }
        }
    }

    /// Pause or resume this window's screen timer. Use `None` for the primary
    /// window. [`Self::visibility_changed`] already calls this for the primary.
    pub fn screen_visibility_changed(&self, key: Option<&str>, visible: bool) {
        if let Some(tracker) = &self.screens {
            tracker
                .state
                .lock()
                .unwrap()
                .visibility(key.unwrap_or(MAIN), visible, Instant::now());
        }
    }

    /// End a window's last visit on close. Reopening the key starts a new
    /// history. Takes the key provided by `Tx::window_key`.
    pub fn screen_window_closed(&self, key: Option<&str>) {
        let Some(tracker) = &self.screens else { return };
        let key = key.unwrap_or(MAIN);
        let visit = {
            let mut state = tracker.state.lock().unwrap();
            if state.thread == Some(thread::current().id()) && state.window == key {
                state.closing = true;
            } else {
                state.hidden.remove(key);
            }
            state.visits.remove(key)
        };
        if let Some(visit) = visit {
            self.clear_window_presses(key);
            self.screen_leave(key, visit, "close", Instant::now());
        }
    }

    /// Finish all remaining visits on accepted quit. Called by [`Self::quitting`]
    /// and automatically when screen tracking owns the app's quit hook.
    pub fn finish_screens(&self) {
        let Some(tracker) = &self.screens else { return };
        let visits = {
            let mut state = tracker.state.lock().unwrap();
            state.finished = true;
            std::mem::take(&mut state.visits)
        };
        let now = Instant::now();
        for (key, visit) in visits {
            self.screen_leave(&key, visit, "quit", now);
        }
    }

    fn screen_leave(&self, key: &str, visit: Visit, reason: &str, now: Instant) {
        let mut event = Capture::new("rune_screen_leave");
        event.properties.insert(
            "rune_screen_duration_ms".into(),
            (visit.duration(now).as_millis() as u64).into(),
        );
        event
            .properties
            .insert("$screen_name".into(), visit.name.as_ref().into());
        event.properties.insert("rune_window".into(), key.into());
        event.properties.insert("rune_reason".into(), reason.into());
        self.capture(event);
    }

    pub(crate) fn reset_screens(&self) {
        if let Some(tracker) = &self.screens {
            let mut state = tracker.state.lock().unwrap();
            state.visits.clear();
            #[cfg(feature = "session-replay")]
            state.frames.clear();
        }
    }

    fn clear_window_presses(&self, key: &str) {
        #[cfg(feature = "session-replay")]
        if key == MAIN
            && let Some(inputs) = &self.replay_state
        {
            inputs.clear();
        }
        if let Some(observer) = &self.observer {
            observer.clear_window(key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_time_does_not_restart_on_rerender_or_count_time_hidden() {
        let mut state = State::default();
        let start = Instant::now();
        let at = |t| start + Duration::from_millis(t);
        state.transition(MAIN, "Editor", start).unwrap();
        state.transition("inspector", "Inspector", start).unwrap();
        assert!(matches!(
            state.transition(MAIN, "Editor", at(5)),
            Err(CaptureOutcome::Dropped)
        ));
        state.visibility(MAIN, false, at(20));
        state.visibility(MAIN, false, at(200));
        assert_eq!(
            state.visits[MAIN].duration(at(320)),
            Duration::from_millis(20)
        );
        state.visibility(MAIN, true, at(330));
        state.visibility(MAIN, true, at(350));
        let previous = state.transition(MAIN, "Library", at(370)).unwrap().unwrap();
        assert_eq!(previous.duration(at(370)), Duration::from_millis(60));
        assert_eq!(
            state.visits["inspector"].duration(at(370)),
            Duration::from_millis(370)
        );
    }
}
