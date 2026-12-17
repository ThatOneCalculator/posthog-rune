//! Native version of PostHog's Early Access site app, including the
//! documented Coming soon tab for concept-stage features.
use super::{EarlyAccessCatalog, EarlyAccessFeature, EarlyAccessStage, Host, State};
use crate::remote::ImageLoader;
use crate::stateful::CaptureOutcome;
use crate::{Analytics, PostHogElExt, PostHogState};
use rune::image::Image;
use rune::{Color, Cursor, Cx, El, Icon, ScrollSpec, TextStyle, col, el, icon, row, text};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Clone, Default)]
pub(super) struct Panel {
    ticket: Uuid,
    concepts: bool,
    failure: Option<String>,
    images: Arc<HashMap<String, Option<Image>>>,
    loading: bool,
}

impl Panel {
    fn includes(&self, feature: &EarlyAccessFeature) -> bool {
        self.concepts == (feature.stage == EarlyAccessStage::Concept)
    }
}

impl State {
    fn catalog(&self) -> &EarlyAccessCatalog {
        self.cached(&EarlyAccessStage::PANEL)
            .unwrap_or(&EarlyAccessCatalog::Loading)
    }

    fn next_image(&self) -> Option<&str> {
        let panel = self.panel.as_ref()?;
        let EarlyAccessCatalog::Ready(items) = self.catalog() else {
            return None;
        };
        items
            .iter()
            .filter(|f| panel.includes(f))
            .filter_map(|f| f.image_url.as_deref())
            .find(|src| !panel.images.contains_key(*src))
    }
}

impl Host {
    // Use one worker per presentation. Recheck the visible tab after each
    // download. Closing or reopening the panel invalidates late results.
    pub(super) fn load_images(self: &Arc<Self>, state: &mut State) {
        let Some(base) = self.endpoint.clone() else {
            return;
        };
        if state.next_image().is_none() {
            return;
        }
        let Some(panel) = &mut state.panel else {
            return;
        };
        if panel.loading {
            return;
        }
        let ticket = panel.ticket;
        let weak = Arc::downgrade(self);
        let timeout = self.timeout;
        let used = panel
            .images
            .values()
            .flatten()
            .map(Image::decoded_bytes)
            .sum();
        panel.loading = std::thread::Builder::new()
            .name("posthog-rune-preview-images".into())
            .spawn(move || {
                let mut loader = ImageLoader::new(base, timeout, used);
                while let Some(host) = weak.upgrade() {
                    let mut state = host.lock();
                    if state.panel.as_ref().is_none_or(|p| p.ticket != ticket) {
                        return;
                    }
                    let Some(src) = state.next_image().map(str::to_owned) else {
                        state.panel.as_mut().unwrap().loading = false;
                        drop(state);
                        (host.notify)(false);
                        return;
                    };
                    drop(state);
                    drop(host);
                    let image = loader.load(&src);
                    let Some(host) = weak.upgrade() else { return };
                    let mut state = host.lock();
                    let Some(panel) = state.panel.as_mut().filter(|p| p.ticket == ticket) else {
                        return;
                    };
                    Arc::make_mut(&mut panel.images).insert(src, image);
                    drop(state);
                    (host.notify)(false);
                }
            })
            .is_ok();
    }
}

impl Analytics {
    /// Open the mounted native panel and refresh its catalog. Returns false
    /// when disabled or already shown. Mount it once with
    /// [`PostHogElExt::with_early_access_features`] on the main window.
    pub fn show_early_access_features(&self) -> bool {
        let Some(host) = &self.early_access else {
            return false;
        };
        if self.is_opt_out() {
            return false;
        }
        let mut state = host.lock();
        if state.closed || state.panel.is_some() {
            return false;
        }
        state.panel = Some(Panel {
            ticket: Uuid::new_v4(),
            ..Panel::default()
        });
        drop(state);
        self.reload_early_access_features();
        (host.notify)(false);
        true
    }

    /// Close the panel, releasing its images and retaining the project catalog.
    pub fn hide_early_access_features(&self) {
        if let Some(host) = &self.early_access
            && host.lock().panel.take().is_some()
        {
            (host.notify)(false);
        }
    }

    /// Whether the native panel is open, including while loading.
    pub fn early_access_features_visible(&self) -> bool {
        self.early_access
            .as_ref()
            .is_some_and(|host| host.lock().panel.is_some())
    }

    /// Whether the open panel is downloading or decoding preview images.
    pub fn early_access_images_loading(&self) -> bool {
        self.early_access
            .as_ref()
            .is_some_and(|h| h.lock().panel.as_ref().is_some_and(|p| p.loading))
    }

    fn select_tab(&self, concepts: bool) {
        let Some(host) = &self.early_access else {
            return;
        };
        let mut state = host.lock();
        if let Some(panel) = state.panel.as_mut() {
            panel.concepts = concepts;
            host.load_images(&mut state);
        }
    }

    fn toggle(&self, ticket: Uuid, key: &str, next: bool) {
        let Some(host) = &self.early_access else {
            return;
        };
        let state = host.lock();
        let Some(panel) = state.panel.as_ref().filter(|p| p.ticket == ticket) else {
            return;
        };
        let EarlyAccessCatalog::Ready(items) = state.catalog() else {
            return;
        };
        if !items
            .iter()
            .any(|f| panel.includes(f) && f.flag_key.as_deref() == Some(key))
        {
            return;
        }
        drop(state);
        let outcome = self.update_early_access_feature_enrollment(key, next);
        if let Some(panel) = host.lock().panel.as_mut().filter(|p| p.ticket == ticket) {
            panel.failure =
                (!matches!(outcome, CaptureOutcome::Accepted { .. })).then(|| key.to_owned());
        }
    }

    pub(crate) fn early_access_view<S: PostHogState>(&self, cx: &Cx<S>) -> Option<El> {
        let host = self.early_access.as_ref()?;
        let state = host.lock();
        let panel = state.panel.clone()?;
        let catalog = state.catalog().clone();
        drop(state);
        if self.is_opt_out() {
            return None;
        }
        Some(panel.render(cx, self, host.can_enroll, &catalog))
    }
}

const BLUE: &str = "#1d4aff";
const INK: &str = "#151515";
const LINE: &str = "#00000026";
static CLOSE: Icon = Icon::svg(
    "posthog-early-access-close",
    include_str!("../surveys/assets/close.svg"),
);

fn color(hex: &str) -> Color {
    rune::color::hex(hex).unwrap()
}

fn line(label: &str, size: f32, weight: f32, ink: &str) -> El {
    text(label.to_owned())
        .font(TextStyle::new(size, weight).lh((size * 1.4).round()))
        .color(color(ink))
}

fn button(key: impl Into<String>, label: &str) -> El {
    el().key(key.into())
        .role("button")
        .label(label.to_owned())
        .center()
        .focusable(true)
        .press_on_return()
        .cursor(Cursor::Pointer)
        .focus_ring(2., 2., color(BLUE))
}

impl Panel {
    fn render<S: PostHogState>(
        &self,
        cx: &Cx<S>,
        analytics: &Analytics,
        can_enroll: bool,
        catalog: &EarlyAccessCatalog,
    ) -> El {
        let (w, h) = cx.window_size();
        let width = (w - 24.).clamp(1., 640.);
        let height = (h * 0.5).max(360.).min((h - 24.).max(1.));
        let pad = if width < 450. { 14. } else { 30. };
        let title = "Enable beta features";
        let close = |s: &mut S| s.analytics().hide_early_access_features();
        let head = row()
            .w_full()
            .px(pad)
            .py(15.)
            .items_center()
            .justify_between()
            .child(line(title, 16., 700., INK).shrink().wrap())
            .child(
                button("ph-ea-close", "Close early access")
                    .size(30., 30.)
                    .radius(4.)
                    .hover_fill(color("#f4f4f5"))
                    .child(icon(&CLOSE, 14.).color(color(INK)))
                    .on_press(close),
            );
        let tabs = row()
            .w_full()
            .px(pad)
            .gap(20.)
            .role("tablist")
            .label("Feature stages")
            .border_sides([0., 0., 1., 0.], color(LINE))
            .children(
                [
                    (false, "Previews", "ph-ea-previews"),
                    (true, "Coming soon", "ph-ea-coming-soon"),
                ]
                .map(|(concepts, label, key)| {
                    let selected = self.concepts == concepts;
                    let ink = if selected { BLUE } else { "#52525b" };
                    button(key, label)
                        .role("tab")
                        .a11y_selected(selected)
                        .h(38.)
                        .border_sides([0., 0., if selected { 2. } else { 0. }, 0.], color(BLUE))
                        .child(line(label, 14., 600., ink))
                        .on_press(move |s: &mut S| s.analytics().select_tab(concepts))
                }),
            );
        let mut body = col()
            .w_full()
            .key(if self.concepts {
                "ph-ea-concepts"
            } else {
                "ph-ea-list"
            })
            .role("tabpanel")
            .grow(1.)
            .min_h(0.)
            .scroll(ScrollSpec::default());
        let message = |msg: &str| {
            col()
                .w_full()
                .px(pad)
                .pt(24.)
                .gap(12.)
                .items_center()
                .child(line(msg, 14., 400., "#52525b").wrap())
        };
        body = match catalog {
            EarlyAccessCatalog::Ready(items) => {
                let rows = items
                    .iter()
                    .filter(|f| self.includes(f))
                    .enumerate()
                    .map(|(i, f)| self.feature::<S>(analytics, can_enroll, f, i, pad, width));
                if !items.iter().any(|f| self.includes(f)) {
                    body.child(message(if self.concepts {
                        "No upcoming features"
                    } else {
                        "No beta features available"
                    }))
                } else {
                    if !can_enroll {
                        body = body.child(message(
                            "Enrollment is unavailable because person profiles are disabled.",
                        ));
                    }
                    body.children(rows)
                }
            }
            EarlyAccessCatalog::Failed => body.child(
                message("Couldn’t load early access features.").child(
                    button("ph-ea-retry", "Try again")
                        .h(32.)
                        .child(line("Try again", 14., 600., BLUE))
                        .on_press(|s: &mut S| {
                            s.analytics().reload_early_access_features();
                        }),
                ),
            ),
            _ => body.child(message("Loading features…")),
        };
        let card = col()
            .key(format!("ph-ea-{}", self.ticket))
            .role("dialog")
            .label(title)
            .modal(false, close)
            .w(width)
            .h(height)
            .pt(5.)
            .fill(color("#fff"))
            .border(1., color("#f0f0f0"))
            .radius(8.)
            .shadow(4., 24., color("#00000018"))
            .child(head)
            .child(tabs)
            .child(body)
            .raise()
            .ignore_presses();
        #[cfg(feature = "session-replay")]
        let card = card.replay_mask();
        col()
            .pin(Some(0.), Some(0.), Some(0.), Some(0.))
            .center()
            .child(card)
    }

    fn feature<S: PostHogState>(
        &self,
        analytics: &Analytics,
        can_enroll: bool,
        f: &EarlyAccessFeature,
        i: usize,
        pad: f32,
        width: f32,
    ) -> El {
        let compact = width < 425.;
        let mut item = if compact {
            col().gap(12.)
        } else {
            row().gap(20.).items_center()
        };
        item = item
            .key(format!("ph-ea-item-{i}"))
            .w_full()
            .px(pad)
            .py(15.)
            .border_sides([0., 0., 1., 0.], color(LINE));
        if let Some(src) = &f.image_url
            && let Some(Some(image)) = self.images.get(src)
            && let Some([w, h]) = image.intrinsic_size()
        {
            let scale = (88. / w).min(80. / h).min(1.);
            item = item.child(
                el().key(format!("ph-ea-image-{i}"))
                    .role("img")
                    .label(f.name.clone())
                    .pixels(image.pixels())
                    .size(w * scale, h * scale),
            );
        }
        let mut description = col()
            .key(format!("ph-ea-description-{i}"))
            .items_start()
            .min_w(0.);
        description = if compact {
            description.w_full()
        } else {
            description.grow(1.).shrink()
        };
        description = description.child(line(&f.name, 18., 500., INK).w_full().wrap_anywhere());
        if !f.description.is_empty() {
            description = description.child(
                line(&f.description, 14., 400., "#52525b")
                    .w_full()
                    .pt(4.)
                    .wrap_anywhere(),
            );
        }
        if let Some(url) = f.documentation_url.clone() {
            description = description.child(
                button(format!("ph-ea-doc-{i}"), "Documentation")
                    .role("link")
                    .mt(15.)
                    .child(line("Documentation", 14., 400., BLUE))
                    .on_press(move |_: &mut S, tx: &mut rune::Tx| {
                        let _ = tx.open_url(&url);
                    }),
            );
        }
        let Some(key) = f.flag_key.as_ref().filter(|_| can_enroll) else {
            return item.child(description);
        };
        if self.failure.as_ref() == Some(key) {
            description = description.child(
                line(
                    "Couldn’t save this choice. Try again.",
                    13.,
                    500.,
                    "#b91c1c",
                )
                .wrap()
                .pt(8.),
            );
        }
        let enabled = analytics
            .early_access_feature_enrollment(key)
            .unwrap_or_else(|| {
                !self.concepts && analytics.flag(key).is_some_and(|flag| flag.enabled)
            });
        let id = format!("ph-ea-toggle-{i}");
        let control = if self.concepts {
            let label = if enabled {
                "Leave waitlist"
            } else {
                "Join waitlist"
            };
            button(id, &format!("{label} for {}", f.name))
                .radius(6.)
                .px(12.)
                .h(34.)
                .border(1., color(if enabled { LINE } else { BLUE }))
                .fill(color(if enabled { "#fff" } else { BLUE }))
                .child(line(label, 14., 500., if enabled { INK } else { "#fff" }))
        } else {
            button(id, &f.name)
                .role("switch")
                .checked(enabled)
                .size(50., 32.)
                .child(el().size(30., 10.).radius(5.).fill(color(LINE)))
                .child(
                    el().pin(Some(if enabled { 26. } else { 0. }), Some(4.), None, None)
                        .size(24., 24.)
                        .radius(12.)
                        .border(2., color(LINE))
                        .fill(color(if enabled { BLUE } else { "#fff" })),
                )
        };
        let ticket = self.ticket;
        let key = key.clone();
        item.child(description)
            .child(control.on_press(move |s: &mut S| {
                s.analytics().toggle(ticket, &key, !enabled);
            }))
    }
}
