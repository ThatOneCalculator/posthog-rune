//! Opt-in replay of a drawn Rune window or an isolated public subtree.

mod input;
mod window;

pub use window::WindowReplay;

use crate::stateful::{Client, FrameLayout, FrameUnavailable, PixelFormat, SessionReplay};
use crate::{Analytics, PostHog, PostHogState};
pub(crate) use input::{FrameInfo, Registration, WindowState};
use rune::{App, Tx};
use std::time::{Duration, Instant};

// Cap one BGRA buffer at 64 MiB before asking the SDK to allocate it.
const MAX_PIXELS: u64 = 16 * 1024 * 1024;

// The pinned Rune revision exposes this inherited metadata on ElementInfo,
// including unkeyed, clipped, inert and exiting elements. Hit testing alone
// cannot reliably enumerate those elements.
pub(crate) const NAMESPACE: &str = "posthog-rune/replay";

/// Optional, isolated recording of a fixed-size public subtree.
/// See [`Replay::window`] for automatic masking of a whole window.
#[derive(Clone)]
#[must_use]
pub struct Replay {
    key: &'static str,
    size: (u32, u32),
    masks: Vec<[u32; 4]>,
    console: bool,
}

/// The two recording modes accepted by [`PostHog::session_replay`].
#[derive(Clone)]
pub enum ReplaySource {
    /// An isolated, explicitly public subtree with fixed masks.
    Subtree(Replay),
    /// The currently drawn window with automatic masks.
    Window(WindowReplay),
}

impl From<Replay> for ReplaySource {
    fn from(value: Replay) -> Self {
        Self::Subtree(value)
    }
}

impl From<WindowReplay> for ReplaySource {
    fn from(value: WindowReplay) -> Self {
        Self::Window(value)
    }
}

impl ReplaySource {
    pub(crate) fn console(&self) -> bool {
        match self {
            Self::Window(window) => window.console,
            Self::Subtree(replay) => replay.console,
        }
    }

    pub(crate) fn install<S: PostHogState>(self, app: App<S>, analytics: &Analytics) -> App<S> {
        let recorder = analytics.session_replay();
        recorder.start();
        match self {
            Self::Subtree(replay) => replay.install(app, recorder, analytics.clone()),
            Self::Window(replay) => replay.install(app, analytics),
        }
    }
}

impl<S> PostHog<S> {
    /// Request SDK replay and sample drawn frames via Rune's `on_frame_drawn`.
    /// Requires the `session-replay` feature, local consent and a project
    /// configuration permitting recording. If initially opted out, explicitly
    /// call `analytics.session_replay().start()` after opt-in.
    pub fn session_replay(mut self, replay: impl Into<ReplaySource>) -> Self {
        self.options.replay = Some(replay.into());
        self
    }
}

impl Replay {
    /// Select a dedicated public element by unique key and size in points.
    /// Rune renders **all** descendants, even underneath overlays and outside
    /// ancestor clips. This mode has only fixed [`Self::mask`] rectangles.
    /// Keep sensitive content outside it. Use [`Self::window`] for automatic
    /// masking, element overrides and interaction metadata.
    pub fn new(key: &'static str, size: (u32, u32)) -> Self {
        Self {
            key,
            size,
            masks: vec![],
            console: false,
        }
    }

    /// Include application logs in replay, even if emitted outside the subtree.
    /// Off by default. Text and image masks do not redact log messages.
    pub fn capture_console(mut self, enabled: bool) -> Self {
        self.console = enabled;
        self
    }

    /// Black out a fixed `[x, y, width, height]` in points relative to the
    /// recording's top left. Invalid or out-of-bounds masks reject the frame.
    pub fn mask(mut self, rect: [u32; 4]) -> Self {
        self.masks.push(rect);
        self
    }

    fn install<S: 'static>(
        self,
        app: App<S>,
        recorder: SessionReplay,
        analytics: Analytics,
    ) -> App<S> {
        let handle = app.handle();
        let mut last: Option<Instant> = None;
        app.on_frame_drawn(move |runtime| {
            // A capture requests another frame. Avoid a self-sustaining redraw
            // loop even when the SDK throttle is configured to zero.
            if last.is_some_and(|t| t.elapsed() < Duration::from_millis(100))
                || !recorder.is_active()
                || runtime.presented(self.key).is_none()
            {
                return;
            }
            let Ok(queue) = self.reserve(
                recorder.clone(),
                runtime.env().scale,
                Some((&analytics, runtime.window_key())),
            ) else {
                return;
            };
            last = Some(Instant::now());
            handle.update(move |_, tx| queue(tx));
        })
    }

    /// Manually request one isolated subtree. For window replay, call
    /// [`WindowReplay::capture_drawn`] instead. Start the SDK recorder first.
    /// Success only means readback was requested. This raw client method has
    /// no Rune screen context. See [`Self::capture_with_context`].
    pub fn capture(&self, client: &Client, tx: &mut Tx) -> Result<(), FrameUnavailable> {
        self.reserve(client.session_replay(), tx.scale(), None)?(tx);
        Ok(())
    }

    /// Like [`Self::capture`], with the current window's automatic screen
    /// context. Drop the readback if that visit ends before submission.
    pub fn capture_with_context(
        &self,
        analytics: &Analytics,
        tx: &mut Tx,
    ) -> Result<(), FrameUnavailable> {
        self.reserve(
            analytics.session_replay(),
            tx.scale(),
            Some((analytics, tx.window_key())),
        )?(tx);
        Ok(())
    }

    // Reserve before asking Rune for pixels. This enforces the SDK's remote
    // policy, attribution, throttle and in-flight limit even during GPU readback.
    fn reserve(
        &self,
        recorder: SessionReplay,
        scale: f32,
        context: Option<(&Analytics, Option<&str>)>,
    ) -> Result<impl FnOnce(&mut Tx) + Send + 'static, FrameUnavailable> {
        let (key, size) = (self.key, self.size);
        if key.trim().is_empty() {
            return Err(FrameUnavailable::InvalidLayout);
        }
        let (layout, masks) = layout(&self.masks, (size.0 as f32, size.1 as f32), scale)?;
        let (width, height) = (layout.width, layout.height);
        let start = input::now_ms();
        let mut frame = recorder.begin_frame(layout)?;
        let label = context
            .and_then(|(a, key)| a.frame_label(key, start..=input::now_ms(), (width, height)));
        Ok(move |tx: &mut Tx| {
            if !tx.window_visible() || !recorder.is_active() || tx.scale() != scale {
                return;
            }
            tx.capture_subtree_erased(key, move |_, pixels, tx| {
                let Ok(pixels) = pixels else { return };
                if !recorder.is_active() || !tx.window_visible() || tx.scale() != scale {
                    return;
                }
                pixels.with_rgba(|w, h, rgba| {
                    if (w, h) != (width, height) || rgba.len() != frame.pixels_mut().len() {
                        return;
                    }
                    prepare_pixels(rgba, frame.pixels_mut(), width, &masks);
                    // submit_frame rejects changes of identity, session or
                    // consent that happened while Rune was rendering.
                    crate::screens::FrameLabel::submit(label, &recorder, frame);
                });
            });
        })
    }
}

fn layout(
    fixed: &[[u32; 4]],
    (w, h): (f32, f32),
    scale: f32,
) -> Result<(FrameLayout, Vec<[u32; 4]>), FrameUnavailable> {
    let width = (w * scale).round() as u32;
    let height = (h * scale).round() as u32;
    if !scale.is_finite()
        || scale <= 0.
        || width == 0
        || height == 0
        || u64::from(width) * u64::from(height) > MAX_PIXELS
    {
        return Err(FrameUnavailable::InvalidLayout);
    }
    let mut masks = Vec::with_capacity(fixed.len());
    for &[x, y, mw, mh] in fixed {
        if mw == 0
            || mh == 0
            || x.checked_add(mw).is_none_or(|v| v as f64 > f64::from(w))
            || y.checked_add(mh).is_none_or(|v| v as f64 > f64::from(h))
        {
            return Err(FrameUnavailable::InvalidLayout);
        }
        // Round out, plus a device pixel for fractional origins.
        let left = |v| ((v as f32 * scale).floor() as u32).saturating_sub(1);
        let right = |v| ((v as f32 * scale).ceil() as u32).saturating_add(1);
        masks.push([
            left(x),
            left(y),
            right(x + mw).min(width),
            right(y + mh).min(height),
        ]);
    }
    let layout = FrameLayout::new(width, height, width as usize * 4, PixelFormat::Bgra8888);
    Ok((layout, masks))
}

fn prepare_pixels(rgba: &[u8], bgra: &mut [u8], width: u32, masks: &[[u32; 4]]) {
    // JPEG ignores alpha. Composite over black so transparent RGB stays hidden.
    let (pixels, _) = bgra.as_chunks_mut::<4>();
    for (src, dst) in rgba.as_chunks::<4>().0.iter().zip(pixels.iter_mut()) {
        let channel = |i: usize| ((u16::from(src[i]) * u16::from(src[3]) + 127) / 255) as u8;
        *dst = [channel(2), channel(1), channel(0), 255];
    }
    black_out(bgra, width, masks);
}

fn black_out(bgra: &mut [u8], width: u32, masks: &[[u32; 4]]) {
    let (pixels, _) = bgra.as_chunks_mut::<4>();
    for &[x0, y0, x1, y1] in masks {
        for y in y0..y1 {
            let start = (y * width + x0) as usize;
            let end = (y * width + x1) as usize;
            pixels[start..end].fill([0, 0, 0, 255]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::prepare_pixels;

    #[test]
    fn transparent_rgb_is_hidden_and_reused_buffers_are_overwritten() {
        let rgba = [10, 20, 30, 0, 80, 60, 40, 128, 255, 255, 255, 255];
        let mut bgra = [0xff; 12];
        prepare_pixels(&rgba, &mut bgra, 3, &[[2, 0, 3, 1]]);
        assert_eq!(bgra, [0, 0, 0, 255, 20, 30, 40, 255, 0, 0, 0, 255]);
    }
}
