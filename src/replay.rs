//! Opt-in replay of an isolated, explicitly public Rune subtree.

use crate::PostHog;
use crate::stateful::{Client, FrameLayout, FrameUnavailable, PixelFormat, SessionReplay};
use rune::{App, Tx};
use std::time::{Duration, Instant};

// Cap one BGRA buffer at 64 MiB before asking the SDK to allocate it.
const MAX_PIXELS: u64 = 16 * 1024 * 1024;

/// One fixed-size public subtree. Everything outside this subtree is excluded
/// by Rune before readback. A missing key or unexpected size drops the frame.
///
/// Only target a unique, stable key with a known layout. This includes **all**
/// descendants, even if the subtree is clipped or covered in the live window.
/// Keep inputs, sensitive text, dynamic content and secrets outside the subtree.
#[derive(Clone)]
#[must_use]
pub struct Replay {
    key: &'static str,
    size: (u32, u32),
    masks: Vec<[u32; 4]>,
}

impl PostHog {
    /// Request SDK replay and sample drawn frames via Rune's `on_frame_drawn`.
    /// Requires the `session-replay` feature, local consent and a project
    /// configuration permitting recording. If initially opted out, explicitly
    /// call `analytics.session_replay().start()` after opt-in.
    pub fn session_replay(mut self, replay: Replay) -> Self {
        self.replay = Some(replay);
        self
    }
}

impl Replay {
    /// Select a dedicated public element by key and size in logical points.
    pub fn new(key: &'static str, size: (u32, u32)) -> Self {
        Self {
            key,
            size,
            masks: vec![],
        }
    }

    /// Black out a fixed `[x, y, width, height]` in points relative to the
    /// subtree's top left. Invalid or out-of-bounds masks reject the frame.
    pub fn mask(mut self, rect: [u32; 4]) -> Self {
        self.masks.push(rect);
        self
    }

    pub(crate) fn install<S: 'static>(self, app: App<S>, client: &Client) -> App<S> {
        let recorder = client.session_replay();
        recorder.start();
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
            let Ok(queue) = self.reserve(recorder.clone(), runtime.env().scale) else {
                return;
            };
            last = Some(Instant::now());
            handle.update(move |_, tx| queue(tx));
        })
    }

    /// Manually request a single frame, for apps with an existing frame hook.
    /// Start the SDK recorder first. Success only means readback was requested.
    pub fn capture(&self, client: &Client, tx: &mut Tx) -> Result<(), FrameUnavailable> {
        self.reserve(client.session_replay(), tx.scale())?(tx);
        Ok(())
    }

    // Reserve before asking Rune for pixels. This enforces the SDK's remote
    // policy, attribution, throttle and in-flight limit even during GPU readback.
    fn reserve(
        &self,
        recorder: SessionReplay,
        scale: f32,
    ) -> Result<impl FnOnce(&mut Tx) + Send + 'static, FrameUnavailable> {
        let width = (self.size.0 as f32 * scale).round() as u32;
        let height = (self.size.1 as f32 * scale).round() as u32;
        if self.key.trim().is_empty()
            || width == 0
            || height == 0
            || u64::from(width) * u64::from(height) > MAX_PIXELS
        {
            return Err(FrameUnavailable::InvalidLayout);
        }
        let mut masks = Vec::with_capacity(self.masks.len());
        for &[x, y, w, h] in &self.masks {
            if w == 0
                || h == 0
                || w > self.size.0.saturating_sub(x)
                || h > self.size.1.saturating_sub(y)
            {
                return Err(FrameUnavailable::InvalidLayout);
            }
            // Round out, plus a device pixel for fractional subtree origins.
            let left = |v| ((v as f32 * scale).floor() as u32).saturating_sub(1);
            let right = |v| ((v as f32 * scale).ceil() as u32).saturating_add(1);
            masks.push([
                left(x),
                left(y),
                right(x + w).min(width),
                right(y + h).min(height),
            ]);
        }
        let key = self.key;
        let layout = FrameLayout::new(width, height, width as usize * 4, PixelFormat::Bgra8888);
        let mut frame = recorder.begin_frame(layout)?;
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
                    recorder.submit_frame(frame);
                });
            });
        })
    }
}

fn prepare_pixels(rgba: &[u8], bgra: &mut [u8], width: u32, masks: &[[u32; 4]]) {
    // JPEG ignores alpha. Composite over black so transparent RGB stays hidden.
    let (pixels, _) = bgra.as_chunks_mut::<4>();
    for (src, dst) in rgba.as_chunks::<4>().0.iter().zip(pixels.iter_mut()) {
        let channel = |i: usize| ((u16::from(src[i]) * u16::from(src[3]) + 127) / 255) as u8;
        *dst = [channel(2), channel(1), channel(0), 255];
    }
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
