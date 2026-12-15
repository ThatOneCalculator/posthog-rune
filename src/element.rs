use crate::stateful::Capture;
use crate::{Analytics, PostHogState};
use rune::{AnyPressHandler, El, Pick, PointerButton, Tx};
use serde_json::json;
use std::{cell::Cell, rc::Rc};

/// Analytics helpers for [`El`].
pub trait PostHogElExt {
    /// Capture a named event after a successful press handler. Finish with
    /// [`Tracked::on_press`] or [`Tracked::on_press_tx`] to get the element back.
    fn track(self, event: &'static str) -> Tracked;

    /// Emit a screen event when this element mounts. Give each route a
    /// distinct Rune key. This occupies the element's `on_mount` hook.
    fn track_screen<S: PostHogState>(self, name: &'static str) -> Self;

    /// Attach one passive window-wide pointer observer to a root element.
    /// Requires [`PostHog::autocapture`](crate::PostHog::autocapture). Only
    /// primary pointer downs on allowlisted, keyed controls are reported.
    /// Uses the root's `on_any_press` slot. Keys must be public identifiers.
    fn observe_presses(self, analytics: &Analytics, keys: &'static [&'static str]) -> Self;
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

    fn observe_presses(self, analytics: &Analytics, keys: &'static [&'static str]) -> Self {
        if !analytics.autocapture || keys.is_empty() {
            return self;
        }
        let analytics = analytics.clone();
        self.on_any_press_handler(AnyPressHandler::any(move |button, point, tx| {
            if button != PointerButton::Primary || analytics.is_opt_out() {
                return;
            }
            // Queue both reads in one transaction, before any navigation commits.
            // Picked provides the interactive hit path, ElementInfo its actual role.
            let hit = Rc::new(Cell::new(None));
            let picked = hit.clone();
            tx.element_at_with_erased(
                point.window_x,
                point.window_y,
                Pick::new().interactive(true),
                move |_, target, _| picked.set(target),
            );
            let analytics = analytics.clone();
            tx.read_elements_erased(move |_, elements, _| {
                let Some(hit) = hit.take() else { return };
                let Some(key) = hit.key().filter(|key| keys.contains(key)) else {
                    return;
                };
                let Some(el) = elements.iter().find(|e| e.path == hit.path()) else {
                    return;
                };
                if !el.inert
                    && !el.exiting
                    && matches!(
                        el.role,
                        "button" | "checkbox" | "link" | "menuitem" | "radio" | "switch" | "tab"
                    )
                {
                    let mut event = Capture::new("$autocapture");
                    event
                        .properties
                        .insert("$event_type".into(), "pointerdown".into());
                    event.properties.insert(
                        "$elements".into(),
                        json!([{
                            "tag_name": el.role, "attr_id": key, "attr__role": el.role
                        }]),
                    );
                    analytics.capture(event);
                }
            });
        }))
    }
}
