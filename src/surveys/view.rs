//! Native counterpart of posthog-js 1.462.0's SurveyPopup, QuestionTypes,
//! BottomSection and ConfirmationMessage. Measurements are CSS pixels in
//! the reference, logical points here. See assets/ for attribution.
use super::definition::{Kind, Question};
use super::form::{Action, Form, Key, Page};
use super::style::{Style, label};
use crate::{PostHogElExt, PostHogState};
use rune::{
    Align, Color, Cursor, Cx, El, Icon, InputBudget, ScrollSpec, TextStyle, Tx, col, el, icon, row,
    text, text_input,
};
use serde_json::Value;

macro_rules! asset {
    ($name:literal) => {{
        static ICON: Icon = Icon::svg(
            concat!("posthog-survey-", $name),
            include_str!(concat!("assets/", $name, ".svg")),
        );
        &ICON
    }};
}

fn line(s: &str, size: f32, weight: f32, height: f32, color: Color) -> El {
    text(s.to_owned())
        .font(TextStyle::new(size, weight).lh(height))
        .color(color)
}

fn control<S: PostHogState>(key: Key, action: Action) -> impl Fn(&mut S, &mut Tx) {
    move |s, tx| s.analytics().survey_action(key, action, tx)
}

pub(super) fn render<S: PostHogState>(cx: &Cx<S>, form: &Form) -> El {
    let a = &form.survey.appearance;
    let style = Style::new(a);
    let (w, h) = cx.window_size();
    let width = style.width.min((0.85 * w).max(300.)).min((w - 40.).max(1.));
    let inset = 30f32.min(((w - width) / 2.).max(0.));
    let card = Card {
        form,
        content_width: (width - style.padding[1] - style.padding[3] - 2.).max(1.),
        style,
        a,
        key: form.key(),
        compact: w <= 768.,
    };
    // Keep the close button outside the scrolling viewport. Only the
    // card should catch presses, not the rest of the window.
    let pos = label(&a["position"], "right");
    let top = pos.starts_with("top_");
    let middle = pos.starts_with("middle_");
    let mut overlay = col().pin(Some(0.), Some(0.), Some(0.), Some(0.)).px(inset);
    overlay = if pos.ends_with("left") {
        overlay.items_start()
    } else if pos.ends_with("center") {
        overlay.items_center()
    } else {
        overlay.items_end()
    };
    overlay = if top {
        overlay.pt(30.).justify_start()
    } else if middle {
        overlay.justify_center()
    } else {
        overlay.justify_end()
    };
    overlay.child(card.render::<S>(width, (h - 40.).max(1.), !top && !middle))
}

struct Card<'a> {
    form: &'a Form,
    style: Style,
    a: &'a Value,
    key: Key,
    content_width: f32,
    compact: bool,
}

impl Card<'_> {
    fn button(&self, key: impl Into<String>, title: &str) -> El {
        el().key(key.into())
            .role("button")
            .label(title.to_owned())
            .focusable(true)
            .press_on_return()
            .cursor(Cursor::Pointer)
            .center()
            .focus_ring(2., 2., self.style.outline)
    }

    fn render<S: PostHogState>(&self, width: f32, max_h: f32, docked: bool) -> El {
        let c = &self.style;
        let r = c.radius;
        let [top, right, bottom, left] = c.padding;
        let mut body = col()
            .key("ph-survey-content")
            .w_full()
            .pl(left + 1.)
            .pr(right + 1.)
            .pt(top + 1.)
            .pb(if docked { bottom } else { bottom + 1. })
            .max_h(max_h)
            .scroll(ScrollSpec::default());
        body = match self.form.page {
            Page::Question(i) => {
                let q = &self.form.survey.questions[i];
                body.gap(16.)
                    .child(self.question::<S>(q))
                    .child(self.footer::<S>(Some(q)))
            }
            Page::Intro | Page::Thanks => {
                let (heading, description) = if self.form.page == Page::Thanks {
                    (
                        label(&self.a["thankYouMessageHeader"], "Thank you!"),
                        &self.a["thankYouMessageDescription"],
                    )
                } else {
                    (
                        label(&self.a["introScreenHeader"], ""),
                        &self.a["introScreenDescription"],
                    )
                };
                let mut heading_box = col().w_full().gap(8.);
                if !heading.is_empty() {
                    heading_box = heading_box.child(
                        line(heading, 18.72, 700., 22., c.text)
                            .wrap()
                            .w_full()
                            .align(Align::Center),
                    );
                }
                if let Some(d) = description.as_str().filter(|s| !s.is_empty()) {
                    heading_box = heading_box.child(
                        line(d, 14., 400., 16., c.text.alpha(0.8))
                            .wrap()
                            .w_full()
                            .align(Align::Center),
                    );
                }
                body.gap(24.)
                    .child(heading_box)
                    .child(self.footer::<S>(None))
            }
        };
        let b = if docked { 0. } else { r };
        let mut card = col()
            .key(format!("ph-survey-{}", self.form.ticket))
            .role("dialog")
            .directional_focus()
            .label(self.form.survey.name.clone())
            .w(width)
            .fill(c.bg)
            .corners([r, r, b, b])
            .border_sides([1., 1., if docked { 0. } else { 1. }, 1.], c.border)
            .shadow(4., 12., rune::color::hex("#00000026").unwrap())
            .on_mount(control::<S>(self.key, Action::Mount))
            .on_press(|_: &mut S| {})
            .child(body)
            .raise()
            .ignore_presses();
        if self.a["hideCancelButton"] != true {
            card = card.on_escape(control::<S>(self.key, Action::Close)).child(
                self.button("ph-survey-close", "Close survey")
                    .pin(None, Some(-18.), Some(-18.), None)
                    .size(38., 38.)
                    .radius(19.)
                    .fill(rune::color::hex("#fff").unwrap())
                    .border(1., c.border)
                    .hover_scale(1.1)
                    .child(icon(asset!("close"), 12.).color(c.input_text))
                    .on_press_tx(control::<S>(self.key, Action::Close)),
            );
        }
        #[cfg(feature = "session-replay")]
        let card = card.replay_mask();
        card
    }

    fn question<S: PostHogState>(&self, q: &Question) -> El {
        let c = &self.style;
        let mut header = col()
            .w_full()
            .gap(4.)
            .child(line(&q.question, 14., 500., 16., c.text).wrap().w_full());
        if let Some(d) = q.description.as_ref().filter(|d| !d.is_empty()) {
            header = header.child(line(d, 13., 400., 15., c.text.alpha(0.8)).wrap().w_full());
        }
        if matches!(q.kind, Kind::Open { .. }) {
            header = header.py(1.);
        }
        let question = col().w_full().gap(8.).child(header);
        let field = match &q.kind {
            Kind::Rating {
                scale,
                display,
                lower_bound_label,
                upper_bound_label,
            } => self.ratings::<S>(
                *scale,
                display == "emoji",
                lower_bound_label.as_deref(),
                upper_bound_label.as_deref(),
            ),
            Kind::SingleChoice {
                choices,
                has_open_choice,
            }
            | Kind::MultipleChoice {
                choices,
                has_open_choice,
            } => self.choices::<S>(
                choices,
                *has_open_choice,
                matches!(q.kind, Kind::SingleChoice { .. }),
            ),
            Kind::Open { placeholder } => self.input::<S>(
                &q.question,
                placeholder
                    .as_deref()
                    .unwrap_or_else(|| label(&self.a["placeholder"], "")),
                false,
            ),
            Kind::Link { .. } => return question,
        };
        let (min, max) = q.lengths();
        let field = if let Some(n) = max {
            field.input_budget(InputBudget::utf16_user(n))
        } else {
            field
        };
        let question = question.child(field);
        let hint = match (min, max) {
            (1, None) => return question,
            (1, Some(1)) => "Maximum 1 character".into(),
            (1, Some(n)) => format!("Maximum {n} characters"),
            (n, None) => format!("Enter at least {n} characters"),
            (a, Some(b)) => format!("Enter {a}-{b} characters"),
        };
        question.child(line(&hint, 12., 400., 14., c.text.alpha(0.7)).pt(4.).wrap())
    }

    fn ratings<S: PostHogState>(
        &self,
        scale: u8,
        emoji: bool,
        low: Option<&str>,
        high: Option<&str>,
    ) -> El {
        let c = &self.style;
        let mut options = row().w_full().role("radiogroup");
        if emoji {
            options = if scale == 2 {
                options.justify_around()
            } else {
                options.justify_between()
            };
        } else {
            options = options
                .h(33.)
                .padding(1.)
                .fill(c.rating)
                .radius(6.)
                .border(1., c.border);
        }
        let first = u8::from(scale != 10);
        for value in first..=scale {
            let on = self.form.draft.rating == Some(value);
            let mut option = self
                .button(format!("ph-survey-rating-{value}"), &value.to_string())
                .role("radio")
                .checked(on)
                .on_press_tx(control::<S>(self.key, Action::Rate(value)));
            if emoji {
                let (image, title) = face(scale, value);
                let size = 48f32.min(self.content_width / scale as f32);
                option = option
                    .label(title)
                    .size(size, size + 4.)
                    .pb(4.)
                    .hover_scale(1.15)
                    .hover_group()
                    .child(
                        icon(image, size)
                            .color(c.text)
                            .group_opacity(if on { 1. } else { 0.5 }, 1.),
                    );
            } else {
                let bg = if on { c.selected } else { c.rating };
                let fg = if on { c.selected_text } else { c.input_text };
                let l = if value == first { 5. } else { 0. };
                let r = if value == scale { 5. } else { 0. };
                option = option
                    .grow(1.)
                    .min_w(0.)
                    .h_full()
                    .corners([l, r, r, l])
                    .fill(bg)
                    .child(line(&value.to_string(), 13.333, 700., 15., fg));
                if !on {
                    option = option.hover_fill(c.rating.mix(c.selected, 0.14));
                }
                if value < scale {
                    option = option.child(
                        el().pin(None, Some(0.), Some(0.), Some(0.))
                            .w(1.)
                            .fill(c.border),
                    );
                }
            }
            options = options.child(option);
        }
        let mut section = col().w_full().child(options);
        if low.is_some_and(|s| !s.is_empty()) || high.is_some_and(|s| !s.is_empty()) {
            let ink = c.text.alpha(0.7);
            section = section.child(
                row()
                    .w_full()
                    .justify_between()
                    .child(
                        line(low.unwrap_or(""), 11., 400., 12., ink)
                            .max_w(self.content_width * 0.5)
                            .wrap(),
                    )
                    .child(
                        line(high.unwrap_or(""), 11., 400., 12., ink)
                            .max_w(self.content_width * 0.5)
                            .wrap()
                            .align(Align::End),
                    ),
            );
        }
        section
    }

    fn choices<S: PostHogState>(&self, choices: &[String], open: bool, single: bool) -> El {
        let c = &self.style;
        let mut list = col()
            .w_full()
            .py(1.)
            .gap(8.)
            .max_h(256.)
            .scroll(ScrollSpec::default())
            .role(if single { "radiogroup" } else { "group" });
        for (i, choice) in choices.iter().enumerate() {
            let checked = self.form.draft.choices.contains(&i);
            let other = open && i + 1 == choices.len();
            let mut mark = el()
                .size(16., 16.)
                .radius(if single { 8. } else { 3. })
                .center();
            mark = if checked {
                let check = if single {
                    el().size(6., 6.).radius(3.).fill(c.selected_text)
                } else {
                    icon(&CHECK, 10.).color(c.selected_text)
                };
                mark.fill(c.selected).child(check)
            } else {
                mark.border(1., c.border)
            };
            let title = if other {
                format!("{choice}:")
            } else {
                choice.clone()
            };
            let mut option = col()
                .key(format!("ph-survey-choice-{i}"))
                .label(choice.clone())
                .role(if single { "radio" } else { "checkbox" })
                .checked(checked)
                .focusable(true)
                .press_on_return()
                .cursor(Cursor::Pointer)
                .w_full()
                .padding(11.)
                .gap(8.)
                .radius(4.)
                .fill(c.input)
                .border(1., if checked { c.selected } else { c.border })
                .hover_border(if checked { c.selected } else { c.subtle })
                .focus_ring(2., 2., c.outline)
                .on_press_tx(control::<S>(self.key, Action::Choose(i)))
                .child(
                    row().w_full().gap(8.).items_center().child(mark).child(
                        line(
                            &title,
                            13.,
                            if checked { 700. } else { 400. },
                            15.,
                            c.input_text,
                        )
                        .grow(1.)
                        .min_w(0.)
                        .wrap(),
                    ),
                );
            if other {
                option = option.child(self.input::<S>(choice, "", true));
            }
            list = list.child(option);
        }
        list
    }

    fn input<S: PostHogState>(&self, title: &str, placeholder: &str, other: bool) -> El {
        let c = &self.style;
        let key = self.key;
        // The JS SDK uses the browser's input font above 768 CSS pixels
        // and switches to 1rem on narrower screens.
        let (size, height) = if self.compact {
            (16., 18.)
        } else {
            (13.333, 15.)
        };
        let input = text_input(&self.form.draft.edit, TextStyle::new(size, 400.).lh(height))
            .key("ph-survey-input")
            .label(title.to_owned())
            .w_full()
            .padding(11.)
            .radius(4.)
            .border(1., c.border)
            .hover_border(c.selected)
            .focus_border(c.selected)
            .focus_ring(2., 2., c.outline)
            .fill(c.input)
            .color(c.input_text)
            .placeholder(placeholder.to_owned(), c.input_text.alpha(0.5))
            .on_edit_opt(move |s: &mut S| s.analytics().survey_edit(key))
            .on_input_change(move |s: &mut S, _| s.analytics().survey_input_changed(key));
        if other {
            input
                .h(22. + height)
                .single_line()
                .on_input_key(move |s: &mut S, ev, tx| {
                    if ev.key != rune::Key::Escape {
                        return false;
                    }
                    s.analytics().survey_action(key, Action::ClearOther, tx);
                    true
                })
                .on_submit(control::<S>(key, Action::Submit))
        } else {
            let input = if self.a["disableAutofocus"] == true {
                input
            } else {
                input.on_mount(|_: &mut S, tx| tx.focus("ph-survey-input", false))
            };
            input
                .h(22. + 4. * height)
                .wrap()
                .return_inserts_newline(true)
                .on_submit(control::<S>(key, Action::Submit))
        }
    }

    fn footer<S: PostHogState>(&self, q: Option<&Question>) -> El {
        let c = &self.style;
        let a = self.a;
        let mut footer = col().w_full().gap(8.);
        let (title, action) = match self.form.page {
            Page::Intro => (
                label(&a["introScreenButtonText"], "Get started"),
                Action::Submit,
            ),
            Page::Thanks => (
                label(&a["thankYouMessageCloseButtonText"], "Close"),
                Action::Close,
            ),
            Page::Question(_) => (
                q.and_then(|q| q.button_text.as_deref())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| label(&a["submitButtonText"], "Submit")),
                Action::Submit,
            ),
        };
        let back = q.is_some() && self.form.can_back();
        let mut buttons = row().w_full().gap(8.);
        if back {
            let back_title = label(&a["backButtonText"], "Back");
            buttons = buttons.child(
                self.button("ph-survey-back", back_title)
                    .h(41.)
                    .px(17.)
                    .border(1., c.border)
                    .radius(6.)
                    .hover_scale(1.02)
                    .press_scale(0.98)
                    .child(line(back_title, 13.333, 600., 15., c.text))
                    .on_press_tx(control::<S>(self.key, Action::Back)),
            );
        }
        if !q.is_some_and(Question::instant) {
            let mut submit = self
                .button("ph-survey-submit", title)
                .grow(1.)
                .min_w(0.)
                .min_h(if back { 41. } else { 39. })
                .py(12.)
                .px(12.)
                .radius(6.)
                .fill(c.submit)
                .shadow(2., 0., rune::color::hex("#0000000b").unwrap())
                .child(
                    line(title, 13.333, 700., 15., c.submit_text)
                        .wrap()
                        .align(Align::Center),
                );
            if q.is_some_and(|q| !self.form.draft.can_submit(q)) {
                submit = submit
                    .disabled(true)
                    .focusable(false)
                    .cursor(Cursor::NotAllowed)
                    .layer_opacity(c.disabled);
            } else {
                submit = submit
                    .hover_scale(1.02)
                    .press_scale(0.98)
                    .on_press_tx(control::<S>(self.key, action));
            }
            buttons = buttons.child(submit);
        }
        if back || !q.is_some_and(Question::instant) {
            footer = footer.child(buttons);
        }
        if q.is_some_and(|q| q.optional) {
            let skip = label(&a["skipButtonText"], "Skip");
            footer = footer.child(
                self.button("ph-survey-skip", skip)
                    .w_full()
                    .h(24.)
                    .child(
                        line(skip, 14., 400., 16., c.text)
                            .border_sides([0., 0., 1., 0.], c.text)
                            .opacity(0.7),
                    )
                    .on_press_tx(control::<S>(self.key, Action::Skip)),
            );
        }
        if a["whiteLabel"] != true {
            let mut logo = icon(asset!("posthog"), 80.)
                .absolute(0., -33.)
                .color(c.text);
            if c.text.r > 0.5 {
                logo = logo.icon_one_color();
            }
            footer = footer.child(
                row()
                    .key("ph-survey-brand")
                    .role("link")
                    .label("Survey by PostHog")
                    .focusable(true)
                    .press_on_return()
                    .cursor(Cursor::Pointer)
                    .w_full()
                    .h(14.)
                    .gap(4.)
                    .center()
                    .hover_group()
                    .child(line("Survey by", 11., 500., 12., c.text).group_opacity(0.6, 1.))
                    .child(el().size(80., 14.).child(logo).group_opacity(0.6, 1.))
                    .on_press_tx(|_: &mut S, tx| {
                        let _ = tx.open_url("https://posthog.com/surveys?utm_source=survey-footer");
                    }),
            );
        }
        footer
    }
}

static CHECK: Icon = Icon::svg(
    "posthog-survey-check",
    r#"<svg viewBox="0 0 12 12"><path fill="none" stroke="currentColor" stroke-width="2" d="M1 6L4.5 9.5L11 2.5"/></svg>"#,
);

fn face(scale: u8, value: u8) -> (&'static Icon, &'static str) {
    match (scale, value) {
        (2, 1) => (asset!("thumbs-up"), "Thumbs up"),
        (2, 2) => (asset!("thumbs-down"), "Thumbs down"),
        (5, 1) => (asset!("very-dissatisfied"), "Very dissatisfied"),
        (3, 1) | (5, 2) => (asset!("dissatisfied"), "Dissatisfied"),
        (3, 2) | (5, 3) => (asset!("neutral"), "Neutral"),
        (3, 3) | (5, 4) => (asset!("satisfied"), "Satisfied"),
        _ => (asset!("very-satisfied"), "Very satisfied"),
    }
}
