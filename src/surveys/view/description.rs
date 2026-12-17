use super::Card;
use crate::PostHogState;
use crate::surveys::markup::{Block, Kind, Length, Line, Picture};
use rune::{Align, Color, Cursor, El, Link, Span, TextStyle, col, color, el, rich, text};
use rune_kit::{Markdown, MarkdownStyle};
use std::ops::Range;
use std::sync::Arc;

impl Card<'_> {
    pub(super) fn description<S: PostHogState>(&self, center: bool) -> Option<El> {
        let ink = self.style.text.alpha(0.8);
        let size = if center { 14. } else { 13. };
        let font = self.style.font(size, 400., size + 2.);
        let mut blocks = self
            .form
            .description()
            .0
            .iter()
            .enumerate()
            .filter_map(|(i, block)| {
                let node = match block {
                    Block::Text(line) => render_line::<S>(line, font, ink, center),
                    Block::Rule => el().w_full().h(1.).fill(self.style.border),
                    Block::Image(p) => {
                        let result = self.form.images.get(&p.src)?;
                        if let Some(image) = result {
                            let [w, h] = image.intrinsic_size()?;
                            let width = p.display_width(self.content_width, w, h);
                            let mut img = el()
                                .pixels(image.pixels())
                                .opacity(0.8)
                                .size(width, width * h / w)
                                .role("img")
                                .label(p.alt.clone());
                            if let Some(url) = p.link.clone() {
                                img = img
                                    .role("link")
                                    .cursor(Cursor::Pointer)
                                    .focusable(true)
                                    .press_on_return()
                                    .on_press(move |_: &mut S, tx: &mut rune::Tx| {
                                        let _ = tx.open_url(&url);
                                    });
                            }
                            if center { img.self_center() } else { img }
                        } else if !p.alt.is_empty() {
                            let alt = text(p.alt.clone())
                                .font(font)
                                .color(ink)
                                .wrap_anywhere()
                                .w_full();
                            if center {
                                alt.align(Align::Center)
                            } else {
                                alt
                            }
                        } else {
                            return None;
                        }
                    }
                };
                Some(node.key(format!("ph-survey-description-{i}")))
            });
        let first = blocks.next()?;
        match blocks.next() {
            None => Some(first),
            Some(second) => Some(
                col()
                    .w_full()
                    .gap(3.)
                    .child(first)
                    .child(second)
                    .children(blocks),
            ),
        }
    }
}

impl Picture {
    fn display_width(&self, available: f32, w: f32, h: f32) -> f32 {
        let width = match self.width {
            Some(Length::Pixels(width)) => width,
            Some(Length::Percent(percent)) => available * percent / 100.,
            None => self.height.map_or(w, |height| height * w / h),
        };
        width.min(available).max(1.)
    }
}

fn render_line<S: PostHogState>(line: &Line, font: TextStyle, ink: Color, center: bool) -> El {
    if let Some(source) = structural_markdown(line) {
        let style = MarkdownStyle::neutral(ink.r > 0.5)
            .text(ink)
            .body_font(font)
            .paragraph_margin(0., 0.)
            .code_block_text(ink)
            .code_block_padding(6., 4.)
            .code_margin(0., 0.)
            .list(18., 4.);
        return Markdown::new(source)
            .autolink(false)
            .hard_breaks(true)
            .wrap_code(true)
            .wrap_anywhere(true)
            .render(&style)
            .w_full();
    }

    // Inline HTML can combine several decorations on the same bytes.
    // Underlining is an independent style, including on non-link text.
    let prefix = match line.kind {
        Kind::Item(None) => "• ".to_owned(),
        Kind::Item(Some(n)) => format!("{n}. "),
        Kind::Quote => "│ ".to_owned(),
        _ => String::new(),
    };
    let font = if let Kind::Heading(level) = line.kind {
        let size = font.size * [2., 1.5, 1.17, 1., 0.83, 0.67][usize::from(level - 1)];
        TextStyle {
            size,
            weight: 700.,
            line_height: size * 1.2,
            ..font
        }
    } else {
        font
    };
    let mut spans = Vec::new();
    let mut strikes = Vec::new();
    let mut links: Vec<(Range<usize>, &Arc<str>)> = Vec::new();
    let accent = color::hex(if ink.r > 0.5 { "#93c5fd" } else { "#1d4ed8" }).unwrap();
    for (range, f) in &line.runs {
        let start = prefix.len() + range.start;
        let end = prefix.len() + range.end;
        let mut span = Span::new(start, end);
        if f.bold {
            span = span.bold();
        }
        if f.italic {
            span = span.italic();
        }
        if f.code {
            span = span.mono().bg(ink.alpha(0.08), 1.);
        }
        if f.mark {
            span = span.bg(color::hex("#facc1577").unwrap(), 0.);
        }
        if f.strike {
            strikes.push((start, end, None));
        }
        if let Some(href) = &f.link {
            // One Tab stop per anchor, even when styles change inside it.
            if let Some((range, previous)) = links.last_mut()
                && Arc::ptr_eq(previous, href)
            {
                range.end = end;
            } else {
                links.push((start..end, href));
            }
            span = span.color(accent).underline(accent);
        } else if f.underline {
            span = span.underline(ink);
        }
        spans.push(span);
    }
    let mut node = rich(prefix + &line.text, spans)
        .strikes(strikes)
        .font(font)
        .color(ink)
        .wrap_anywhere()
        .w_full();
    if !links.is_empty() {
        for (range, url) in links {
            node = node.link(Link::new(range, url.to_string()));
        }
        node = node.on_link(|_: &mut S, url, tx| {
            let _ = tx.open_url(url);
        });
    }
    if center {
        node.align(Align::Center)
    } else {
        node
    }
}

// Only emit syntax we construct. Escaped literal punctuation cannot turn
// a survey's text into an extra link, image or nested Markdown directive.
fn structural_markdown(line: &Line) -> Option<String> {
    if !line.runs.is_empty() {
        return None;
    }
    let mut source = match line.kind {
        Kind::Pre => {
            let longest = line
                .text
                .split(|c| c != '~')
                .map(str::len)
                .max()
                .unwrap_or(0);
            let fence = "~".repeat(3.max(longest + 1));
            return Some(format!("{fence}\n{}\n{fence}", line.text));
        }
        Kind::Item(None) => "- ".into(),
        Kind::Item(Some(n)) => format!("{n}. "),
        Kind::Quote => "> ".into(),
        _ => return None,
    };
    for c in line.text.chars() {
        if c.is_ascii_punctuation() {
            source.push('\\');
        }
        source.push(c);
    }
    Some(source)
}
