//! The native readback driver and synchronous CPU helper share the element
//! policy. Neither uses a transaction's (previous-frame) element snapshot.

mod readback;

use super::{
    NAMESPACE, Replay, black_out,
    input::{self, InputMask},
    layout,
};
use crate::stateful::{FrameUnavailable, SubmitOutcome};
use crate::{Analytics, PostHogState};
use rune::render::cpu_boot::{self, Scene, Target};
use rune::render::{Instance, KIND_RECT, Kind, NO_CLIP};
use rune::{App, ElementInfo, Runtime};
use std::collections::HashMap;

#[derive(Clone, Copy)]
pub(super) struct Options {
    text: bool,
    images: bool,
    pub(super) pointer: bool,
    pub(super) keyboard: bool,
}

/// A recording of the currently drawn window. Created by [`Replay::window`].
#[derive(Clone)]
#[must_use]
pub struct WindowReplay {
    pub(super) options: Options,
    pub(super) console: bool,
    masks: Vec<[u32; 4]>,
}

impl Replay {
    /// Record the drawn Rune window, including overlays. Masks text, inputs
    /// and raster images by default. Secure elements are always masked.
    /// Device dimensions are recomputed for each frame, including after zoom.
    /// The app hook asynchronously reads the rendered Rune target, including
    /// GPU layers. It never captures the desktop or other windows.
    ///
    /// ```
    /// use posthog_rune::{PostHog, PostHogElExt, Replay};
    ///
    /// let replay = Replay::window().capture_pointer(true).capture_keyboard(true);
    /// let options = PostHog::new("phc_...").session_replay(replay);
    /// let title = rune::text("Preferences").replay_unmask();
    /// let private_panel = rune::el().replay_mask();
    /// ```
    pub fn window() -> WindowReplay {
        WindowReplay {
            options: Options {
                text: true,
                images: true,
                pointer: false,
                keyboard: false,
            },
            masks: Vec::new(),
            console: false,
        }
    }
}

impl WindowReplay {
    /// Attach Rune log messages to the replay console. Off by default.
    /// Use [`PostHog::before_log`](crate::PostHog::before_log) to redact messages.
    pub fn capture_console(mut self, enabled: bool) -> Self {
        self.console = enabled;
        self
    }

    /// Always black out a fixed `[x, y, width, height]` area in Rune view
    /// points. Invalid or out-of-bounds masks reject the frame.
    pub fn mask(mut self, rect: [u32; 4]) -> Self {
        self.masks.push(rect);
        self
    }

    /// Mask both text and input fields in window replay (default true).
    /// Secure elements stay masked even when false.
    pub fn mask_all_text_inputs(mut self, enabled: bool) -> Self {
        self.options.text = enabled;
        self
    }

    /// Mask image-atlas content in window replay (default true).
    pub fn mask_all_images(mut self, enabled: bool) -> Self {
        self.options.images = enabled;
        self
    }

    /// Record native mouse movement, button transitions and primary clicks with window
    /// screenshots (default false). Uses `App::on_window_event`.
    pub fn capture_pointer(mut self, enabled: bool) -> Self {
        self.options.pointer = enabled;
        self
    }

    /// Record key press, release, repeat and focus metadata with window
    /// screenshots (default false). To also record the changed value of
    /// an unmasked field, bind it with [`crate::PostHogElExt::on_replay_edit`].
    pub fn capture_keyboard(mut self, enabled: bool) -> Self {
        self.options.keyboard = enabled;
        self
    }

    pub(super) fn install<S: PostHogState>(self, mut app: App<S>, analytics: &Analytics) -> App<S> {
        if self.options.pointer {
            app = app.on_window_event(|state, event, tx| {
                state.analytics().replay_pointer(event, tx);
                false
            });
        }
        if self.options.keyboard {
            let analytics = analytics.clone();
            app = app.on_window_key(move |event| analytics.replay_key(event));
        }
        let hook = self.frame_hook(analytics.clone(), app.handle());
        app.on_frame_drawn(hook)
    }

    /// Synchronous CPU helper for a headless runtime immediately after
    /// `frame`. Use [`Self::frame_hook`] for native windows or GPU paint.
    /// Start recording first. Returns `InvalidLayout` for unsupported paint
    /// or invalid masks.
    /// The SDK handles encoding and delivery.
    pub fn capture_drawn<S: 'static>(
        &self,
        analytics: &Analytics,
        runtime: &Runtime<S>,
    ) -> Result<SubmitOutcome, FrameUnavailable> {
        if !analytics.replay_visible() {
            return Err(FrameUnavailable::NotRecording);
        }
        let result = self.submit(analytics, runtime);
        if !matches!(
            result,
            Ok(SubmitOutcome::Accepted)
                | Err(FrameUnavailable::Throttled | FrameUnavailable::AtCapacity)
        ) && let Some(inputs) = &analytics.replay_state
        {
            inputs.clear();
        }
        result
    }

    fn submit<S: 'static>(
        &self,
        analytics: &Analytics,
        runtime: &Runtime<S>,
    ) -> Result<SubmitOutcome, FrameUnavailable> {
        let options = self.options;
        let recorder = analytics.session_replay();
        let scale = runtime.env().scale;
        let (layout, masks) = layout(&self.masks, runtime.viewport(), scale)?;
        // Do no inspection or painting until consent, remote policy, throttle
        // and capacity checks have all succeeded.
        let start = input::now_ms();
        let mut frame = recorder.begin_frame(layout)?;
        let acquired = start..=input::now_ms();
        let size = (layout.width, layout.height);
        let label = analytics.frame_label(runtime.window_key(), acquired.clone(), size);
        let mut plan = Plan::new(runtime, options, masks, size)?;
        let instances = plan.sanitize(&runtime.instances, options)?;
        let scene = Scene::new(
            &instances,
            &runtime.text.atlas,
            &runtime.images,
            size,
            runtime.clear_color(),
        )
        .native_surfaces(!runtime.surfaces.is_empty())
        .compositor(true)
        .srgb_blend(runtime.srgb_blend())
        .fade_stops(runtime.fade_stops())
        .font_smoothing(runtime.font_smoothing());

        // Rune's CPU target is premultiplied BGRA, already composited over
        // black for JPEG. Paint directly into the SDK's bounded buffer.
        let mut target = Target::new(frame.pixels_mut(), size.0, size.1);
        cpu_boot::paint(&scene, &mut target, 1).map_err(|_| FrameUnavailable::InvalidLayout)?;
        black_out(frame.pixels_mut(), size.0, &plan.masks);
        if !analytics.replay_visible() || !recorder.is_active() {
            return Ok(SubmitOutcome::Stale);
        }
        plan.stage(analytics, acquired, options);
        Ok(crate::screens::FrameLabel::submit(label, &recorder, frame))
    }
}

// Physical pixels, exclusive right and bottom edges. Keep signed/fractional
// coordinates until clipping so partially scrolled elements remain protected.
#[derive(Clone, Copy)]
struct Bounds([f32; 4]);

impl Bounds {
    fn new([x, y, w, h]: [f32; 4], scale: f32) -> Result<Self, FrameUnavailable> {
        let edges = [x * scale, y * scale, (x + w) * scale, (y + h) * scale];
        if w < 0. || h < 0. || !edges.iter().all(|v| v.is_finite()) {
            return Err(FrameUnavailable::InvalidLayout);
        }
        Ok(Self(edges))
    }

    fn grow(self, padding: f32) -> Self {
        let [l, t, r, b] = self.0;
        Self([l - padding, t - padding, r + padding, b + padding])
    }

    fn contains_glyph(self, other: Self) -> bool {
        let [l, t, r, b] = self.0;
        let [x, y, u, v] = other.0;
        // Rune rounds fractional advances out to whole device pixels,
        // then adds the atlas' one-pixel antialiasing border. Use the same
        // edges as pixels() so private masks cover that entire allowance.
        x >= l.floor() - 1. && y >= t.floor() - 1. && u <= r.ceil() + 1. && v <= b.ceil() + 1.
    }

    fn in_window(self, (width, height): (u32, u32)) -> bool {
        let [l, t, r, b] = self.0;
        l >= 0. && t >= 0. && r <= width as f32 && b <= height as f32 && l < r && t < b
    }

    fn overlaps(self, other: Self) -> bool {
        let [l, t, r, b] = self.0;
        let [x, y, u, v] = other.0;
        l < u && t < v && x < r && y < b
    }

    fn pixels(self, (width, height): (u32, u32)) -> Option<[u32; 4]> {
        let [x, y, u, v] = self.0;
        let start = |v: f32| (v.floor() as u32).saturating_sub(1);
        let end = |v: f32| (v.ceil() as u32).saturating_add(1);
        let (l, t) = (start(x), start(y));
        let (r, b) = (end(u).min(width), end(v).min(height));
        (l < r && t < b).then_some([l, t, r, b])
    }
}

struct Plan {
    masks: Vec<[u32; 4]>,
    filter_text: bool,
    public_text: Vec<Bounds>,
    private_overflow: Vec<Bounds>,
    image_boxes: HashMap<[u32; 4], bool>,
    input: InputMask,
    field: Option<input::PublicField>,
}

// A backdrop filter samples pixels on both sides of its edges. Cover private
// material before each such read, even when the blur itself is outside a mask.
fn mask_draw(&[x, y, right, bottom]: &[u32; 4]) -> Instance {
    Instance {
        rect: [x as f32, y as f32, (right - x) as f32, (bottom - y) as f32],
        radii: [0.; 4],
        fill: [0., 0., 0., 1.],
        border: [0.; 4],
        params: [0., KIND_RECT, 0., 1.],
        uv: [0.; 4],
        clip: NO_CLIP,
        fade: [0; 4],
    }
}

// ElementInfo::visible covers ancestor clips. The caller separately checks
// the viewport, and stage() checks the masks of the fully composited image.
fn public_field<S: 'static>(
    rt: &Runtime<S>,
    el: &ElementInfo,
    elements: &[ElementInfo],
    rect: [u32; 4],
) -> Option<input::PublicField> {
    let value = el.text.as_ref()?;
    let [width, height] = el.text_size?;
    let alpha = el.opacity * el.layer_opacity * el.text_color?.a;
    let fits = width * el.scale + el.inset[0] + el.inset[2] <= el.rect[2]
        && height * el.scale + el.inset[1] + el.inset[3] <= el.rect[3];
    if el.edit_range.is_none()
        || el.inert
        || el.exiting
        || el.revealing
        || el.in_growing_row
        || el.text_cut
        || el.visible != el.rect
        || el.blur != 0.
        || value.len() > input::MAX_TEXT_BYTES
        || !(1.0 / 255.0..=1.0).contains(&alpha)
        || !fits
    {
        return None;
    }
    // drawn_above takes a keyed selector. ElementInfo paths can contain
    // unkeyed segments like #0, which silently return no occluders.
    let key = el.key.as_deref().filter(|k| !k.is_empty())?;
    if elements.iter().filter(|other| other.key == el.key).count() != 1
        || rt.presented(key)?.0 != el.rect
        || !rt.drawn_above(key).is_empty()
    {
        return None;
    }
    Some(input::PublicField {
        path: el.path.clone(),
        text: value.clone(),
        rect,
    })
}

impl Plan {
    fn new<S: 'static>(
        rt: &Runtime<S>,
        options: Options,
        mut masks: Vec<[u32; 4]>,
        size: (u32, u32),
    ) -> Result<Self, FrameUnavailable> {
        let scale = rt.env().scale;
        let mut input = InputMask {
            size,
            scale: rt.window_scale(),
            suppress_keys: false,
            suppress_pointer: if options.pointer {
                masks.clone()
            } else {
                vec![]
            },
        };
        let elements = rt.elements();
        let mut filter_text = options.text || !masks.is_empty();
        let mut private = Vec::with_capacity(elements.len());
        let mut public_text = Vec::new();
        let mut overflow = Vec::new();
        let mut image_boxes = HashMap::new();
        let mut field = None;
        for el in &elements {
            let inherited = el
                .parent
                .is_some_and(|p| private.get(p).copied().unwrap_or(true));
            let secure =
                rt.element_is_secure(&el.path) || (el.text_style.is_some() && el.text.is_none());
            let hidden = inherited || secure || el.trace_namespace == Some((NAMESPACE, "mask"));
            private.push(hidden);
            input.suppress_keys |= hidden && el.focused;
            let bounds = Bounds::new(el.rect, scale)?;
            let unmasked = !hidden && el.trace_namespace == Some((NAMESPACE, "public"));
            let text = el.text_style.is_some()
                || el.text.is_some()
                || matches!(el.role, "text" | "textbox" | "searchbox");
            let redact = hidden || (text && options.text && !unmasked);
            filter_text |= hidden;
            if redact && let Some(style) = &el.text_style {
                // Secure text deliberately omits its measured size. A glyph
                // outside a narrow box can be wholly inside an unrelated
                // public label. Rune has no per-glyph owner in this stream.
                // For unknown widths, don't release other text in this band.
                let [x, y, w, h] = el.rect;
                let [left, top, right, bottom] = el.inset;
                match el.text_size {
                    None => {
                        let dy = (style.line_height * el.scale + top + bottom - h).max(0.);
                        overflow.push(Bounds::new(
                            [0., y - dy, rt.viewport().0, h + 2. * dy],
                            scale,
                        )?);
                    }
                    Some([tw, th]) => {
                        let dx = (tw * el.scale + left + right - w).max(0.);
                        let dy = (th * el.scale + top + bottom - h).max(0.);
                        if dx > 0. || dy > 0. {
                            overflow.push(Bounds::new(
                                [x - dx, y - dy, w + 2. * dx, h + 2. * dy],
                                scale,
                            )?);
                        }
                    }
                }
            }
            let Some(rect) = bounds.pixels(size) else {
                continue;
            };
            // ElementInfo has no image handle. Only release an image when
            // every element with these exact bounds agrees it is public.
            *image_boxes.entry(rect).or_insert(true) &=
                !text && !hidden && (unmasked || !options.images);
            if redact {
                let padding = (3. * el.blur * scale).ceil();
                if !padding.is_finite() || padding < 0. {
                    return Err(FrameUnavailable::InvalidLayout);
                }
                masks.push(bounds.grow(padding).pixels(size).unwrap_or(rect));
                if options.pointer && hidden {
                    input.suppress_pointer.push(rect);
                }
            } else if text {
                public_text.push(bounds);
                if options.keyboard && el.focused && bounds.in_window(size) {
                    field = public_field(rt, el, &elements, rect);
                }
            }
        }
        public_text.retain(|area| !overflow.iter().any(|blocked| area.overlaps(*blocked)));
        Ok(Self {
            masks,
            filter_text,
            public_text,
            private_overflow: overflow,
            image_boxes,
            input,
            field,
        })
    }

    // Only hand text to the encoder if the final mask plan still permits the
    // whole field. This includes fixed masks and masks added by GPU filters.
    fn stage(
        self,
        analytics: &Analytics,
        acquired: std::ops::RangeInclusive<u64>,
        options: Options,
    ) -> Vec<[u32; 4]> {
        if let Some(state) = &analytics.replay_state
            && (options.pointer || options.keyboard)
        {
            let field = self.field.filter(|field| {
                let [x, y, r, b] = field.rect;
                !self
                    .masks
                    .iter()
                    .any(|&[l, t, u, v]| x < u && y < v && l < r && t < b)
                    && !self
                        .private_overflow
                        .iter()
                        .any(|block| block.overlaps(Bounds(field.rect.map(|v| v as f32))))
            });
            state.stage(analytics, acquired, self.input, options, field);
        }
        self.masks
    }

    fn sanitize(
        &mut self,
        draws: &[Instance],
        options: Options,
    ) -> Result<Vec<Instance>, FrameUnavailable> {
        let mut safe = Vec::with_capacity(draws.len());
        let mut last_label: Option<Bounds> = None;
        // Bound extra paint to 2 MiB even with many frosted overlays.
        let mut remaining = 2 * 1024 * 1024 / size_of::<Instance>();
        for draw in draws {
            let kind = draw.kind().ok_or(FrameUnavailable::InvalidLayout)?;
            // A rotated layer draws its contents in a different coordinate
            // system. Never interpret layer-local geometry as window bounds.
            if kind == Kind::Layer && (draw.border[1] != 0. || draw.is_affine_layer()) {
                return Err(FrameUnavailable::InvalidLayout);
            }
            if kind == Kind::BackdropBlur {
                remaining = remaining
                    .checked_sub(self.masks.len())
                    .ok_or(FrameUnavailable::InvalidLayout)?;
                safe.extend(self.masks.iter().map(mask_draw));
            }
            // Remove private ink before rasterization. This covers glyph
            // overhang, transient text, emoji and unlabelled El::pixels.
            if kind == Kind::Glyph && self.filter_text {
                let bounds = Bounds::new(draw.rect, 1.)?;
                if !last_label.is_some_and(|area| area.contains_glyph(bounds)) {
                    let Some(area) = self
                        .public_text
                        .iter()
                        .find(|area| area.contains_glyph(bounds))
                    else {
                        continue;
                    };
                    last_label = Some(*area);
                }
            }
            if kind == Kind::Image {
                let bounds = Bounds::new(draw.rect, 1.)?;
                let Some(rect) = bounds.pixels(self.input.size) else {
                    continue;
                };
                match self.image_boxes.get(&rect) {
                    Some(true) => (),
                    // Color emoji and gradient glyphs also use the image
                    // atlas. Drop their ink without leaving a black rectangle
                    // per letter, even when regular images are allowed.
                    None if self
                        .private_overflow
                        .iter()
                        .any(|area| area.overlaps(bounds)) =>
                    {
                        continue;
                    }
                    _ if options.images => {
                        self.masks.push(rect);
                        continue;
                    }
                    _ => (),
                }
            }
            safe.push(*draw);
        }
        Ok(safe)
    }
}
