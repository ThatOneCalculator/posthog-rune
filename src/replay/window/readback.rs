//! Native window sampling. The transaction arms ONE readback. Its first
//! subsequent drawn-frame hook freezes the matching masks. The pixel callback
//! can arrive many frames later and must never inspect a newer element tree.

use super::{Bounds, Plan, WindowReplay, input, layout};
use crate::screens::FrameLabel;
use crate::{
    Analytics,
    stateful::{FrameUnavailable, ReplayFrame, SubmitOutcome},
};
use rune::{
    AppHandle, FramePixels, Runtime,
    render::{Instance, Kind},
};
use std::ops::RangeInclusive;
use std::sync::{Arc, Mutex, Weak, mpsc};
use std::time::{Duration, Instant};

enum Phase {
    Queued,
    Armed,
    Masked(Vec<[u32; 4]>),
    Rejected,
}

struct Ticket {
    phase: Mutex<Phase>,
    size: (u32, u32),
    scale: f32,
    epoch: u64,
    acquired: RangeInclusive<u64>,
}

impl Ticket {
    fn current(&self, analytics: &Analytics) -> bool {
        analytics.replay_epoch() == self.epoch
            && analytics.replay_visible()
            && analytics.session_replay().is_active()
    }

    fn observe<S: 'static>(&self, config: &WindowReplay, analytics: &Analytics, rt: &Runtime<S>) {
        let mut phase = self.phase.lock().unwrap();
        if !matches!(*phase, Phase::Armed) {
            return;
        }
        // A missing draw, a failed validation, or a second draw while the
        // pixel copy is in flight cannot substitute a different set of masks.
        *phase = Phase::Rejected;
        if !self.current(analytics) || rt.env().scale != self.scale {
            return;
        }
        let Ok((frame, masks)) = layout(&config.masks, rt.viewport(), self.scale) else {
            return;
        };
        if self.size != (frame.width, frame.height) {
            return;
        }
        let options = config.options;
        let Ok(mut plan) = Plan::new(rt, options, masks, self.size) else {
            return;
        };
        if plan.readback_masks(rt, options).is_err() {
            return;
        }
        *phase = Phase::Masked(plan.stage(analytics, self.acquired.clone(), options));
    }
}

// There is no unmasked fallback. The worker is the only place read-back
// bytes cross into the SDK, and submit_frame rechecks SDK attribution.
struct Job {
    ticket: Arc<Ticket>,
    analytics: Analytics,
    pixels: FramePixels,
    frame: ReplayFrame,
    label: Option<FrameLabel>,
    masks: Vec<[u32; 4]>,
}

impl Job {
    fn submit(mut self) {
        let pixels = &self.pixels;
        if !self.ticket.current(&self.analytics)
            || self.ticket.size != (pixels.width, pixels.height)
            || self.ticket.scale != pixels.scale
            || pixels.rgba.len() != self.frame.pixels_mut().len()
        {
            return;
        }
        crate::replay::prepare_pixels(
            &pixels.rgba,
            self.frame.pixels_mut(),
            pixels.width,
            &self.masks,
        );
        if self.ticket.current(&self.analytics) {
            let outcome =
                FrameLabel::submit(self.label, &self.analytics.session_replay(), self.frame);
            if outcome != SubmitOutcome::Accepted
                && let Some(state) = &self.analytics.replay_state
            {
                state.clear();
            }
        }
    }
}

fn worker() -> Option<mpsc::SyncSender<Job>> {
    let (send, receive) = mpsc::sync_channel::<Job>(1);
    std::thread::Builder::new()
        .name("posthog-rune-readback".into())
        .spawn(move || {
            for job in receive {
                job.submit();
            }
        })
        .ok()?;
    Some(send)
}

impl WindowReplay {
    /// Build the native `on_frame_drawn` handler for an app combining its
    /// own hooks with replay. Call it once on **every** drawn frame. This is
    /// installed automatically by [`crate::PostHog::session_replay`].
    pub fn frame_hook<S: 'static>(
        self,
        analytics: Analytics,
        handle: AppHandle<S>,
    ) -> impl FnMut(&Runtime<S>) {
        let mut pending = Weak::<Ticket>::new();
        let mut last: Option<Instant> = None;
        let mut sender = None;
        move |rt| {
            if let Some(ticket) = pending.upgrade() {
                ticket.observe(&self, &analytics, rt);
                return;
            }
            // Requesting pixels forces another draw, as can its callback.
            // Even a zero SDK interval must not create an idle redraw loop.
            if last.is_some_and(|t| t.elapsed() < Duration::from_millis(100))
                || !analytics.replay_visible()
            {
                return;
            }
            let scale = rt.env().scale;
            let Ok((desc, _)) = layout(&self.masks, rt.viewport(), scale) else {
                return;
            };
            let acquired = input::now_ms();
            let frame = match analytics.session_replay().begin_frame(desc) {
                Ok(frame) => frame,
                Err(FrameUnavailable::Throttled | FrameUnavailable::AtCapacity) => return,
                Err(_) => {
                    if let Some(state) = &analytics.replay_state {
                        state.clear();
                    }
                    return;
                }
            };
            let ticket = Arc::new(Ticket {
                size: (desc.width, desc.height),
                scale,
                epoch: analytics.replay_epoch(),
                acquired: acquired..=input::now_ms(),
                phase: Mutex::new(Phase::Queued),
            });
            let label =
                analytics.frame_label(rt.window_key(), ticket.acquired.clone(), ticket.size);
            last = Some(Instant::now());
            let Some(send) = sender.get_or_insert_with(worker).clone() else {
                return;
            };
            pending = Arc::downgrade(&ticket);
            let client = analytics.clone();
            handle.update_if(move |_, tx| {
                if !tx.window_visible() || tx.scale() != scale || !ticket.current(&client) {
                    return false;
                }
                *ticket.phase.lock().unwrap() = Phase::Armed;
                tx.capture_frame(move |_: &mut S, result, tx| {
                    let phase =
                        std::mem::replace(&mut *ticket.phase.lock().unwrap(), Phase::Rejected);
                    if !tx.window_visible() || tx.scale() != scale || !ticket.current(&client) {
                        return;
                    }
                    let (Ok(pixels), Phase::Masked(masks)) = (result, phase) else {
                        if let Some(state) = &client.replay_state {
                            state.clear();
                        }
                        return;
                    };
                    let _ = send.try_send(Job {
                        ticket,
                        analytics: client,
                        pixels,
                        frame,
                        label,
                        masks,
                    });
                });
                false
            });
        }
    }
}

impl Bounds {
    fn project(mut self, layers: &[&Instance]) -> Result<Self, FrameUnavailable> {
        // Instance quads are in the inner layer's space. Apply Rune's own
        // composite transforms in reverse order, including filter support.
        for layer in layers.iter().rev() {
            self = self.grow((3. * layer.params[2]).ceil());
            if let Some(transform) = layer.layer_transform() {
                self = Self(transform.forward_bounds(self.0)).grow(1.);
            }
        }
        if !self.0.iter().all(|v| v.is_finite()) || self.0[2] < self.0[0] || self.0[3] < self.0[1] {
            return Err(FrameUnavailable::InvalidLayout);
        }
        Ok(self)
    }
}

impl Plan {
    // Unlike CPU repaint, a native copy has already been composited. Cover
    // every private draw in the resulting pixels, including ink outside an
    // element box. Never treat a layer-local rectangle as window coordinates.
    fn readback_masks<S: 'static>(
        &mut self,
        rt: &Runtime<S>,
        options: super::Options,
    ) -> Result<(), FrameUnavailable> {
        let mut layers: Vec<&Instance> = Vec::new();
        let mut filters = Vec::new();
        let mut surfaces = rt.surfaces.iter().peekable();
        let mut last_label: Option<Bounds> = None;
        let size = self.input.size;
        // A native frame already contains the ink. Redacting a separate
        // atlas quad per glyph can outline the secret outside its layout
        // box. Cover the whole overflow region (the row for an unknown
        // secure width), independent of the number of glyphs drawn.
        self.masks.extend(
            self.private_overflow
                .iter()
                .filter_map(|area| area.pixels(size)),
        );
        for index in 0..=rt.instances.len() {
            while let Some(surface) = surfaces.next_if(|s| s.before_instance as usize == index) {
                if options.images {
                    let bounds = Bounds::new(surface.rect, 1.)?.project(&layers)?;
                    self.cover_image(bounds, true);
                }
            }
            let Some(draw) = rt.instances.get(index) else {
                break;
            };
            let kind = draw.kind().ok_or(FrameUnavailable::InvalidLayout)?;
            match kind {
                Kind::Layer => {
                    if !draw.params[2].is_finite()
                        || draw.params[2] < 0.
                        || draw.layer_transform().is_some_and(|t| t.is_singular())
                    {
                        return Err(FrameUnavailable::InvalidLayout);
                    }
                    layers.push(draw);
                    // The pinned Rune paint ABI uses 1 for retained caches
                    // (which may omit all child quads) and 2 for arbitrary
                    // element shaders. Both can contain uninspectable ink.
                    if matches!(draw.params[3], 1. | 2.) {
                        let bounds = Bounds::new(draw.rect, 1.)?.project(&layers)?;
                        self.cover_image(bounds, options.images || self.filter_text);
                    }
                }
                Kind::LayerEnd => {
                    // An element shader can read any pixel of its isolated
                    // subtree and copy it anywhere in the output. A public
                    // parent therefore cannot release a private child. Apply
                    // this at layer end, after nested shaders and blurs.
                    if let Some(layer) = layers.last()
                        && layer.params[3] == 2.
                        && let Some(output) =
                            Bounds::new(layer.rect, 1.)?.project(&layers)?.pixels(size)
                    {
                        filters.push((output, output));
                    }
                    layers.pop().ok_or(FrameUnavailable::InvalidLayout)?;
                }
                Kind::Glyph if self.filter_text => {
                    let bounds = Bounds(draw.quad_bounds().ok_or(FrameUnavailable::InvalidLayout)?)
                        .project(&layers)?;
                    if !last_label.is_some_and(|area| area.contains_glyph(bounds)) {
                        last_label = self
                            .public_text
                            .iter()
                            .copied()
                            .find(|area| area.contains_glyph(bounds));
                    }
                    if last_label.is_none()
                        && let Some(rect) = bounds.pixels(size)
                    {
                        self.masks.push(rect);
                    }
                }
                Kind::Image | Kind::Effect => {
                    let bounds = Bounds::new(draw.rect, 1.)?.project(&layers)?;
                    if kind == Kind::Effect && options.images {
                        // A custom effect can draw past its nominal slot.
                        let area = Bounds(draw.layer_bounds());
                        if area.0[0] < area.0[2]
                            && area.0[1] < area.0[3]
                            && bounds
                                .pixels(size)
                                .is_some_and(|r| self.image_boxes.get(&r) != Some(&true))
                            && let Some(rect) = area.project(&layers)?.pixels(size)
                        {
                            self.masks.push(rect);
                        }
                    }
                    self.cover_image(bounds, options.images);
                }
                Kind::BackdropBlur => {
                    // Rune's backdrop pyramid copies rect + 3 sigma + 2.
                    // Propagate redactions through overlapping filters in
                    // painter order after all source masks are known.
                    let sigma = draw.params[0];
                    if !sigma.is_finite() || sigma < 0. {
                        return Err(FrameUnavailable::InvalidLayout);
                    }
                    let box_ = Bounds::new(draw.rect, 1.)?;
                    if let (Some(read), Some(write)) = (
                        box_.grow(3. * sigma + 2.).project(&layers)?.pixels(size),
                        box_.project(&layers)?.pixels(size),
                    ) {
                        filters.push((read, write));
                    }
                }
                _ => (),
            }
        }
        if !layers.is_empty() || surfaces.next().is_some() {
            return Err(FrameUnavailable::InvalidLayout);
        }
        for ([x, y, r, b], output) in filters {
            if self
                .masks
                .iter()
                .any(|&[l, t, u, v]| x < u && y < v && l < r && t < b)
            {
                self.masks.push(output);
            }
        }
        Ok(())
    }

    fn cover_image(&mut self, bounds: Bounds, mask: bool) {
        let Some(rect) = bounds.pixels(self.input.size) else {
            return;
        };
        match self.image_boxes.get(&rect) {
            Some(true) => (),
            None if self
                .private_overflow
                .iter()
                .any(|area| area.overlaps(bounds)) =>
            {
                self.masks.push(rect)
            }
            _ if mask => self.masks.push(rect),
            _ => (),
        }
    }
}
