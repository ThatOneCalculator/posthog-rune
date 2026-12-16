//! Local Early Access demo. No credentials or hosted writes.
#[allow(dead_code)]
#[path = "../desktop/local.rs"]
mod local;

use posthog_rune::{Analytics, EarlyAccessCatalog, PostHogAppExt, PostHogElExt};
use rune::{App, AppSpec, Color, Cx, El, TextStyle, col, el, text};
use serde_json::{Value, json};
use std::time::Duration;

fn catalog(_: &str, origin: &str) -> Value {
    json!({"earlyAccessFeatures":[
        {"name":"Heatmap previews", "flagKey":"heatmap-previews", "stage":"beta",
         "description":"See where readers click in your latest draft.",
         "imageUrl":format!("{origin}/preview.png"),
         "documentationUrl":"https://posthog.com/docs/toolbar/heatmaps"},
        {"name":"Compact sidebar","flagKey":"compact-sidebar","stage":"alpha",
         "description":"Keep more room for writing by showing only the icons in the sidebar."},
        {"name":"Draft history","flagKey":"draft-history","stage":"concept",
         "description":"Compare saved versions of a draft and restore the one you want."}
    ]})
}

fn color(hex: &str) -> Color {
    rune::color::hex(hex).unwrap()
}

fn view(analytics: &Analytics, cx: &mut Cx<Analytics>) -> El {
    // The effective flag determines what to enable, even when a person
    // has already joined the waitlist or a refresh is still in flight.
    let enabled = |key| analytics.flag(key).is_some_and(|f| f.enabled);
    let status = |key, label| {
        let value = if enabled(key) { "On" } else { "Off" };
        text(format!("{label} · {value}"))
            .font(TextStyle::new(14., 400.))
            .color(color("#52525b"))
    };
    col()
        .w_full()
        .h_full()
        .center()
        .gap(12.)
        .fill(color("#f6f7f9"))
        .child(
            text("Feature previews")
                .font(TextStyle::new(22., 700.))
                .color(color("#18181b")),
        )
        .child(status("heatmap-previews", "Heatmap previews"))
        .child(status("compact-sidebar", "Compact sidebar"))
        .child(status("draft-history", "Draft history"))
        .child(
            el().key("open")
                .label("Manage previews")
                .role("button")
                .focusable(true)
                .press_on_return()
                .cursor(rune::Cursor::Pointer)
                .h(38.)
                .px(18.)
                .center()
                .radius(6.)
                .fill(color("#1d4aff"))
                .child(
                    text("Manage previews")
                        .font(TextStyle::new(14., 600.))
                        .color(color("#fff")),
                )
                .on_press(|s: &mut Analytics| {
                    s.show_early_access_features();
                }),
        )
        .with_early_access_features(cx, analytics)
}

fn main() {
    let project = local::LocalProject::with_resources(
        || true,
        || json!({"surveys":[]}),
        catalog,
        |event| {
            println!(
                "Received {} for {}",
                event["event"], event["properties"]["$feature_flag"]
            )
        },
    );
    let spec = AppSpec::new("Rune Early Access", (880., 820.), Analytics::default, view);
    App::new(spec)
        .posthog(
            project
                .options()
                .early_access(true)
                .configure(|c| c.flush_at = 1),
        )
        .settle_ready(Duration::from_secs(4), |s| {
            !s.early_access_features_visible()
                || (s.get_early_access_features() != EarlyAccessCatalog::Loading
                    && !s.early_access_images_loading())
        })
        .run();
}
