//! Local survey gallery. No PostHog credentials or internet connection needed.
#[allow(dead_code)]
#[path = "../desktop/local.rs"]
mod local;

use posthog_rune::{Analytics, PostHogAppExt, PostHogElExt};
use rune::{App, AppSpec, Color, Cx, El, TextStyle, col, el, text};
use serde_json::Value;
use std::sync::LazyLock;

// The JavaScript comparison script loads these exact definitions, too.
static DEFINITIONS: LazyLock<Value> =
    LazyLock::new(|| serde_json::from_str(include_str!("surveys.json")).unwrap());

fn color(hex: &str) -> Color {
    rune::color::hex(hex).unwrap()
}

fn view(analytics: &Analytics, cx: &mut Cx<Analytics>) -> El {
    let ink = color("#18181b");
    let items = DEFINITIONS["surveys"]
        .as_array()
        .unwrap()
        .iter()
        .map(|survey| {
            let id = survey["id"].as_str().unwrap();
            let title = survey["name"].as_str().unwrap();
            el().key(id)
                .role("button")
                .label(title)
                .focusable(true)
                .press_on_return()
                .w_full()
                .h(34.)
                .px(12.)
                .center_y()
                .radius(6.)
                .border(1., color("#e4e4e7"))
                .hover_fill(color("#f4f4f5"))
                .press_fill(color("#e4e4e7"))
                .child(text(title).font(TextStyle::new(13., 500.)).color(ink))
                .on_press(move |analytics: &mut Analytics| {
                    // In a real app, call this only after the action succeeds.
                    analytics.show_survey(id);
                })
        });
    col()
        .w_full()
        .h_full()
        .fill(color("#fff"))
        .justify_center()
        .child(
            col()
                .w(258.)
                .px(32.)
                .gap(8.)
                .child(
                    text("Native surveys")
                        .font(TextStyle::new(21., 700.))
                        .color(ink),
                )
                .child(
                    text("Local previews")
                        .font(TextStyle::new(13., 400.))
                        .color(color("#71717a"))
                        .pb(10.),
                )
                .children(items),
        )
        .with_surveys(cx, analytics)
}

fn main() {
    let project = local::LocalProject::with_endpoints(
        || true,
        || DEFINITIONS.clone(),
        |event| {
            println!("Received {}", event["event"]);
        },
    );
    let mut spec = AppSpec::new("Rune surveys", (720., 520.), Analytics::default, view);
    // Match the host font used in scripts/compare-surveys.cjs.
    spec.families.0 = "Arial, Liberation Sans, Helvetica, Inter";
    App::new(spec)
        .posthog(
            project
                .options()
                .surveys(true)
                .configure(|c| c.flush_at = 1),
        )
        .settle_ready(std::time::Duration::from_secs(3), |s| {
            s.survey_status() != posthog_rune::SurveyStatus::Loading && !s.survey_images_loading()
        })
        .run();
}
