use crate::interactions::{IgnoreDead, IgnoreHeatmaps, IgnorePresses, IgnoreRage, PostHogLabel};
use crate::{Analytics, PostHogState};
use rune::{AnyPressHandler, El, Tx};

/// Analytics helpers for [`El`].
pub trait PostHogElExt {
    /// Capture a named event after a successful press handler. Finish with
    /// [`Tracked::on_press`] or [`Tracked::on_press_tx`] to get the element back.
    fn track(self, event: &'static str) -> Tracked;

    /// Emit a screen event when this element mounts. Give each route a
    /// distinct Rune key. This occupies the element's `on_mount` hook.
    fn track_screen<S: PostHogState>(self, name: &'static str) -> Self;

    /// Attach one passive observer to the root, without requiring keys.
    /// Shared by autocapture, rage clicks, dead clicks and heatmap points.
    /// Each is opt-in. Uses the root's `on_any_press` slot.
    fn observe_all_presses(self, analytics: &Analytics) -> Self;

    /// Like [`Self::observe_all_presses`], restricted to the listed Rune keys.
    /// An empty list observes nothing.
    fn observe_presses(self, analytics: &Analytics, keys: &'static [&'static str]) -> Self;

    /// Assign a stable analytics identifier to this control or subtree.
    /// Kept even when automatic text capture is off. The closest label wins.
    fn posthog_label(self, label: impl Into<String>) -> Self;

    /// Exclude this subtree from passive press collection. Explicit events
    /// and replay have their own separate instrumentation and privacy controls.
    fn ignore_presses(self) -> Self;

    /// Ignore repeated presses in this subtree, e.g. on a quantity stepper.
    fn ignore_rage_clicks(self) -> Self;

    /// Exclude this subtree from dead click detection.
    fn ignore_dead_clicks(self) -> Self;

    /// Exclude this subtree from heatmap point collection.
    fn ignore_heatmaps(self) -> Self;
}

/// A press handler waiting to be paired with an event name.
#[must_use = "finish with .on_press(...) or .on_press_tx(...)"]
pub struct Tracked {
    element: El,
    event: &'static str,
}

impl Tracked {
    /// Run the app handler, then report the event using the resulting state.
    pub fn on_press<S: PostHogState>(self, action: impl Fn(&mut S) + 'static) -> El {
        self.on_press_tx(move |s: &mut S, _| action(s))
    }

    /// As [`Self::on_press`], with access to the original Rune transaction.
    pub fn on_press_tx<S: PostHogState>(self, action: impl Fn(&mut S, &mut Tx) + 'static) -> El {
        self.element.chain_on_press_tx(move |s: &mut S, tx| {
            action(s, tx);
            s.analytics().capture(self.event);
        })
    }
}

impl PostHogElExt for El {
    fn track(self, event: &'static str) -> Tracked {
        Tracked {
            element: self,
            event,
        }
    }

    fn track_screen<S: PostHogState>(self, name: &'static str) -> Self {
        self.on_mount(move |s: &mut S, _| {
            s.analytics().screen(name);
        })
    }

    fn observe_all_presses(self, analytics: &Analytics) -> Self {
        observe(self, analytics, None)
    }

    fn observe_presses(self, analytics: &Analytics, keys: &'static [&'static str]) -> Self {
        observe(self, analytics, Some(keys))
    }

    fn posthog_label(self, label: impl Into<String>) -> Self {
        self.data(PostHogLabel(label.into()))
    }

    fn ignore_presses(self) -> Self {
        self.data(IgnorePresses)
    }

    fn ignore_rage_clicks(self) -> Self {
        self.data(IgnoreRage)
    }

    fn ignore_dead_clicks(self) -> Self {
        self.data(IgnoreDead)
    }

    fn ignore_heatmaps(self) -> Self {
        self.data(IgnoreHeatmaps)
    }
}

fn observe(root: El, analytics: &Analytics, keys: Option<&'static [&'static str]>) -> El {
    if analytics.observer.is_none() || matches!(keys, Some([])) {
        return root;
    }
    let analytics = analytics.clone();
    root.on_any_press_handler(AnyPressHandler::any(move |button, point, tx| {
        analytics.observe_press(keys, button, point, tx);
    }))
}
