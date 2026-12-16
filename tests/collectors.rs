mod support;

use posthog_rune::stateful::{CaptureOutcome, Identify, Persistence};
use posthog_rune::{Analytics, PostHog, PostHogAppExt, PostHogElExt, PostHogState};
use rune::{App, AppSpec, Cx, El, Env, Runtime, col, el, text};
use serde_json::{Value, json};
use std::time::Duration;
use support::{Project, wait_until};

const SIZE: (f32, f32) = (320., 400.);
const TIMEOUT: Duration = Duration::from_millis(120);

#[derive(Default)]
struct State {
    analytics: Analytics,
    changed: bool,
}

impl PostHogState for State {
    fn analytics(&mut self) -> &mut Analytics {
        &mut self.analytics
    }
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let target = |key| {
        el().key(key)
            .size(160., 32.)
            .role("button")
            .label("PRIVATE LABEL")
            .child(text("  Save   document  "))
    };
    let idle = |key| target(key).on_press(|_: &mut State| {});
    col()
        .w_full()
        .h_full()
        .child(idle("idle"))
        .child(target("change").on_press(|s: &mut State| s.changed = !s.changed))
        .child(target("copy").on_press(|s: &mut State| s.analytics.acknowledge_click()))
        .child(idle("step").ignore_rage_clicks().ignore_dead_clicks())
        .child(idle("plain").ignore_heatmaps())
        .child(col().ignore_presses().child(idle("hidden")))
        .child(idle("PRIVATE KEY"))
        .child(idle("input").role("textbox"))
        .child(el().key("surface").size(160., 32.))
        .child(text(if s.changed { "yes" } else { "no!" }))
        .observe_presses(
            &s.analytics,
            &[
                "idle", "change", "copy", "step", "plain", "hidden", "input", "surface",
            ],
        )
}

fn desktop(options: impl Into<PostHog<State>>) -> Runtime<State> {
    desktop_with_timeout(options, TIMEOUT)
}

fn desktop_with_timeout(options: impl Into<PostHog<State>>, timeout: Duration) -> Runtime<State> {
    let mut rt = App::new(AppSpec::new("PRIVATE TITLE", SIZE, State::default, view))
        .posthog(options.into().dead_click_timeout(timeout))
        .headless_runtime_with_on_ready(SIZE, Env::new(true, 2.));
    rt.frame(0.);
    rt
}

fn received(rt: &Runtime<State>, project: &Project) -> Vec<Value> {
    rt.state.analytics.flush_blocking();
    project.events()
}

fn press(rt: &mut Runtime<State>, x: f32, y: f32) {
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.);
}

fn unfiltered_view(s: &State, _: &mut Cx<State>) -> El {
    let button = || {
        el().size(180., 32.)
            .role("button")
            .on_press(|_: &mut State| {})
    };
    let field = |value| {
        rune::text_input(&rune::TextEdit::new(value), rune::TextStyle::new(14., 400.))
            .size(180., 32.)
            .on_press(|_: &mut State| {})
    };
    col()
        .w_full()
        .h_full()
        .child(
            button()
                .key("internal-key")
                .test_id("test-key")
                .posthog_label("save-draft")
                .label("PRIVATE accessibility description")
                .child(text("  Save\r\n  dra\u{200b}ft ")),
        )
        .child(button().test_id("retry").child(text("Retry")))
        .child(button().child(text("No identifier")))
        .child(button().child(text("No identifier")))
        .child(field("Ordinary input").key("search"))
        .child(field("PRIVATE value").secure().key("PRIVATE field"))
        .child(
            col()
                .label("PH-NO-CAPTURE")
                .child(button().key("PRIVATE marker")),
        )
        .child(button().ignore_presses().key("PRIVATE ignored"))
        .child(text("PRIVATE sibling"))
        .observe_all_presses(&s.analytics)
}

fn unfiltered(options: PostHog) -> Runtime<State> {
    let mut rt = App::new(AppSpec::new(
        "PRIVATE window",
        SIZE,
        State::default,
        unfiltered_view,
    ))
    .posthog(options.dead_click_timeout(TIMEOUT))
    .headless_runtime_with_on_ready(SIZE, Env::default());
    rt.frame(0.);
    rt
}

#[test]
fn automatic_text_and_identifiers_work_without_a_key_list() {
    let project = Project::new();
    let mut rt = unfiltered(project.options().autocapture(true));
    for row in 0..8 {
        press(&mut rt, 150., row as f32 * 32. + 12.);
    }
    let events = received(&rt, &project);
    assert_eq!(events.len(), 5, "{events:?}");
    let target = |i: usize| &events[i]["properties"]["$elements"][0];
    assert_eq!(target(0)["attr__id"], "save-draft");
    assert_eq!(target(0)["attr__aria-label"], "save-draft");
    assert_eq!(target(0)["$el_text"], "Save draft");
    assert_eq!(target(1)["attr__id"], "retry");
    assert_eq!(target(1)["attr__aria-label"], "retry");
    assert_eq!(target(1)["$el_text"], "Retry");
    assert!(target(2).get("attr__id").is_none());
    assert_eq!(target(2)["$el_text"], "No identifier");
    assert_eq!(target(4)["$el_text"], "Ordinary input");
    let wire = json!(events).to_string();
    for hidden in ["PRIVATE", "internal-key", "test-key"] {
        assert!(!wire.contains(hidden), "{wire}");
    }
}

#[test]
fn anonymous_sibling_controls_have_separate_rage_bursts() {
    let project = Project::new();
    let mut rt = unfiltered(project.options().rage_clicks(true));
    for y in [94., 94., 98., 98.] {
        press(&mut rt, 120., y);
    }
    assert!(received(&rt, &project).is_empty());
    press(&mut rt, 120., 98.);
    let events = received(&rt, &project);
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0]["properties"]["$elements"][0]["$el_text"],
        "No identifier"
    );
}

#[test]
fn text_switch_preserves_analytics_labels_in_every_press_collector() {
    let project = Project::new();
    let mut rt = unfiltered(
        project
            .options()
            .capture_autocapture_element_text(false)
            .rage_clicks(true)
            .dead_clicks(true)
            .heatmaps(true)
            .autocapture(true)
            .configure(|cfg| cfg.flush_at = 1),
    );
    // Only the last press should be idle. Acknowledge the first two
    // explicitly so the label check does not race the wall-clock timer.
    for _ in 0..2 {
        rt.click("internal-key");
        rt.state.analytics.acknowledge_click();
    }
    rt.click("internal-key");
    wait_until(|| {
        rt.frame(0.);
        project
            .events()
            .iter()
            .any(|event| event["event"] == "$dead_click")
    });
    let events = received(&rt, &project);
    assert_eq!(events.len(), 8);
    for e in &events {
        let element = &e["properties"]["$elements"][0];
        assert_eq!(element["attr__id"], "save-draft");
        assert!(element.get("$el_text").is_none());
        assert_eq!(element["attr__aria-label"], "save-draft");
    }
    assert!(!json!(events).to_string().contains("Save"));
}

#[test]
fn rage_clicks_require_a_single_nearby_uninterrupted_burst() {
    let project = Project::new();
    let mut rt = desktop(project.options().rage_clicks(true));
    for _ in 0..2 {
        press(&mut rt, 5., 8.);
    }
    press(&mut rt, 88., 8.); // too far
    press(&mut rt, 88., 8.);
    rt.frame(1.1);
    press(&mut rt, 88., 8.); // too late
    rt.click("PRIVATE KEY");
    for _ in 0..2 {
        rt.click("idle");
    }
    rt.state.analytics.opt_out();
    rt.state.analytics.opt_in();
    for _ in 0..2 {
        rt.click("idle");
    }
    assert!(received(&rt, &project).is_empty());
    for _ in 0..5 {
        rt.click("idle");
    }
    for _ in 0..3 {
        rt.click("step");
    }
    let events = received(&rt, &project);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["event"], "$rageclick");
    assert_eq!(events[0]["properties"]["$elements"][0]["attr_id"], "idle");
    assert_eq!(
        events[0]["properties"]["$elements"][0]["$el_text"],
        "Save document"
    );
    assert!(!json!(events).to_string().contains("PRIVATE"));
}

#[test]
fn heatmap_uses_logical_root_and_target_fractions_with_target_metadata() {
    let project = Project::new();
    let mut rt = desktop(project.options().heatmaps(true).initial_screen("Editor"));
    press(&mut rt, 40., 48.);
    rt.click("plain");
    rt.click("hidden");
    rt.click("input");
    rt.click("PRIVATE KEY");
    rt.state.analytics.opt_out();
    rt.click("idle");
    let events = received(&rt, &project);
    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(events[1]["event"], "rune_heatmap");
    let p = &events[1]["properties"];
    assert_eq!(p["$screen_name"], "Editor");
    assert_eq!(p["rune_key"], "change");
    assert_eq!(p["$elements"][0]["$el_text"], "Save document");
    assert_eq!(p["rune_role"], "button");
    assert_eq!(p["rune_x"], 0.125);
    assert_eq!(p["rune_y"], 0.12);
    assert_eq!(p["rune_target_x"], 0.25);
    assert_eq!(p["rune_target_y"], 0.5);
    assert_eq!(p["rune_width"], 320.);
    assert_eq!(p["rune_height"], 400.);
    assert_eq!(p["rune_target_width"], 160.);
    assert_eq!(p["rune_target_height"], 32.);
    assert_eq!(p["rune_scroll_x"], 0.);
    assert_eq!(p["rune_scroll_y"], 0.);
    assert_eq!(p["rune_scale"], 2.);
    assert!(!json!(events).to_string().contains("PRIVATE"));
}

#[test]
fn demo_viewer_only_serves_delivered_heatmap_coordinates_and_identifiers() {
    use std::io::{Read, Write};
    use std::net::TcpStream;

    let local = support::LocalProject::start(|_| {});
    let mut rt = desktop(
        local
            .options()
            .screen_resolver(|s: &State| if s.changed { "Activity" } else { "Drafts" })
            .autocapture(true)
            .heatmaps(true)
            .deep_link_attribution(true),
    );
    rt.state
        .analytics
        .capture_deep_link("notes://draft?utm_source=PRIVATE");
    press(&mut rt, 40., 48.);
    rt.click("idle");
    rt.state.analytics.opt_out();
    rt.click("idle");
    rt.state.analytics.flush_blocking();

    let origin = local.origin();
    let address = origin.strip_prefix("http://").unwrap();
    let get = |path: &str, host: &str| {
        let mut stream = TcpStream::connect(address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        write!(
            stream,
            "GET /heatmap/{path} HTTP/1.0\r\nHost: {host}\r\n\r\n"
        )
        .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    };
    assert!(get("?live", address).contains("viewer.js"));
    let result = get("points", address);
    let (_, body) = result.split_once("\r\n\r\n").unwrap();
    let data: Value = serde_json::from_str(body).unwrap();
    assert_eq!(data["total"], 2);
    let point = &data["results"][0];
    assert_eq!(point["$screen_name"], "Drafts");
    assert_eq!(point["rune_window"], "main");
    assert_eq!(data["results"][1]["$screen_name"], "Activity");
    assert_eq!(point["rune_key"], "change");
    assert_eq!(point["rune_x"], 0.125);
    assert_eq!(point["rune_target_y"], 0.5);
    for excluded in ["$elements", "distinct_id", "Save document", "PRIVATE"] {
        assert!(!body.contains(excluded));
    }
    assert!(
        get("points?after=2", address)
            .lines()
            .next()
            .unwrap()
            .contains("204")
    );
    assert!(
        get("points", "example.com")
            .lines()
            .next()
            .unwrap()
            .contains("403")
    );
}

#[test]
fn dead_click_timer_checks_an_idle_ui_and_coalesces_repeated_presses() {
    let project = Project::new();
    let mut rt = desktop(
        project
            .options()
            .dead_clicks(true)
            .configure(|cfg| cfg.flush_at = 1),
    );
    rt.click("idle");
    rt.click("idle");
    rt.click("idle");
    wait_until(|| {
        rt.frame(0.);
        !project.events().is_empty()
    });
    let events = received(&rt, &project);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["event"], "$dead_click");
    assert_eq!(
        events[0]["properties"]["$elements"][0]["$el_text"],
        "Save document"
    );
    assert_eq!(events[0]["properties"]["$elements"][0]["attr_id"], "idle");
    assert_eq!(
        events[0]["properties"]["rune_timeout_ms"],
        TIMEOUT.as_millis() as u64
    );
}

#[test]
fn transient_feedback_cancels_the_dead_click_before_the_deadline() {
    let project = Project::new();
    let launch = || {
        desktop_with_timeout(
            project
                .options()
                .dead_clicks(true)
                .configure(|cfg| cfg.flush_at = 1),
            Duration::from_millis(600),
        )
    };
    let mut transient = launch();
    let mut idle = launch();
    transient.click("change");
    idle.click("idle");

    // Show feedback for the early sample, then restore the exact original
    // state. The unchanged control in the other window checks the deadline.
    std::thread::sleep(Duration::from_millis(350));
    transient.frame(0.);
    idle.frame(0.);
    transient.update(|s, _| s.changed = false);
    transient.frame(0.);
    wait_until(|| {
        transient.frame(0.);
        idle.frame(0.);
        !project.events().is_empty()
    });
    transient.state.analytics.flush_blocking();
    let events = received(&idle, &project);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["properties"]["$elements"][0]["attr_id"], "idle");
}

#[test]
fn dead_clicks_ignore_responses_exclusions_and_stale_context() {
    let project = Project::new();
    let mut cases = Vec::new();
    for key in [
        "change", "copy", "step", "input", "hidden", "reset", "consent", "route",
    ] {
        let mut rt = desktop(project.options().dead_clicks(true));
        match key {
            "reset" => {
                rt.click("idle");
                rt.state.analytics.reset();
            }
            "consent" => {
                rt.click("idle");
                rt.state.analytics.opt_out();
                rt.state.analytics.opt_in();
            }
            "route" => {
                rt.click("idle");
                rt.state.analytics.screen("Next");
            }
            _ => rt.click(key),
        }
        cases.push(rt);
    }
    std::thread::sleep(TIMEOUT * 2);
    for rt in &mut cases {
        rt.frame(0.);
        rt.frame(0.);
        rt.state.analytics.flush_blocking();
    }
    let events = project.events();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["event"], "$screen");
}

#[test]
fn passive_surface_emits_heat_and_dead_click_but_no_control_autocapture() {
    let project = Project::new();
    let mut rt = desktop(
        project
            .options()
            .autocapture(true)
            .heatmaps(true)
            .dead_clicks(true)
            .configure(|cfg| cfg.flush_at = 1),
    );
    press(&mut rt, 10., 268.);
    wait_until(|| {
        rt.frame(0.);
        project.events().len() >= 2
    });
    let events = received(&rt, &project);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["event"], "rune_heatmap");
    assert_eq!(events[0]["properties"]["rune_key"], "surface");
    assert_eq!(events[1]["event"], "$dead_click");
}

#[test]
fn collectors_compose_and_exclusions_apply_to_every_descendant() {
    let project = Project::new();
    let mut rt = desktop(
        project
            .options()
            .autocapture(true)
            .rage_clicks(true)
            .heatmaps(true),
    );
    for _ in 0..3 {
        rt.click("hidden");
    }
    for _ in 0..3 {
        rt.click("idle");
    }
    let events = received(&rt, &project);
    let count = |name: &str| events.iter().filter(|e| e["event"] == name).count();
    assert_eq!(count("$autocapture"), 3);
    assert_eq!(count("rune_heatmap"), 3);
    assert_eq!(count("$rageclick"), 1);
    assert!(!json!(events).to_string().contains("hidden"));
}

#[test]
fn campaign_first_and_latest_touch_survive_relaunch_and_enrich_identification() {
    let project = Project::new();
    let storage = tempfile::tempdir().unwrap();
    let launch = || {
        desktop(
            project
                .options()
                .deep_link_attribution(true)
                .configure(|cfg| cfg.persistence = Persistence::Directory(storage.path().into())),
        )
    };
    let first = launch();
    let a = &first.state.analytics;
    let first_url = "notes://PRIVATE/path?utm_source=discord&utm_medium=social&utm_campaign=early%20access&utm_campaign=ignored&code=PRIVATE#PRIVATE";
    assert!(matches!(
        a.capture_deep_link(first_url),
        CaptureOutcome::Accepted { .. }
    ));
    a.shutdown_blocking(None);
    drop(first);
    let next = launch();
    let a = &next.state.analytics;
    let next_url = "notes://open?utm_source=email&utm_term=hello+world&redirect=PRIVATE";
    a.capture_deep_link(next_url);
    let mut who = Identify::new("user");
    who.set.insert("name".into(), "Ada".into());
    who.set_once.insert("from".into(), "signup".into());
    a.identify(who);
    a.capture("sent");
    a.reset();
    a.capture("again");
    let events = received(&next, &project);
    assert_eq!(events.len(), 5, "{events:?}");
    assert_eq!(events[0]["event"], "Deep Link Opened");
    assert_eq!(events[0]["properties"]["url"], first_url);
    assert_eq!(events[1]["properties"]["url"], next_url);
    assert!(events[0]["properties"].get("code").is_none());
    assert!(events[1]["properties"].get("redirect").is_none());
    assert_eq!(events[0]["properties"]["utm_campaign"], "early access");
    for e in &events[1..4] {
        let props = &e["properties"];
        assert_eq!(props["$initial_utm_source"], "discord");
        assert_eq!(props["utm_source"], "email");
        assert_eq!(props["utm_term"], "hello world");
        assert!(props.get("utm_medium").is_none());
        assert!(props.get("$initial_utm_term").is_none());
    }
    assert_eq!(events[2]["event"], "$identify");
    let identify = &events[2]["properties"];
    assert_eq!(
        identify["$set_once"]["$initial_utm_campaign"], "early access",
        "{identify}"
    );
    assert_eq!(identify["$set_once"]["from"], "signup");
    assert_eq!(identify["$set"]["utm_source"], "email");
    assert_eq!(identify["$set"]["name"], "Ada");
    assert!(!events[4].to_string().contains("utm_"));
    let wire = json!(&events[2..]).to_string();
    for secret in ["PRIVATE", "ignored", "notes://", "redirect"] {
        assert!(!wire.contains(secret), "{wire}");
    }
}

#[test]
fn full_links_and_referrers_are_only_added_to_their_open_event() {
    let project = Project::new();
    let rt = desktop(project.options().deep_link_attribution(true));
    let a = &rt.state.analytics;
    let link = "notes:draft/123?utm_campaign=fall%2Fwinter&token=demo#continue";
    let source = "https://ref.example.org:8443/out?link=notes";
    a.capture_deep_link_with_referrer(link, source);
    a.capture_deep_link_with_referrer("notes://home", "org.example.notes");
    a.capture("next");
    let events = received(&rt, &project);
    assert_eq!(events.len(), 3);
    let first = &events[0]["properties"];
    assert_eq!(first["url"], link);
    assert_eq!(first["$referrer"], source);
    assert_eq!(first["$referring_domain"], "ref.example.org");
    assert_eq!(events[1]["properties"]["$referrer"], "org.example.notes");
    assert!(events[1]["properties"].get("$referring_domain").is_none());
    let next = &events[2]["properties"];
    assert_eq!(next["utm_campaign"], "fall/winter");
    for key in ["url", "$referrer", "$referring_domain", "token"] {
        assert!(next.get(key).is_none());
    }
}

#[test]
fn ignored_invalid_and_dropped_links_never_seed_later_events() {
    let project = Project::new();
    let url = "notes://open?utm_source=PRIVATE";
    let off = desktop(project.options());
    assert_eq!(
        off.state.analytics.capture_deep_link(url),
        CaptureOutcome::Disabled
    );
    let rt = desktop(
        project
            .options()
            .deep_link_attribution(true)
            .opt_out_by_default(true),
    );
    let a = &rt.state.analytics;
    assert_eq!(a.capture_deep_link(url), CaptureOutcome::OptedOut);
    a.opt_in();
    for invalid in ["not a URL", "https://", "/path?utm_source=PRIVATE"] {
        assert_eq!(a.capture_deep_link(invalid), CaptureOutcome::Invalid);
    }
    a.capture("after");
    let filtered = desktop(
        project
            .options()
            .deep_link_attribution(true)
            .configure(|cfg| {
                cfg.before_send(|e| (e.event_name() != "Deep Link Opened").then_some(e));
            }),
    );
    assert_eq!(
        filtered.state.analytics.capture_deep_link(url),
        CaptureOutcome::Dropped
    );
    filtered.state.analytics.capture("filtered");
    a.flush_blocking();
    let events = received(&filtered, &project);
    assert_eq!(events.len(), 2);
    assert!(!json!(events).to_string().contains("PRIVATE"));
}

#[test]
fn disabled_collector_suppresses_restored_tags_and_preserves_app_properties() {
    let project = Project::new();
    let storage = tempfile::tempdir().unwrap();
    let options = || {
        project.options().configure(|cfg| {
            cfg.persistence = Persistence::Directory(storage.path().into());
        })
    };
    let initial = desktop(options().deep_link_attribution(true));
    initial
        .state
        .analytics
        .capture_deep_link("notes://draft?utm_source=social&utm_campaign=example");
    initial.state.analytics.shutdown_blocking(None);
    drop(initial);
    let disabled = desktop(options());
    disabled
        .state
        .analytics
        .register([("utm_source".into(), "app".into())].into());
    disabled.state.analytics.capture("no_tags");
    let events = received(&disabled, &project);
    let props = &events[1]["properties"];
    assert_eq!(props["utm_source"], "app");
    assert!(props.get("utm_campaign").is_none());
    assert!(props.get("$initial_utm_source").is_none());
    assert!(!json!(events).to_string().contains("$posthog_rune_"));
}

#[test]
fn campaign_is_filtered_before_persistence_and_respects_profile_settings() {
    let project = Project::new();
    let rt = desktop(
        project
            .options()
            .configure(|cfg| {
                cfg.person_profiles = posthog_rune::stateful::PersonProfiles::Never;
                cfg.before_send(|mut event| {
                    if event.event_name() == "Deep Link Opened" {
                        assert!(event.properties().get("$posthog_rune_incoming").is_none());
                        assert!(event.remove_prop("url").is_some());
                        event.remove_prop("utm_content");
                        event.remove_prop("$initial_utm_content");
                    }
                    Some(event)
                });
            })
            .deep_link_attribution(true),
    );
    let a = &rt.state.analytics;
    a.capture_deep_link("notes://draft?utm_source=site&utm_content=PRIVATE");
    a.capture_deep_link("notes://settings");
    a.capture("next");
    let events = received(&rt, &project);
    assert_eq!(events.len(), 3);
    assert_eq!(events[0]["properties"]["utm_source"], "site");
    assert!(events[1]["properties"].get("utm_source").is_none());
    assert_eq!(events[2]["properties"]["utm_source"], "site");
    let wire = json!(events).to_string();
    for key in ["$set", "$posthog_rune_", "PRIVATE"] {
        assert!(!wire.contains(key), "{key} in {wire}");
    }
}
