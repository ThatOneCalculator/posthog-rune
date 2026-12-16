//! Keep frame labels independent of the live visit and input queue. Navigation
//! invalidates pending readbacks, but a frame already submitted to the SDK can
//! legitimately finish encoding after the next screen is active.
use super::{MAIN, Tracker};
use crate::Analytics;
use crate::replay::FrameInfo;
use crate::stateful::{ReplayFrame, SessionReplay, SubmitOutcome};
use posthog::Event;
use std::ops::RangeInclusive;
use std::sync::Arc;

pub(super) struct Frame {
    info: FrameInfo,
    key: String,
    name: Arc<str>,
}

pub(crate) struct FrameLabel {
    tracker: Arc<Tracker>,
    frame: Arc<Frame>,
}

impl Analytics {
    pub(crate) fn frame_label(
        &self,
        key: Option<&str>,
        acquired: RangeInclusive<u64>,
        size: (u32, u32),
    ) -> Option<FrameLabel> {
        let tracker = self.screens.as_ref()?;
        let key = key.unwrap_or(MAIN);
        let name = tracker.state.lock().unwrap().visits.get(key)?.name.clone();
        let info = FrameInfo::new(self, acquired, size)?;
        Some(FrameLabel {
            tracker: tracker.clone(),
            frame: Arc::new(Frame {
                info,
                key: key.into(),
                name,
            }),
        })
    }
}

impl FrameLabel {
    pub(crate) fn submit(
        label: Option<Self>,
        recorder: &SessionReplay,
        pixels: ReplayFrame,
    ) -> SubmitOutcome {
        let Some(Self { tracker, frame }) = label else {
            return recorder.submit_frame(pixels);
        };
        {
            let mut state = tracker.state.lock().unwrap();
            // Even A -> B -> A creates a distinct visit.
            if !state
                .visits
                .get(&frame.key)
                .is_some_and(|v| Arc::ptr_eq(&v.name, &frame.name))
            {
                return SubmitOutcome::Stale;
            }
            // A failed encode may never reach before_send.
            if state.frames.len() == 8 {
                state.frames.pop_front();
            }
            state.frames.push_back(frame.clone());
        }
        let outcome = recorder.submit_frame(pixels);
        if outcome != SubmitOutcome::Accepted {
            tracker
                .state
                .lock()
                .unwrap()
                .frames
                .retain(|f| !Arc::ptr_eq(f, &frame));
        }
        outcome
    }
}

impl Tracker {
    pub(super) fn attach_snapshot(&self, event: &mut Event) {
        let mut state = self.state.lock().unwrap();
        if let Some(index) = state.frames.iter().position(|f| f.info.matches(event)) {
            let frame = state.frames.remove(index).unwrap();
            drop(state);
            let _ = event.insert_prop("rune_window", &frame.key);
            let _ = event.insert_prop("$screen_name", &*frame.name);
        }
    }
}
