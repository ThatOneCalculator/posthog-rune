//! The browser SDK's defaultSurveyAppearance and getContrastingTextColor.
use rune::{Color, color};
use serde_json::Value;

pub(super) struct Style {
    pub bg: Color,
    pub text: Color,
    pub subtle: Color,
    pub outline: Color,
    pub border: Color,
    pub input: Color,
    pub input_text: Color,
    pub rating: Color,
    pub selected: Color,
    pub selected_text: Color,
    pub submit: Color,
    pub submit_text: Color,
    pub radius: f32,
    pub width: f32,
    pub padding: [f32; 4],
    pub disabled: f32,
}

pub(super) fn label<'a>(v: &'a Value, default: &'a str) -> &'a str {
    v.as_str().filter(|v| !v.is_empty()).unwrap_or(default)
}

fn number(v: &Value, default: f32) -> f32 {
    v.as_f64()
        .map(|x| x as f32)
        .or_else(|| v.as_str()?.trim_end_matches("px").parse().ok())
        .filter(|x| x.is_finite())
        .unwrap_or(default)
}

// The dashboard serializes boxPadding using CSS shorthand, in pixels.
fn padding(v: &Value) -> Option<[f32; 4]> {
    let mut px = [0.; 4];
    let mut count = 0;
    for part in v.as_str()?.split_whitespace() {
        let value = part
            .strip_suffix("px")
            .unwrap_or(part)
            .parse::<f32>()
            .ok()?;
        if !value.is_finite() || value < 0. {
            return None;
        }
        *px.get_mut(count)? = value.min(80.);
        count += 1;
    }
    match count {
        1 => Some([px[0]; 4]),
        2 => Some([px[0], px[1], px[0], px[1]]),
        3 => Some([px[0], px[1], px[2], px[1]]),
        4 => Some(px),
        _ => None,
    }
}

fn color_value(value: &Value) -> Option<Color> {
    let name = value.as_str()?.trim();
    if !name.is_ascii() {
        return None;
    }
    match name {
        "white" => color::hex("#fff"),
        "black" => color::hex("#000"),
        "transparent" => Some(Color::default()),
        _ if name.starts_with("rgb") => {
            let mut parts = name
                .strip_prefix("rgb(")
                .or_else(|| name.strip_prefix("rgba("))?
                .strip_suffix(')')?
                .split(',')
                .map(str::trim);
            let mut component = || {
                Some(color::srgb_decode(
                    parts.next()?.parse::<u8>().ok()? as f32 / 255.,
                ))
            };
            let (r, g, b) = (component()?, component()?, component()?);
            let a = parts.next().unwrap_or("1").parse::<f32>().ok()?;
            (parts.next().is_none() && (0.0..=1.0).contains(&a)).then_some(Color { r, g, b, a })
        }
        _ => color::hex(name),
    }
}

fn contrast(c: Color) -> Color {
    let sq = |x| color::srgb_encode(x).powi(2);
    if 0.299 * sq(c.r) + 0.587 * sq(c.g) + 0.114 * sq(c.b) > 0.25 {
        color::hex("#020617").unwrap()
    } else {
        color::hex("#fff").unwrap()
    }
}

impl Style {
    pub fn new(a: &Value) -> Self {
        let get = |key: &str, default| {
            color_value(&a[key]).unwrap_or_else(|| color::hex(default).unwrap())
        };
        let bg = get("backgroundColor", "#eeeded");
        let submit = get("submitButtonColor", "#000");
        let input = color_value(&a["inputBackground"])
            .or_else(|| color_value(&a["inputBackgroundColor"]))
            .unwrap_or_else(|| {
                color::hex(if a["backgroundColor"] == "white" {
                    "#f8f8f8"
                } else {
                    "#fff"
                })
                .unwrap()
            });
        let selected = get("ratingButtonActiveColor", "#000");
        Self {
            bg,
            text: color_value(&a["textColor"]).unwrap_or_else(|| contrast(bg)),
            subtle: get("textSubtleColor", "#939393"),
            outline: get("outlineColor", "#3b82f6cc"),
            border: get("borderColor", "#c9c6c6"),
            input,
            input_text: color_value(&a["inputTextColor"]).unwrap_or_else(|| contrast(input)),
            rating: get("ratingButtonColor", "#fff"),
            selected,
            selected_text: contrast(selected),
            submit,
            submit_text: color_value(&a["submitButtonTextColor"])
                .unwrap_or_else(|| contrast(submit)),
            radius: number(&a["borderRadius"], 10.).clamp(0., 60.),
            width: number(&a["maxWidth"], 300.).clamp(300., 900.),
            padding: padding(&a["boxPadding"]).unwrap_or([20., 24., 20., 24.]),
            disabled: number(&a["disabledButtonOpacity"], 0.6).clamp(0., 1.),
        }
    }
}
