//! Attach bounded interaction batches to SDK-owned mobile screenshots. The
//! SDK assigns attribution inside begin_frame and runs before_send later on
//! its encoder worker. A dropped frame must never donate its events to a
//! different session, identity, or differently sized frame.

use super::{ReplaySource, window::Options};
use crate::{Analytics, stateful::Config};
use posthog::Event;
use rune::{PointerButton, TextEdit, Tx, WindowEvent, WindowKeyEvent};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::hash::{BuildHasher, RandomState};
use std::ops::RangeInclusive;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::SystemTime;

const MAX_EVENTS: usize = 128;
const MAX_AGE_MS: u64 = 5_000;
const MAX_BATCHES: usize = 8;
pub(super) const MAX_TEXT_BYTES: usize = 1024;

pub(super) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

// Install ahead of application filters so they see (and can drop) the
// completed payload. The SDK hook never owns an app or client.
pub(crate) struct Registration(Arc<OnceLock<Weak<WindowState>>>);

impl Registration {
    pub(crate) fn prepare(config: &mut Config) -> Self {
        let slot = Arc::new(OnceLock::<Weak<WindowState>>::new());
        let hook = slot.clone();
        config.before_send(move |mut event| {
            if event.event_name() == "$snapshot"
                && let Some(inputs) = hook.get().and_then(Weak::upgrade)
            {
                inputs.attach(&mut event);
            }
            Some(event)
        });
        Self(slot)
    }

    pub(crate) fn install(self, replay: Option<&ReplaySource>) -> Option<Arc<WindowState>> {
        let ReplaySource::Window(window) = replay? else {
            return None;
        };
        let options = window.options;
        let inputs = Arc::new(WindowState {
            visible: AtomicBool::new(true),
            epoch: AtomicU64::new(0),
            pointer: options.pointer,
            keyboard: options.keyboard,
            edit_hash: RandomState::new(),
            queue: Mutex::default(),
        });
        if options.pointer || options.keyboard {
            let _ = self.0.set(Arc::downgrade(&inputs));
        }
        Some(inputs)
    }
}

pub(crate) struct WindowState {
    visible: AtomicBool,
    epoch: AtomicU64,
    pointer: bool,
    keyboard: bool,
    edit_hash: RandomState,
    queue: Mutex<Queue>,
}

#[derive(Default)]
struct Queue {
    owner: Option<Owner>,
    pending: VecDeque<(u64, Input)>,
    move_start: u64,
    batches: VecDeque<Batch>,
    previous: Option<Arc<InputMask>>,
    edit: Option<Edit>,
    press: Option<Press>,
}

struct Press {
    start: (f32, f32),
    at: u64,
}

#[derive(Clone, Copy)]
enum Mouse {
    Move,
    Down(PointerButton),
    Up(PointerButton),
    Click { start: (f32, f32) },
}

impl Queue {
    // The OS supplies edges. rrweb additionally has a distinct Click event.
    // Test every move before coalescing so dragging away and back cancels it.
    fn track_press(&mut self, x: f32, y: f32, action: Mouse, now: u64) -> Option<Input> {
        use rune::gesture_arena::DEFAULT_CLICK_SLOP;
        if self.press.as_ref().is_some_and(|p| {
            now.saturating_sub(p.at) > MAX_AGE_MS
                || (x - p.start.0).abs() > DEFAULT_CLICK_SLOP
                || (y - p.start.1).abs() > DEFAULT_CLICK_SLOP
        }) {
            self.press = None;
        }
        match action {
            Mouse::Down(PointerButton::Primary) => {
                self.press = Some(Press {
                    start: (x, y),
                    at: now,
                });
            }
            Mouse::Up(PointerButton::Primary) => {
                let start = self.press.take()?.start;
                return Some(Input::Pointer {
                    x,
                    y,
                    action: Mouse::Click { start },
                });
            }
            Mouse::Down(_) | Mouse::Up(_) => self.press = None,
            _ => {}
        }
        None
    }

    fn append(&mut self, time: u64, input: Input) {
        // Coalesce consecutive movements to about 30 Hz. Use the latest
        // position's timestamp so a newer move cannot enter an older frame.
        if input.is_move() {
            if time.saturating_sub(self.move_start) < 33
                && let Some((at, last)) = self.pending.back_mut()
                && last.is_move()
            {
                *at = time;
                *last = input;
                return;
            }
            self.move_start = time;
        }
        if self.pending.len() == MAX_EVENTS {
            self.pending.pop_front();
        }
        self.pending.push_back((time, input));
    }
}

// A change notification stores no typed content. Only the validated,
// visible field of the sampled frame can supply a value to the encoder.
struct Edit {
    owner: Owner,
    at: u64,
    path: String,
    fingerprint: u64,
}

pub(super) struct PublicField {
    pub(super) path: String,
    pub(super) text: String,
    pub(super) rect: [u32; 4],
}

pub(super) struct InputMask {
    pub(super) size: (u32, u32),
    pub(super) scale: f32,
    pub(super) suppress_pointer: Vec<[u32; 4]>,
    pub(super) suppress_keys: bool,
}

impl InputMask {
    fn allows(&self, input: &Input) -> bool {
        match *input {
            Input::Pointer { x, y, action } => {
                self.position(x, y).is_some()
                    && match action {
                        Mouse::Click { start } => self.position(start.0, start.1).is_some(),
                        _ => true,
                    }
            }
            Input::Key { .. } | Input::Text(_) => !self.suppress_keys,
        }
    }

    fn position(&self, x: f32, y: f32) -> Option<(u32, u32)> {
        let (x, y) = ((x * self.scale).floor(), (y * self.scale).floor());
        if !(0.0..self.size.0 as f32).contains(&x) || !(0.0..self.size.1 as f32).contains(&y) {
            return None;
        }
        let (x, y) = (x as u32, y as u32);
        let masked = self
            .suppress_pointer
            .iter()
            .any(|&[l, t, r, b]| (l..r).contains(&x) && (t..b).contains(&y));
        (!masked).then_some((x, y))
    }
}

#[derive(PartialEq)]
struct Owner {
    session: String,
    distinct: String,
}

impl Owner {
    fn current(client: &Analytics) -> Option<Self> {
        Some(Self {
            session: client.get_session_id()?.to_string(),
            distinct: client.get_distinct_id(),
        })
    }
}

pub(crate) struct FrameInfo {
    acquired: RangeInclusive<u64>,
    size: (u32, u32),
    owner: Owner,
}

impl FrameInfo {
    pub(crate) fn new(
        client: &Analytics,
        acquired: RangeInclusive<u64>,
        size: (u32, u32),
    ) -> Option<Self> {
        Some(Self {
            acquired,
            size,
            owner: Owner::current(client)?,
        })
    }

    pub(crate) fn matches(&self, event: &Event) -> bool {
        let props = event.properties();
        let Some(meta) = props.get("$snapshot_data").and_then(|v| v.get(0)) else {
            return false;
        };
        meta["timestamp"]
            .as_u64()
            .is_some_and(|at| self.acquired.contains(&at))
            && self.owner.distinct == event.distinct_id()
            && props.get("$session_id").and_then(Value::as_str) == Some(&self.owner.session)
            && meta["data"]["width"] == self.size.0
            && meta["data"]["height"] == self.size.1
    }
}

struct Batch {
    frame: FrameInfo,
    mask: Arc<InputMask>,
    options: Options,
    records: VecDeque<(u64, Input)>,
}

enum Input {
    Pointer {
        x: f32,
        y: f32,
        action: Mouse,
    },
    Key {
        pressed: bool,
        repeat: bool,
        focused: bool,
    },
    Text(String),
}

impl Analytics {
    /// Pause window replay while hidden without emitting a lifecycle event.
    /// Forward from a custom `on_visibility` hook if lifecycle tracking is off.
    /// [`Self::visibility_changed`] already does this when tracking lifecycle.
    pub fn replay_visibility_changed(&self, visible: bool) {
        if let Some(logs) = &self.logs {
            logs.visibility(visible);
        }
        if let Some(state) = &self.replay_state {
            state.visible.store(visible, Ordering::Release);
            if !visible {
                state.clear();
            }
        }
    }

    pub(super) fn replay_visible(&self) -> bool {
        self.replay_state
            .as_ref()
            .is_none_or(|s| s.visible.load(Ordering::Acquire))
    }

    // Covers transitions which need not change the SDK session, e.g. a
    // window hidden and then reopened during asynchronous readback.
    pub(super) fn replay_epoch(&self) -> u64 {
        self.replay_state
            .as_ref()
            .map_or(0, |s| s.epoch.load(Ordering::Acquire))
    }

    /// Forward from your own `App::on_window_event` when replacing the
    /// adapter's hook. Only mouse movement and button transitions are read.
    pub fn replay_pointer(&self, event: &WindowEvent, tx: &Tx) {
        let Some(inputs) = &self.replay_state else {
            return;
        };
        if !inputs.pointer {
            return;
        }
        let input = match event {
            WindowEvent::Focused(false)
            | WindowEvent::Occluded(true)
            | WindowEvent::Resized { .. }
            | WindowEvent::ScaleFactorChanged { .. } => {
                inputs.clear();
                return;
            }
            WindowEvent::PointerMoved { x, y, .. } => Input::Pointer {
                x: *x,
                y: *y,
                action: Mouse::Move,
            },
            WindowEvent::PointerButton {
                button,
                pressed,
                position: Some((x, y)),
                ..
            } => Input::Pointer {
                x: *x,
                y: *y,
                action: if *pressed {
                    Mouse::Down(*button)
                } else {
                    Mouse::Up(*button)
                },
            },
            WindowEvent::PointerLeft { .. } | WindowEvent::PointerButton { position: None, .. } => {
                inputs.queue.lock().unwrap().press = None;
                return;
            }
            _ => return,
        };
        if tx.window_visible() {
            inputs.push(self, input);
        }
    }

    /// Forward from your own `App::on_window_key` when replacing the
    /// adapter's hook. This Rune event contains no key code or characters.
    pub fn replay_key(&self, event: &WindowKeyEvent) {
        if let Some(inputs) = &self.replay_state
            && inputs.keyboard
        {
            inputs.push(
                self,
                Input::Key {
                    pressed: event.pressed(),
                    repeat: event.repeat(),
                    focused: event.has_focus(),
                },
            );
        }
    }

    /// Forward a committed public field from Rune's `on_input_change`.
    /// Requires keyboard capture and a matching unmasked, focused field on
    /// the sampled frame. Secure, composing, concealed, substituted and large
    /// values are excluded. This never observes system-wide keyboard input.
    pub fn replay_input_changed(&self, edit: &TextEdit, tx: &Tx) {
        let Some(state) = &self.replay_state else {
            return;
        };
        if !state.keyboard
            || !tx.window_visible()
            || !self.replay_visible()
            || !self.session_replay().is_active()
        {
            return;
        }
        let mark = || {
            if !tx.text_focused()
                || edit.is_secure()
                || edit.is_composing()
                || !edit.concealed().is_empty()
                || !edit.replacements().is_empty()
                || edit.text.len() > MAX_TEXT_BYTES
            {
                return None;
            }
            Some(Edit {
                path: tx.focused_path()?.to_owned(),
                owner: Owner::current(self)?,
                at: now_ms(),
                fingerprint: state.edit_hash.hash_one(&edit.text),
            })
        };
        let change = mark();
        state.queue.lock().unwrap().edit = change;
    }
}

impl WindowState {
    pub(crate) fn clear(&self) {
        self.epoch.fetch_add(1, Ordering::AcqRel);
        *self.queue.lock().unwrap() = Queue::default();
    }

    fn push(&self, client: &Analytics, input: Input) {
        if !client.replay_visible() || !client.session_replay().is_active() {
            self.clear();
            return;
        }
        let Some(owner) = Owner::current(client) else {
            return;
        };
        let now = now_ms();
        let mut queue = self.queue.lock().unwrap();
        if queue.owner.as_ref() != Some(&owner) {
            queue.pending.clear();
            queue.press = None;
            queue.owner = Some(owner);
        }
        // Check both sides of a transition. A click can dismiss the very
        // dialog that should suppress its coordinates.
        if queue.previous.as_ref().is_some_and(|m| !m.allows(&input)) {
            if matches!(input, Input::Pointer { .. }) {
                queue.press = None;
            }
            return;
        }
        let click = if let Input::Pointer { x, y, action } = input {
            if !x.is_finite() || !y.is_finite() {
                queue.press = None;
                return;
            }
            queue.track_press(x, y, action, now)
        } else {
            None
        };
        queue.append(now, input);
        if let Some(click) = click {
            queue.append(now, click);
        }
    }

    pub(super) fn stage(
        &self,
        client: &Analytics,
        acquired: RangeInclusive<u64>,
        mask: InputMask,
        options: Options,
        field: Option<PublicField>,
    ) {
        let Some(owner) = Owner::current(client) else {
            return;
        };
        let mut queue = self.queue.lock().unwrap();
        let resized = queue
            .previous
            .as_ref()
            .is_some_and(|old| old.size != mask.size || old.scale != mask.scale);
        if queue.owner.as_ref() != Some(&owner) || resized {
            queue.pending.clear();
            queue.press = None;
        } else if queue
            .press
            .as_ref()
            .is_some_and(|p| mask.position(p.start.0, p.start.1).is_none())
        {
            queue.press = None;
        }
        // Input arriving between reservation and the drawn-frame hook
        // belongs to the next sample. It must not be silently consumed.
        let count = queue
            .pending
            .partition_point(|(at, _)| at <= acquired.end());
        let mut records: VecDeque<_> = queue.pending.drain(..count).collect();
        // The intervening draw is also a privacy boundary for those newer
        // inputs. A panel visible here might disappear before the next draw.
        queue.pending.retain(|(_, input)| mask.allows(input));
        if resized || mask.suppress_keys {
            queue.edit = None;
        }
        if let Some(edit) = queue.edit.take_if(|edit| edit.at <= *acquired.end())
            && let Some(field) = field
            && options.keyboard
            && edit.owner == owner
            && edit.path == field.path
            && edit.fingerprint == self.edit_hash.hash_one(&field.text)
        {
            if records.len() == MAX_EVENTS {
                records.pop_front();
            }
            let pos = records.partition_point(|(time, _)| *time <= edit.at);
            records.insert(pos, (edit.at, Input::Text(field.text)));
        }
        let mask = Arc::new(mask);
        queue.previous = Some(mask.clone());
        // Frame encoding can fail before before_send is invoked. Keep the
        // pending set bounded even if no callbacks arrive. Include empty
        // batches for two ordered submissions in the same millisecond.
        if queue.batches.len() == MAX_BATCHES {
            queue.batches.pop_front();
        }
        queue.batches.push_back(Batch {
            frame: FrameInfo {
                acquired,
                size: mask.size,
                owner,
            },
            mask,
            options,
            records,
        });
    }

    fn attach(&self, event: &mut Event) {
        let props = event.properties();
        let Some(data) = props.get("$snapshot_data").and_then(Value::as_array) else {
            return;
        };
        let [meta, full] = data.as_slice() else {
            return;
        };
        let screenshot = &full["data"]["wireframes"][0];
        let (Some(at), Some(id)) = (meta["timestamp"].as_u64(), screenshot["id"].as_u64()) else {
            return;
        };
        if meta["type"] != 4
            || full["type"] != 2
            || screenshot["type"] != "screenshot"
            || props.get("$snapshot_source").and_then(Value::as_str) != Some("mobile")
            || props.get("$session_id") != props.get("$window_id")
        {
            return;
        }
        let mut queue = self.queue.lock().unwrap();
        let Some(index) = queue
            .batches
            .iter()
            .position(|batch| batch.frame.matches(event))
        else {
            return;
        };
        let batch = queue.batches.remove(index).unwrap();
        drop(queue);
        // Assemble rrweb records off the UI thread. Use the SDK's actual
        // screenshot node ID, including inside MouseMove.positions, which
        // the mobile transformer passes through unchanged.
        let mut records = batch
            .records
            .into_iter()
            .filter_map(|(time, input)| {
                if time > at || at - time > MAX_AGE_MS {
                    return None;
                }
                input.record(time, &batch.mask, batch.options, id)
            })
            .peekable();
        if records.peek().is_some()
            && let Some(Value::Array(mut frames)) = event.remove_prop("$snapshot_data")
        {
            frames.extend(records);
            let _ = event.insert_prop("$snapshot_data", frames);
        }
    }
}

impl Input {
    fn is_move(&self) -> bool {
        matches!(
            self,
            Self::Pointer {
                action: Mouse::Move,
                ..
            }
        )
    }

    fn record(self, at: u64, mask: &InputMask, options: Options, id: u64) -> Option<Value> {
        match self {
            Self::Text(text) if options.keyboard && !mask.suppress_keys => {
                Some(json!({"type":5, "timestamp":at, "data":{
                    "tag":"rune:input", "payload":{"text":text}
                }}))
            }
            Self::Key {
                pressed,
                repeat,
                focused,
            } if options.keyboard && !mask.suppress_keys => {
                // PostHog reserves tag "keyboard" for the *on-screen* mobile
                // keyboard. Physical key metadata is an rrweb custom event.
                Some(json!({"type":5, "timestamp":at, "data":{
                    "tag":"rune:keyboard", "payload":{"pressed":pressed, "repeat":repeat, "focused":focused}
                }}))
            }
            Self::Pointer { x, y, action } if options.pointer => {
                let (x, y) = mask.position(x, y)?;
                // rrweb IncrementalSource.MouseMove / MouseInteraction.
                let data = match action {
                    Mouse::Move => {
                        json!({"source":1, "positions":[{"id":id,"x":x,"y":y,"timeOffset":0}]})
                    }
                    Mouse::Click { start } => {
                        mask.position(start.0, start.1)?;
                        json!({"source":2,"type":2,"pointerType":0,"id":id,"x":x,"y":y,"button":"primary"})
                    }
                    Mouse::Down(button) | Mouse::Up(button) => {
                        let down = matches!(action, Mouse::Down(_));
                        let button = match button {
                            PointerButton::Primary => "primary",
                            PointerButton::Secondary => "secondary",
                            PointerButton::Middle => "middle",
                            PointerButton::Back => "back",
                            PointerButton::Forward => "forward",
                            _ => "other",
                        };
                        json!({"source":2,"type":u8::from(down),"pointerType":0,"id":id,"x":x,"y":y,"button":button})
                    }
                };
                Some(json!({"type":3,"timestamp":at,"data":data}))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Replay;

    #[test]
    fn keyboard_metadata_has_exactly_three_booleans_and_honors_private_focus() {
        let mut mask = InputMask {
            size: (100, 100),
            scale: 1.,
            suppress_keys: false,
            suppress_pointer: vec![],
        };
        let key = || Input::Key {
            pressed: true,
            repeat: true,
            focused: false,
        };
        assert!(
            key()
                .record(123, &mask, Replay::window().options, 1)
                .is_none()
        );
        let options = Replay::window().capture_keyboard(true).options;
        assert_eq!(
            key().record(123, &mask, options, 1).unwrap(),
            json!({
                "type":5, "timestamp":123, "data": {
                    "tag":"rune:keyboard", "payload":{"pressed":true,"repeat":true,"focused":false}
                }
            })
        );
        mask.suppress_keys = true;
        assert!(key().record(123, &mask, options, 1).is_none());
    }
}
