//! One passive observer per window, optionally filtered by Rune key.
use crate::{Analytics, PostHogState, stateful::Capture};
use rune::{AppHandle, ElementInfo, Pick, Picked, PointerButton, PointerEvent, Tx};
use serde_json::json;
use std::cell::Cell;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;
use unicode_segmentation::UnicodeSegmentation;

// Distinct marker types compose with one another and with application El::data.
pub(crate) struct IgnorePresses;
pub(crate) struct IgnoreDead;
pub(crate) struct IgnoreRage;
pub(crate) struct IgnoreHeatmaps;
pub(crate) struct PostHogLabel(pub String);

#[derive(Clone, Copy)]
pub(crate) struct PressOptions {
    pub autocapture: bool,
    pub capture_text: bool,
    pub rage: bool,
    pub dead: bool,
    pub heatmaps: bool,
    pub timeout: Duration,
}

impl Default for PressOptions {
    fn default() -> Self {
        Self {
            autocapture: false,
            capture_text: true,
            rage: false,
            dead: false,
            heatmaps: false,
            timeout: Duration::from_secs(3),
        }
    }
}

pub(crate) struct Observer {
    options: PressOptions,
    history: Mutex<History>,
    schedule: OnceLock<Box<dyn Fn(DeadClick) + Send + Sync>>,
}

#[derive(Default)]
struct History {
    burst: Option<Burst>,
    // Replacing this token cancels outstanding timers and queued UI reads.
    pending: Option<Arc<()>>,
}

#[derive(Clone)]
struct Target {
    id: Option<String>,
    developer_label: bool,
    role: &'static str,
    text: Option<String>,
}

impl Target {
    fn event(&self, name: &str) -> Capture {
        let mut event = Capture::new(name);
        event
            .properties
            .insert("$event_type".into(), "pointerdown".into());
        let mut element = json!({ "tag_name": self.role, "attr__role": self.role });
        if let Some(id) = &self.id {
            // PostHog builds attr_id from attr__id on structured elements.
            // Keep the original field available to existing before_send hooks.
            element["attr__id"] = json!(id);
            element["attr_id"] = json!(id);
            // As in SwiftUI, use the developer identifier for the event
            // title. A structural key or accessibility description isn't one.
            if self.developer_label {
                element["attr__aria-label"] = json!(id);
            }
        }
        if let Some(text) = &self.text {
            element["$el_text"] = json!(text);
        }
        event
            .properties
            .insert("$elements".into(), vec![element].into());
        event
    }
}

struct Burst {
    // Never send the internal path. It distinguishes unkeyed siblings even
    // when their captions match or change between presses.
    path: String,
    window: Option<String>,
    at: f64,
    x: f32,
    y: f32,
    count: u8,
}

impl Observer {
    pub(crate) fn new(options: PressOptions) -> Option<Arc<Self>> {
        (options.autocapture || options.rage || options.dead || options.heatmaps).then(|| {
            Arc::new(Self {
                options,
                history: Mutex::default(),
                schedule: OnceLock::new(),
            })
        })
    }

    pub(crate) fn clear(&self) {
        *self.history.lock().unwrap() = History::default();
    }

    pub(crate) fn clear_window(&self, key: &str) {
        let mut history = self.history.lock().unwrap();
        if history
            .burst
            .as_ref()
            .is_some_and(|burst| burst.window.as_deref().unwrap_or(crate::screens::MAIN) == key)
        {
            history.burst = None;
        }
        // Dead click checks use the main app handle exclusively.
        if key == crate::screens::MAIN {
            history.pending = None;
        }
    }

    pub(crate) fn acknowledge(&self) {
        self.history.lock().unwrap().pending = None;
    }

    fn is_pending(&self, token: &Weak<()>) -> bool {
        self.history
            .lock()
            .unwrap()
            .pending
            .as_ref()
            .is_some_and(|current| token.as_ptr() == Arc::as_ptr(current))
    }

    // Trigger once on the third press, even if the burst continues.
    fn rage(&self, path: &str, point: PointerEvent, window: &Option<String>, at: f64) -> bool {
        let (x, y) = (point.window_x, point.window_y);
        let mut history = self.history.lock().unwrap();
        let count = history
            .burst
            .as_ref()
            .filter(|b| {
                b.path == path
                    && &b.window == window
                    && (0.0..=1.0).contains(&(at - b.at))
                    && (x - b.x).abs() + (y - b.y).abs() <= 30.
            })
            .map_or(1, |b| b.count.saturating_add(1));
        history.burst = Some(Burst {
            path: path.into(),
            window: window.clone(),
            at,
            x,
            y,
            count,
        });
        count == 3
    }
}

impl Analytics {
    /// Connect dead click timers to the app's UI thread. Called automatically
    /// on first ready. Call once yourself when providing a custom ready hook.
    pub fn watch_dead_clicks<S: PostHogState>(&self, handle: AppHandle<S>) {
        if let Some(observer) = &self.observer
            && observer.options.dead
        {
            observer.schedule.get_or_init(|| {
                Box::new(move |candidate| {
                    candidate.schedule(handle.clone());
                })
            });
        }
    }

    pub(crate) fn observe_press(
        &self,
        keys: Option<&'static [&'static str]>,
        button: PointerButton,
        point: PointerEvent,
        tx: &mut Tx,
    ) {
        let Some(observer) = &self.observer else {
            return;
        };
        if button != PointerButton::Primary || self.is_opt_out() || !tx.window_visible() {
            observer.clear();
            return;
        }
        // Deferred picks on this Rune revision receive a fresh transaction.
        // Preserve the input metadata from the observer before deferring.
        let window = tx.window_key().map(str::to_owned);
        let at = tx.clock();
        let scale = tx.scale();
        let options = observer.options;
        // Install the token before Rune calls the control's action. Even a
        // synchronous acknowledgement can then cancel a deferred read.
        let check_dead =
            options.dead && tx.mods() == rune::Mods::default() && observer.schedule.get().is_some();
        let token = check_dead.then(|| Arc::new(()));
        let pending = token.as_ref().map(Arc::downgrade);
        observer.history.lock().unwrap().pending = token;

        // All three queries share the same presented frame. The topmost
        // visual hit may be a passive child or an excluded overlay.
        let visual = Rc::new(Cell::new(None));
        let picked = visual.clone();
        tx.element_at_erased(point.window_x, point.window_y, move |_, hit, _| {
            picked.set(hit)
        });
        let interactive = Rc::new(Cell::new(None));
        let picked = interactive.clone();
        tx.element_at_with_erased(
            point.window_x,
            point.window_y,
            Pick::new().interactive(true),
            move |_, hit, _| picked.set(hit),
        );
        let analytics = self.clone();
        let observer = observer.clone();
        tx.read_elements_erased(move |_, elements, _| {
            let visual = visual.take();
            let interactive = interactive.take();
            let Some((target, hit, el)) = press_target(
                keys,
                interactive.as_ref(),
                visual.as_ref(),
                elements,
                options.capture_text,
            ) else {
                observer.clear();
                return;
            };
            if analytics.is_opt_out() {
                observer.clear();
                return;
            }
            let ignored =
                |test: fn(&Picked) -> bool| test(hit) || visual.as_ref().is_some_and(test);
            if options.rage && !ignored(|p| p.data::<IgnoreRage>().is_some()) {
                if observer.rage(hit.path(), point, &window, at) {
                    analytics.capture(target.event("$rageclick"));
                }
            } else {
                observer.history.lock().unwrap().burst = None;
            }
            if options.autocapture && interactive.is_some() {
                analytics.capture(target.event("$autocapture"));
            }
            if options.heatmaps
                && !ignored(|p| p.data::<IgnoreHeatmaps>().is_some())
                && let Some(event) = heatmap(&target, point, hit, el, scale)
            {
                analytics.capture(event);
            }
            if let (Some(token), Some(schedule)) = (pending, observer.schedule.get())
                && token.strong_count() != 0
                && !ignored(|p| p.data::<IgnoreDead>().is_some())
            {
                schedule(DeadClick {
                    token,
                    target,
                    window,
                    before: response_signature(elements),
                    timeout: options.timeout,
                });
            }
        });
    }
}

fn press_target<'a>(
    keys: Option<&[&str]>,
    interactive: Option<&'a Picked>,
    visual: Option<&'a Picked>,
    elements: &'a [ElementInfo],
    capture_text: bool,
) -> Option<(Target, &'a Picked, &'a ElementInfo)> {
    let hit = interactive.or(visual)?;
    if hit.data::<IgnorePresses>().is_some()
        || visual.is_some_and(|p| p.data::<IgnorePresses>().is_some())
    {
        return None;
    }
    let key = hit.key().filter(|k| !k.trim().is_empty());
    if keys.is_some_and(|keys| !key.is_some_and(|key| keys.contains(&key))) {
        return None;
    }
    let index = elements.iter().position(|e| e.path == hit.path())?;
    let el = &elements[index];
    let label = hit
        .data::<PostHogLabel>()
        .map(|v| v.0.as_str())
        .filter(|v| !v.is_empty())
        .or(el.test_id.as_deref());
    let id = label.or(key);
    // A passive surface must still be identifiable. Avoid treating every
    // unhandled press on the window background as a failed interaction.
    if interactive.is_none() && (id.is_none() || !matches!(el.role, "group" | "img" | "image")) {
        return None;
    }
    if excluded(elements, index)
        || visual.is_some_and(|v| {
            v.path() != hit.path()
                && elements
                    .iter()
                    .position(|e| e.path == v.path())
                    .is_some_and(|i| excluded(elements, i))
        })
    {
        return None;
    }
    let target = Target {
        id: id.map(str::to_owned),
        developer_label: label.is_some(),
        role: el.role,
        text: capture_text
            .then(|| control_text(elements, index))
            .flatten(),
    };
    Some((target, hit, el))
}

fn excluded(elements: &[ElementInfo], index: usize) -> bool {
    std::iter::successors(Some(index), |&i| elements[i].parent.filter(|&p| p < i)).any(|i| {
        let e = &elements[i];
        // Rune redacts secure input contents in the presented tree.
        let redacted = matches!(e.role, "textbox" | "searchbox") && e.text.is_none();
        e.inert
            || e.exiting
            || redacted
            || matches!(e.role, "password" | "passwordbox")
            || [e.label.as_deref(), e.test_id.as_deref()]
                .into_iter()
                .flatten()
                .any(|s| s.to_ascii_lowercase().contains("ph-no-capture"))
    })
}

fn control_text(elements: &[ElementInfo], index: usize) -> Option<String> {
    let el = &elements[index];
    if let Some(text) = &el.text {
        return sanitize_text(text);
    }
    // Rune controls commonly render their title as a child text element.
    // Do not concatenate arbitrary text from a container or nested controls.
    elements
        .iter()
        .enumerate()
        .skip(index + 1)
        .find_map(|(i, child)| {
            if child.parent != Some(index)
                || child.role != "text"
                || child.opacity <= 0.
                || child.layer_opacity <= 0.
                || child.visible[2] <= 0.
                || child.visible[3] <= 0.
                || excluded(elements, i)
            {
                return None;
            }
            sanitize_text(child.text.as_deref()?)
        })
}

// Match the iOS tracker, including Swift's character (grapheme) limit.
fn sanitize_text(raw: &str) -> Option<String> {
    let mut clean = String::new();
    let mut space = false;
    for c in raw.trim().chars() {
        match c {
            '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{feff}' => continue,
            ' ' | '\r' | '\n' => space = !clean.is_empty(),
            _ => {
                if space {
                    clean.push(' ');
                    space = false;
                }
                clean.push(c);
            }
        }
    }
    if let Some((end, _)) = clean.grapheme_indices(true).nth(255) {
        clean.truncate(end);
        clean.push_str("...");
    }
    (!clean.is_empty()).then_some(clean)
}

#[cfg(test)]
#[test]
fn text_uses_the_ios_character_limit_and_whitespace_rules() {
    let title = "a\u{301}".repeat(255);
    assert_eq!(sanitize_text(&title).as_deref(), Some(title.as_str()));
    assert_eq!(
        sanitize_text(&format!("{title}!")),
        Some(format!("{title}..."))
    );
    assert_eq!(sanitize_text(" \n \u{200b} \r\n "), None);
    assert_eq!(
        sanitize_text("  Send \r\n  e\u{feff}mail ").as_deref(),
        Some("Send email")
    );
}

// Whole logical dimensions and normalized positions rounded to 1/1000.
// Target-local coordinates follow scrolling and the element's own scale.
fn heatmap(
    target: &Target,
    point: PointerEvent,
    hit: &Picked,
    el: &ElementInfo,
    scale: f32,
) -> Option<Capture> {
    fn fraction(n: f32, size: f32) -> Option<f64> {
        if !n.is_finite() || !size.is_finite() || size <= 0. || !(0.0..=size).contains(&n) {
            return None;
        }
        Some((f64::from(n / size) * 1000.).round() / 1000.)
    }
    let [x, y] = hit.local();
    let [_, _, w, h] = hit.rect();
    let mut event = target.event("rune_heatmap");
    if let Some(id) = &target.id {
        event.properties.insert("rune_key".into(), json!(id));
    }
    for (key, value) in [
        ("rune_role", json!(target.role)),
        ("rune_x", json!(fraction(point.x, point.w)?)),
        ("rune_y", json!(fraction(point.y, point.h)?)),
        ("rune_target_x", json!(fraction(x * el.scale, w)?)),
        ("rune_target_y", json!(fraction(y * el.scale, h)?)),
        ("rune_width", json!(point.w.round())),
        ("rune_height", json!(point.h.round())),
        ("rune_target_width", json!(w.round())),
        ("rune_target_height", json!(h.round())),
        ("rune_scroll_x", json!(el.scrolled[0].round())),
        ("rune_scroll_y", json!(el.scrolled[1].round())),
        ("rune_scale", json!(scale)),
    ] {
        event.properties.insert(key.into(), value);
    }
    Some(event)
}

// Compare structure, semantic state, text changes and layout locally. Never
// store the tree or send the hash. Ignore hover, pressed styles and animation.
fn response_signature(elements: &[ElementInfo]) -> u64 {
    let mut h = DefaultHasher::new();
    for e in elements.iter().filter(|e| !e.exiting) {
        e.path.hash(&mut h);
        e.role.hash(&mut h);
        (e.focused, e.item_selected, e.busy, e.expanded, e.inert).hash(&mut h);
        for v in e.target.into_iter().chain(e.scrolled) {
            (v.round() as i32).hash(&mut h);
        }
        if e.role == "text" {
            e.text.hash(&mut h);
        }
    }
    h.finish()
}

#[derive(Clone)]
struct DeadClick {
    token: Weak<()>,
    target: Target,
    window: Option<String>,
    before: u64,
    timeout: Duration,
}

impl DeadClick {
    fn schedule<S: PostHogState>(self, handle: AppHandle<S>) {
        // A short-lived response (e.g. a progress indicator) may already
        // have disappeared by the deadline. Check once early as well.
        if self.timeout >= Duration::from_millis(500) {
            self.clone()
                .inspect_after(handle.clone(), Duration::from_millis(250), false);
        }
        let timeout = self.timeout;
        self.inspect_after(handle, timeout, true);
    }

    fn inspect_after<S: PostHogState>(
        self,
        handle: AppHandle<S>,
        delay: Duration,
        final_check: bool,
    ) {
        // Rune uses a shared timer. Only the latest unacknowledged press can
        // wake the app. A pending timer retains neither client nor app state.
        let _ = rune::task::spawn_after("posthog-dead-click", delay, move || {
            if self.token.strong_count() == 0 {
                return;
            }
            handle.update_if(move |_, tx| {
                if self.token.strong_count() != 0
                    && tx.window_visible()
                    && tx.window_key() == self.window.as_deref()
                {
                    tx.read_elements(move |s: &mut S, elements, _| {
                        let analytics = s.analytics();
                        if !analytics
                            .observer
                            .as_ref()
                            .is_some_and(|o| o.is_pending(&self.token))
                        {
                            return;
                        }
                        let unchanged = response_signature(elements) == self.before;
                        if !unchanged || final_check {
                            analytics.acknowledge_click();
                        }
                        if final_check && unchanged && !analytics.is_opt_out() {
                            let mut event = self.target.event("$dead_click");
                            event
                                .properties
                                .insert("rune_timeout_ms".into(), json!(self.timeout.as_millis()));
                            analytics.capture(event);
                        }
                    });
                }
                false
            });
        });
    }
}
