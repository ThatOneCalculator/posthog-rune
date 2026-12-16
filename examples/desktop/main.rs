//! Run with `cargo run --example desktop`. The only server is on loopback.

mod local;

use posthog_rune::{Analytics, PostHogAppExt, PostHogElExt, PostHogState};
use rune::{App, AppSpec, Color, Cx, El, TextStyle, Tx, col, el, row, text};

#[derive(Default)]
struct State {
    analytics: Analytics,
    saves: u32,
    total: u32,
    activity: bool,
}

impl PostHogState for State {
    fn analytics(&mut self) -> &mut Analytics {
        &mut self.analytics
    }

    fn on_flags_changed(&mut self, _: &mut Tx) {
        println!("Editor flag loaded on the UI thread");
    }

    fn on_open_url(&mut self, _: &str, _: &mut Tx) {
        println!("Link delivered to app");
    }
}

fn main() {
    rune::url_schemes(["notes"]);
    let project = local::LocalProject::start(|event| {
        #[cfg(feature = "session-replay")]
        if let Some(records) = event["properties"]["$snapshot_data"].as_array() {
            let size = &records[0]["data"];
            let pointer = records.iter().filter(|r| r["type"] == 3).count();
            let keys = records
                .iter()
                .filter(|r| r["data"]["tag"] == "rune:keyboard")
                .count();
            println!(
                "Replay {}×{} with {pointer} pointer and {keys} keyboard records",
                size["width"], size["height"]
            );
        }
        if event["event"] == "$screen" {
            let props = &event["properties"];
            if let Some(previous) = props["rune_previous_screen"].as_str() {
                println!(
                    "Left {previous} after {} ms",
                    props["rune_previous_screen_duration_ms"]
                );
            }
            println!(
                "Viewing {} in {}",
                props["$screen_name"], props["rune_window"]
            );
            return;
        }
        println!("Received {}", event["event"]);
    });
    println!("Live heatmap at {}/heatmap/?live", project.origin());
    let options = project
        .options()
        .track_lifecycle(true)
        .autocapture(true)
        .rage_clicks(true)
        .dead_clicks(true)
        .heatmaps(true)
        .deep_link_attribution(true)
        .track_screens(true)
        .screen_resolver(|s: &State| if s.activity { "Activity" } else { "Drafts" })
        .configure(|config| {
            config.flush_at = 1;
            config.preload_feature_flags = true;
        });
    #[cfg(feature = "session-replay")]
    let options = options
        .configure(|config| {
            config.session_replay.throttle_delay = std::time::Duration::from_millis(300);
        })
        .session_replay(
            posthog_rune::Replay::window()
                .capture_pointer(true)
                .capture_keyboard(true),
        );

    let spec = AppSpec::new("PostHog + Rune", (440., 420.), State::default, view);
    App::new(spec).posthog(options).run();
}

fn color(hex: &str) -> Color {
    rune::color::hex(hex).unwrap()
}

fn label(value: &str, size: f32, ink: Color) -> El {
    text(value.to_owned())
        .font(TextStyle::new(size, 600.))
        .color(ink)
}

fn button(key: &str, title: &str, width: f32, primary: bool) -> El {
    el().key(key)
        .role("button")
        .label(title.to_owned())
        .focusable(true)
        .size(width, 44.)
        .radius(10.)
        .center()
        .fill(color(if primary { "#feae42" } else { "#eae7e0" }))
        .hover_fill(color(if primary { "#ffc069" } else { "#dedad2" }))
        .press_scale(0.97)
        .child(label(title, 14., color("#20262f")))
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let ink = color("#20262f");
    let muted = color("#626772");
    let paused = s.analytics.is_opt_out();
    let variant = s.analytics.flag("editor").and_then(|flag| flag.variant);
    let (title, subtitle, count) = if s.activity {
        ("All draft saves", "Since launch, including resets", s.total)
    } else {
        ("Draft saves", "Since last reset", s.saves)
    };
    let heading = row()
        .w_full()
        .h(44.)
        .items_center()
        .justify_between()
        .child(label(
            if s.activity {
                "Activity"
            } else {
                "PostHog + Rune"
            },
            20.,
            ink,
        ))
        .child(if s.activity {
            label("LOCAL DEMO", 11., muted).key("demo-badge")
        } else {
            button("activity", "Activity", 108., false).on_press(|s: &mut State| s.activity = true)
        });
    #[cfg(feature = "session-replay")]
    let heading = heading.replay_unmask();
    let count = label(&format!("{count:02}"), 40., color("#feae42"));
    #[cfg(feature = "session-replay")]
    let count = count.replay_mask();
    let summary = row()
        .key("summary")
        .size(360., 126.)
        .px(24.)
        .radius(15.)
        .fill(ink)
        .items_center()
        .justify_between()
        .child(
            col()
                .gap(8.)
                .child(label(title, 20., Color::WHITE))
                .child(label(subtitle, 13., color("#c4c9d4"))),
        )
        .child(count);
    let controls = if s.activity {
        button("back", "Back to drafts", 360., true).on_press(|s: &mut State| s.activity = false)
    } else {
        row()
            .key("draft-controls")
            .gap(12.)
            .child(
                button("save", "Save draft", 240., true)
                    .track("document_saved")
                    .on_press(|s: &mut State| {
                        s.saves += 1;
                        s.total += 1;
                    }),
            )
            .child(
                button("reset", "Reset", 108., false)
                    .posthog_label("Reset counter")
                    .on_press(|s: &mut State| s.saves = 0),
            )
    };
    let consent = row()
        .w_full()
        .items_center()
        .justify_between()
        .child(
            col()
                .gap(5.)
                .child(label(
                    if paused {
                        "Analytics paused"
                    } else {
                        "Analytics on"
                    },
                    14.,
                    ink,
                ))
                .child(label(
                    &format!("Editor flag · {}", variant.as_deref().unwrap_or("loading")),
                    13.,
                    muted,
                )),
        )
        .child(
            button(
                "consent",
                if paused { "Resume" } else { "Pause" },
                108.,
                false,
            )
            .ignore_presses()
            .on_press(|s: &mut State| {
                if s.analytics.is_opt_out() {
                    s.analytics.opt_in();
                } else {
                    s.analytics.opt_out();
                }
            }),
        );

    col()
        .w_full()
        .h_full()
        .center()
        .fill(color("#faf9f6"))
        .child(
            col()
                .w(360.)
                .gap(22.)
                .child(heading)
                .child(summary)
                .child(controls)
                .child(el().w_full().h(1.).fill(color("#dedad2")))
                .child(consent),
        )
        .observe_all_presses(&s.analytics)
}
