//! Project PostHog HTML onto inert text runs, blocks and image references.
//! No DOM, script execution, HTML pass-through or parsing user text as Markdown.
use super::web_url;
use html5ever::tokenizer::states::{Rawtext, ScriptData};
use html5ever::tokenizer::{
    BufferQueue, EndTag, StartTag, Tag, Token, TokenSink, TokenSinkResult, Tokenizer,
};
use std::cell::RefCell;
use std::ops::Range;
use std::sync::Arc;
use url::Url;

#[derive(Default)]
pub(super) struct Description(pub Vec<Block>);

pub(super) enum Block {
    Text(Line),
    Image(Picture),
    Rule,
}

pub(super) struct Picture {
    pub src: Arc<str>,
    pub alt: String,
    pub width: Option<Length>,
    pub height: Option<f32>,
    pub link: Option<Arc<str>>,
}

#[derive(Clone, Copy)]
pub(super) enum Length {
    Pixels(f32),
    Percent(f32),
}

impl Length {
    fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        let number = |s: &str| s.parse::<f32>().ok().filter(|n| n.is_finite() && *n > 0.);
        if let Some(n) = s.strip_suffix('%') {
            Some(Self::Percent(number(n)?))
        } else {
            Some(Self::Pixels(number(s.strip_suffix("px").unwrap_or(s))?))
        }
    }
}

#[derive(Default)]
pub(super) struct Line {
    pub text: String,
    pub runs: Vec<(Range<usize>, Format)>,
    pub kind: Kind,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    #[default]
    Paragraph,
    Heading(u8),
    Item(Option<u32>),
    Quote,
    Pre,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Format {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub code: bool,
    pub mark: bool,
    pub link: Option<Arc<str>>,
}

impl Description {
    pub fn parse(content: Option<&str>, content_type: Option<&str>) -> Self {
        let Some(content) = content.filter(|s| !s.is_empty()) else {
            return Self::default();
        };
        // Legacy definitions with no content type are HTML in posthog-js.
        if content_type == Some("text") || !content.contains(['<', '&']) {
            return Self(vec![Block::Text(Line {
                text: content.to_owned(),
                ..Line::default()
            })]);
        }
        let input = BufferQueue::default();
        input.push_back(content.into());
        let tokenizer = Tokenizer::new(Sink::default(), Default::default());
        let _ = tokenizer.feed(&input);
        tokenizer.end();
        let mut parser = tokenizer.sink.0.into_inner();
        parser.flush();
        Self(parser.blocks)
    }

    pub fn images(&self) -> impl Iterator<Item = &Arc<str>> {
        self.0.iter().filter_map(|b| match b {
            Block::Image(p) => Some(&p.src),
            _ => None,
        })
    }
}

#[derive(Default)]
struct Parser {
    blocks: Vec<Block>,
    line: Line,
    space: bool,
    // The style active at the start of each inline tag, so nested styles
    // compose without splitting UTF-8 characters or overlapping ranges.
    inline: Vec<(html5ever::LocalName, Format)>,
    lists: Vec<Option<u32>>,
    ignored: Option<(html5ever::LocalName, usize)>,
}

#[derive(Default)]
struct Sink(RefCell<Parser>);

impl TokenSink for Sink {
    type Handle = ();

    fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
        let mut parser = self.0.borrow_mut();
        match token {
            Token::TagToken(t) => {
                // The tokenizer is normally driven by an HTML tree builder.
                // Enter raw-text mode explicitly so markup in a string or
                // comment in a script never becomes an image request.
                let raw = match (&*t.name, t.kind) {
                    ("script", StartTag) => Some(ScriptData),
                    ("style" | "iframe" | "noscript", StartTag) => Some(Rawtext),
                    _ => None,
                };
                parser.tag(t);
                if let Some(kind) = raw {
                    return TokenSinkResult::RawData(kind);
                }
            }
            Token::CharacterTokens(text) if parser.ignored.is_none() => parser.text(&text),
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

fn attr<'a>(t: &'a Tag, name: &str) -> Option<&'a str> {
    t.attrs
        .iter()
        .find(|a| &*a.name.local == name)
        .map(|a| a.value.as_ref())
}

fn css<'a>(tag: &'a Tag, key: &str) -> Option<&'a str> {
    attr(tag, "style")?.split(';').rev().find_map(|entry| {
        let (k, v) = entry.split_once(':')?;
        k.trim().eq_ignore_ascii_case(key).then(|| v.trim())
    })
}

impl Parser {
    fn flush(&mut self) {
        if !self.line.text.is_empty() {
            self.blocks
                .push(Block::Text(std::mem::take(&mut self.line)));
        }
        self.line.kind = Kind::Paragraph;
        self.space = false;
    }

    fn format(&self) -> Format {
        self.inline
            .last()
            .map(|(_, f)| f.clone())
            .unwrap_or_default()
    }

    fn text(&mut self, text: &str) {
        let mut start = self.line.text.len();
        if self.line.kind == Kind::Pre {
            self.line.text.push_str(text);
            return;
        }
        for c in text.chars() {
            if c.is_ascii_whitespace() {
                self.space = !self.line.text.is_empty() && !self.line.text.ends_with('\n');
            } else {
                if self.space {
                    if self.line.text.len() == start {
                        // A preceding space outside a link or underline
                        // should not be part of its hit area or decoration.
                        start += 1;
                    }
                    self.line.text.push(' ');
                    self.space = false;
                }
                self.line.text.push(c);
            }
        }
        let end = self.line.text.len();
        let format = self.format();
        if start == end || format == Format::default() {
            return;
        }
        if let Some((range, prev)) = self.line.runs.last_mut()
            && range.end == start
            && *prev == format
        {
            range.end = end;
        } else {
            self.line.runs.push((start..end, format));
        }
    }

    fn tag(&mut self, tag: Tag) {
        if let Some((name, depth)) = &mut self.ignored {
            if tag.name == *name {
                match tag.kind {
                    StartTag if !tag.self_closing => *depth += 1,
                    EndTag if *depth > 1 => *depth -= 1,
                    EndTag => self.ignored = None,
                    _ => {}
                }
            }
            return;
        }
        let start = tag.kind == StartTag;
        let name = &*tag.name;
        match name {
            "script" | "style" | "iframe" | "object" | "template" | "noscript" | "svg" | "math"
            | "head" => {
                if start && !(tag.self_closing && matches!(name, "svg" | "math")) {
                    self.ignored = Some((tag.name, 1));
                }
            }
            "br" if start => {
                self.line.text.push('\n');
                self.space = false;
            }
            "hr" if start => {
                self.flush();
                self.blocks.push(Block::Rule);
            }
            "img" if start => {
                self.flush();
                let dimension = |key| {
                    css(&tag, key)
                        .or_else(|| attr(&tag, key))
                        .and_then(Length::parse)
                };
                self.blocks.push(Block::Image(Picture {
                    src: attr(&tag, "src").unwrap_or_default().trim().into(),
                    alt: attr(&tag, "alt").unwrap_or_default().to_owned(),
                    width: dimension("width"),
                    height: match dimension("height") {
                        Some(Length::Pixels(h)) => Some(h),
                        _ => None,
                    },
                    link: self.format().link,
                }));
            }
            "ul" | "ol" => {
                self.flush();
                if start {
                    self.lists.push((name == "ol").then(|| {
                        attr(&tag, "start")
                            .and_then(|s| s.parse().ok())
                            .unwrap_or(1)
                    }));
                } else {
                    self.lists.pop();
                }
            }
            "li" | "pre" | "blockquote" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.flush();
                if start {
                    self.line.kind = match name {
                        "pre" => Kind::Pre,
                        "blockquote" => Kind::Quote,
                        "li" => {
                            Kind::Item(self.lists.last_mut().and_then(|n| n.as_mut()).map(|n| {
                                let value = *n;
                                *n = n.saturating_add(1);
                                value
                            }))
                        }
                        _ => Kind::Heading(name.as_bytes()[1] - b'0'),
                    };
                }
            }
            "th" | "td" if !start => self.space = !self.line.text.is_empty(),
            "p" | "div" | "tr" | "table" | "header" | "footer" | "article" | "section"
            | "aside" | "summary" | "details" | "figure" | "figcaption" | "dd" | "dt" => {
                if !self.line.text.is_empty() {
                    self.flush();
                }
            }
            "a" | "strong" | "b" | "em" | "i" | "u" | "ins" | "s" | "del" | "strike" | "code"
            | "kbd" | "samp" | "tt" | "mark" | "span" => {
                if !start {
                    if let Some(i) = self.inline.iter().rposition(|(n, _)| n == &tag.name) {
                        self.inline.truncate(i);
                    }
                } else if !tag.self_closing && self.inline.len() < 128 {
                    let mut f = self.format();
                    let decoration = css(&tag, "text-decoration").unwrap_or_default();
                    f.bold |= matches!(name, "b" | "strong")
                        || matches!(
                            css(&tag, "font-weight"),
                            Some("bold" | "700" | "800" | "900")
                        );
                    f.italic |=
                        matches!(name, "em" | "i") || css(&tag, "font-style") == Some("italic");
                    f.underline |= matches!(name, "u" | "ins") || decoration.contains("underline");
                    f.strike |= matches!(name, "s" | "del" | "strike")
                        || decoration.contains("line-through");
                    f.code |= matches!(name, "code" | "kbd" | "samp" | "tt");
                    f.mark |= name == "mark";
                    if name == "a" {
                        f.link = attr(&tag, "href")
                            .and_then(|s| Url::parse(s).ok())
                            .filter(|u| web_url(u) || u.scheme() == "mailto")
                            .map(|u| Arc::from(u.as_str()));
                    }
                    self.inline.push((tag.name, f));
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(html: &str) -> Vec<Block> {
        Description::parse(Some(html), Some("html")).0
    }

    #[test]
    fn nested_styles_cover_utf8_and_entities_without_formatting_adjacent_space() {
        let blocks = parse(
            "A <strong><u>Héllo&nbsp;🌍</u>!</strong> <em><s>before</s></em><br><span style='text-decoration: underline'>after</span>",
        );
        let [Block::Text(line)] = blocks.as_slice() else {
            panic!()
        };
        assert_eq!(line.text, "A Héllo\u{a0}🌍! before\nafter");
        let runs: Vec<_> = line
            .runs
            .iter()
            .map(|(r, f)| (&line.text[r.clone()], f))
            .collect();
        assert_eq!(
            runs.iter().map(|r| r.0).collect::<Vec<_>>(),
            ["Héllo\u{a0}🌍", "!", "before", "after"]
        );
        assert!(runs[0].1.bold && runs[0].1.underline && runs[0].1.link.is_none());
        assert!(runs[1].1.bold && !runs[1].1.underline);
        assert!(runs[2].1.italic && runs[2].1.strike);
        assert!(runs[3].1.underline);
    }

    #[test]
    fn inert_html_is_readable_and_active_content_is_discarded() {
        let blocks = parse(
            "<style>.x{color:red}</style><script><img src='leak'></script>\
            <iframe src='leak'>hidden</iframe><svg><a href='https://example.com'>hidden</a></svg>\
            <unsupported>Read</unsupported> <a href='jav&#x61;script:alert(1)'>this</a>\
            <table><tr><td>Cell</td><td>two</td></tr></table>\
            <a href='file:///etc/passwd'>file</a><a href='https://user:pass@example.com/'>bad</a>",
        );
        let [Block::Text(a), Block::Text(b), Block::Text(c)] = blocks.as_slice() else {
            panic!()
        };
        assert_eq!(
            [&*a.text, &*b.text, &*c.text],
            ["Read this", "Cell two", "filebad"]
        );
        assert!(a.runs.is_empty() && b.runs.is_empty() && c.runs.is_empty());
    }

    #[test]
    fn nested_or_malformed_embeds_never_create_image_requests() {
        let body = Description::parse(
            Some(
                "<script/><img src='/hidden'></script><template><template></template>\
            <img src='/still-hidden'></template><svg/><img src='/visible'>",
            ),
            None,
        );
        assert_eq!(
            body.images().map(AsRef::as_ref).collect::<Vec<&str>>(),
            ["/visible"]
        );
    }

    #[test]
    fn block_markup_retains_list_numbers_and_code_whitespace() {
        let blocks = parse(
            "<h2>Title</h2><ol start='4'><li>one</li><li><b>two</b></li></ol><hr>\
            <blockquote><p>Quoted</p></blockquote><pre><code>1 &lt; 2\n  example</code></pre>",
        );
        let [
            Block::Text(a),
            Block::Text(b),
            Block::Text(c),
            Block::Rule,
            Block::Text(d),
            Block::Text(e),
        ] = blocks.as_slice()
        else {
            panic!()
        };
        assert!(matches!(a.kind, Kind::Heading(2)));
        assert!(matches!(b.kind, Kind::Item(Some(4))));
        assert!(matches!(c.kind, Kind::Item(Some(5))));
        assert!(matches!(d.kind, Kind::Quote));
        assert!(matches!(e.kind, Kind::Pre));
        assert_eq!(e.text, "1 < 2\n  example");
    }
}
