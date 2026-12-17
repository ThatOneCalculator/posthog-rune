mod support;

use posthog_rune::stateful::{Capture, CaptureOutcome, Persistence};
use posthog_rune::{Analytics, FlagValue, PostHog, PostHogAppExt, PostHogElExt, PostHogState};
use rune::{
    App, AppSpec, Cx, El, Env, QuitCleanupStatus, QuitReason, QuitResponse, Runtime, Tx, col, el,
};
use serde_json::json;
use std::collections::HashMap;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;
use support::{Project, wait_until};

const SIZE: (f32, f32) = (320., 240.);

#[derive(Default)]
struct State {
    analytics: Analytics,
    saves: usize,
    settings: bool,
    updates: Vec<(thread::ThreadId, Option<String>)>,
}

impl PostHogState for State {
    fn analytics(&mut self) -> &mut Analytics {
        &mut self.analytics
    }

    fn on_flags_changed(&mut self, _: &mut Tx) {
        let variant = self.analytics.flag("editor").and_then(|flag| flag.variant);
        self.updates.push((thread::current().id(), variant));
    }
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let button = |key| el().key(key).size(140., 32.).role("button");
    col()
        .w_full()
        .h_full()
        .child(
            button("save")
                .label("PRIVATE LABEL")
                .track("document_saved")
                .on_press(|s: &mut State| s.saves += 1),
        )
        .child(button("opaque-user-id").on_press(|_: &mut State| {}))
        // Rune's disabled flag sets accessibility and focus state. Its
        // documentation requires omitting press handlers for disabled controls.
        .child(button("disabled-control").disabled(true))
        .child(
            button("inert")
                .inert()
                .track("inert_event")
                .on_press(|s: &mut State| s.saves += 10),
        )
        .child(button("input").role("textbox").on_press(|_: &mut State| {}))
        .child(
            button("settings")
                .track("settings_toggled")
                .on_press_tx(|s: &mut State, tx| {
                    s.settings = !s.settings;
                    tx.instant();
                }),
        )
        .children(s.settings.then(|| {
            el().key("settings-view")
                .size(160., 30.)
                .track_screen::<State>("Settings")
        }))
        .observe_presses(&s.analytics, &["save", "input", "disabled-control"])
}

fn desktop(options: PostHog) -> Runtime<State> {
    let mut rt = App::new(AppSpec::new("PRIVATE TITLE", SIZE, State::default, view))
        .posthog(options)
        .headless_runtime_with_on_ready(SIZE, Env::default());
    rt.frame(0.);
    rt
}

#[test]
fn lifecycle_screen_and_bounded_quit_reach_ingestion() {
    let project = Project::new();
    let mut rt = desktop(
        project
            .options()
            .track_lifecycle(true)
            .initial_screen("Editor"),
    );
    rt.window_focus(true);
    rt.window_focus(false);
    rt.set_live_visible(false);
    rt.set_live_visible(true);
    assert_eq!(rt.request_quit(QuitReason::User), QuitResponse::Quit);
    wait_until(|| {
        rt.frame(0.);
        rt.quit_cleanup_status() == QuitCleanupStatus::Completed
    });
    assert_eq!(
        rt.state.analytics.capture("too_late"),
        CaptureOutcome::Closed
    );
    let events = project.events();
    let names: Vec<_> = events
        .iter()
        .map(|e| e["event"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "Application Opened",
            "$screen",
            "Application Focused",
            "Application Blurred",
            "Application Backgrounded",
            "Application Foregrounded",
            // Rune hides the window for interactive cleanup.
            "Application Backgrounded",
            "Application Quit"
        ]
    );
    assert_eq!(events[1]["properties"]["$screen_name"], "Editor");
    assert_eq!(events[0]["properties"]["$lib"], "posthog-rune");
    assert!(!json!(events).to_string().contains("PRIVATE"));
}

#[test]
fn lifecycle_compares_releases_once_per_installation_before_opened() {
    let project = Project::new();
    let storage = tempfile::tempdir().unwrap();
    let launch = |version: &str, build: &str, instance: &str| {
        desktop(
            project
                .options()
                .track_lifecycle(true)
                .app_version(version)
                .app_build(build)
                .configure(|c| {
                    c.persistence = Persistence::Directory(storage.path().into());
                    c.instance_name = instance.into();
                }),
        )
    };
    {
        let rt = launch("1.0", "12", "editor");
        rt.state.analytics.ready();
        rt.state.analytics.reset();
        rt.state.analytics.shutdown_blocking(None);
    }
    for (version, build, instance) in [
        ("1.0", "12", "editor"),
        ("1.0", "13-beta", "editor"),
        ("2.0", "13-beta", "editor"),
        ("2.0", "13-beta", "viewer"),
    ] {
        let rt = launch(version, build, instance);
        rt.state.analytics.shutdown_blocking(None);
    }
    let events = project.events();
    assert_eq!(
        events
            .iter()
            .map(|e| e["event"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "Application Installed",
            "Application Opened",
            "Application Opened",
            "Application Opened",
            "Application Updated",
            "Application Opened",
            "Application Updated",
            "Application Opened",
            "Application Installed",
            "Application Opened",
        ]
    );
    assert_eq!(events[0]["properties"]["$app_build"], 12);
    assert_eq!(events[0]["properties"]["$app_version"], "1.0");
    let update = &events[4]["properties"];
    assert_eq!(update["previous_build"], 12);
    assert_eq!(update["previous_version"], "1.0");
    assert_eq!(update["$app_build"], "13-beta");
    assert_eq!(events[6]["properties"]["previous_build"], "13-beta");
    assert_eq!(events[6]["properties"]["$app_version"], "2.0");
    assert!(events[7]["properties"].get("previous_build").is_none());
}

#[test]
fn version_only_lifecycle_respects_filters_and_never_backfills_after_opt_out() {
    let project = Project::new();
    let storage = tempfile::tempdir().unwrap();
    let options = |version: &str| {
        project.options().app_version(version).configure(|c| {
            c.persistence = Persistence::Directory(storage.path().into());
        })
    };
    desktop(options("1"))
        .state
        .analytics
        .shutdown_blocking(None);
    assert!(!storage.path().join("posthog-rune-lifecycle").exists());
    {
        let rt = desktop(options("1").track_lifecycle(true).opt_out_by_default(true));
        rt.state.analytics.opt_in();
        rt.state.analytics.shutdown_blocking(None);
    }
    assert!(project.events().is_empty());
    for (version, filter) in [("1", false), ("2", true), ("2", false), ("3", false)] {
        let rt = desktop(options(version).track_lifecycle(true).configure(|c| {
            if filter {
                c.before_send(|e| (e.event_name() != "Application Updated").then_some(e));
            }
        }));
        rt.state.analytics.shutdown_blocking(None);
    }
    let events = project.events();
    assert_eq!(events.len(), 5);
    assert!(
        events[..3]
            .iter()
            .all(|e| e["event"] == "Application Opened")
    );
    assert_eq!(events[3]["event"], "Application Updated");
    assert_eq!(events[3]["properties"]["previous_version"], "2");
    assert_eq!(events[3]["properties"]["$app_version"], "3");
    assert!(events[3]["properties"].get("previous_build").is_none());
}

#[test]
fn unavailable_storage_never_claims_an_install_or_advances_the_release() {
    let project = Project::new();
    let storage = tempfile::tempdir().unwrap();
    let launch = |version| {
        desktop(
            project
                .options()
                .track_lifecycle(true)
                .app_version(version)
                .configure(|c| c.persistence = Persistence::Directory(storage.path().into())),
        )
    };
    let first = launch("1");
    let path = storage
        .path()
        .join("posthog-rune-lifecycle")
        .read_dir()
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let original = std::fs::read(&path).unwrap();
    // A concurrent SDK instance cannot acquire the namespace lock.
    let other = launch("2");
    other.state.analytics.shutdown_blocking(None);
    assert_eq!(std::fs::read(&path).unwrap(), original);
    first.state.analytics.shutdown_blocking(None);
    drop((first, other));
    std::fs::write(&path, "broken").unwrap();
    launch("3").state.analytics.shutdown_blocking(None);
    assert_eq!(std::fs::read_to_string(path).unwrap(), "broken");
    let events = project.events();
    assert_eq!(
        events
            .iter()
            .filter(|e| e["event"] == "Application Installed")
            .count(),
        1
    );
    assert!(!events.iter().any(|e| e["event"] == "Application Updated"));
}

#[test]
fn explicit_tracking_is_independent_of_autocapture_and_rerenders() {
    let project = Project::new();
    let mut rt = desktop(project.options());
    rt.click("save");
    rt.click("disabled-control");
    rt.click("inert");
    rt.click("settings");
    rt.frame(0.);
    rt.click("opaque-user-id");
    rt.click("save");
    assert_eq!(rt.state.saves, 2);
    rt.state.analytics.flush_blocking();
    let events = project.events();
    let names: Vec<_> = events
        .iter()
        .map(|e| e["event"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "document_saved",
            "settings_toggled",
            "$screen",
            "document_saved"
        ]
    );
    assert_eq!(events[3]["properties"]["$screen_name"], "Settings");
}

#[test]
fn filtered_autocapture_can_exclude_control_text_and_keep_keys_and_roles() {
    let project = Project::new();
    let mut rt = desktop(
        project
            .options()
            .autocapture(true)
            .capture_autocapture_element_text(false),
    );
    for key in ["opaque-user-id", "input", "disabled-control", "save"] {
        rt.click(key);
    }
    assert_eq!(rt.state.saves, 1);
    rt.state.analytics.flush_blocking();
    let events = project.events();
    assert_eq!(events.len(), 2, "{events:?}");
    let auto = events
        .iter()
        .find(|e| e["event"] == "$autocapture")
        .unwrap();
    assert_eq!(auto["properties"]["$event_type"], "pointerdown");
    assert_eq!(
        auto["properties"]["$elements"],
        json!([{
            "tag_name": "button", "attr_id": "save", "attr__id": "save", "attr__role": "button"
        }])
    );
    let wire = json!(events).to_string();
    for secret in ["opaque-user-id", "input", "disabled-control", "PRIVATE"] {
        assert!(!wire.contains(secret), "{secret} in {wire}");
    }
}

#[test]
fn flag_notifications_cross_to_rune_and_render_reads_are_silent() {
    let project = Project::new();
    let mut rt = desktop(project.options().configure(|c| {
        c.bootstrap_feature_flags =
            Some(HashMap::from([("editor".into(), FlagValue::Boolean(true))]));
    }));
    let ui = thread::current().id();
    rt.frame(0.);
    assert_eq!(rt.state.updates, [(ui, None)]);
    assert!(rt.state.analytics.flag("editor").unwrap().enabled);
    rt.state.analytics.reload_feature_flags();
    wait_until(|| rt.state.analytics.flag("editor").unwrap().variant.is_some());
    assert_eq!(rt.state.updates.len(), 1);
    wait_until(|| {
        rt.frame(0.);
        rt.state.updates.len() == 2
    });
    assert_eq!(rt.state.updates[1], (ui, Some("treatment".into())));
    rt.state.analytics.flush_blocking();
    assert!(project.events().is_empty());
}

#[test]
fn consent_and_identity_survive_restarting_the_app() {
    let project = Project::new();
    let storage = tempfile::tempdir().unwrap();
    let launch = || {
        desktop(
            project
                .options()
                .opt_out_by_default(true)
                .track_lifecycle(true)
                .autocapture(true)
                .configure(|cfg| cfg.persistence = Persistence::Directory(storage.path().into())),
        )
    };
    let mut first = launch();
    let id = first.state.analytics.get_anonymous_id();
    first.click("save");
    assert_eq!(first.state.saves, 1);
    assert_eq!(
        first.state.analytics.capture("excluded"),
        CaptureOutcome::OptedOut
    );
    first.state.analytics.opt_in();
    first.state.analytics.identify("test-user");
    let mut event = Capture::new("created");
    event.properties.insert("source".into(), "menu".into());
    first.state.analytics.capture(event);
    first.state.analytics.opt_out();
    first.state.analytics.shutdown_blocking(None);
    drop(first);

    let mut second = launch();
    assert_eq!(second.state.analytics.get_anonymous_id(), id);
    assert_eq!(second.state.analytics.get_distinct_id(), "test-user");
    assert!(second.state.analytics.is_opt_out());
    second.click("save");
    second.state.analytics.reset();
    assert!(second.state.analytics.is_opt_out());
    assert_ne!(second.state.analytics.get_anonymous_id(), id);
    second.state.analytics.shutdown_blocking(None);
    let events = project.events();
    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(events[0]["event"], "$identify");
    assert_eq!(events[1]["event"], "created");
    assert_eq!(events[1]["properties"]["source"], "menu");
}

#[test]
fn ai_trace_helpers_match_posthog_js_and_use_the_normal_event_pipeline() {
    let project = Project::new();
    let rt = desktop(project.options().configure(|c| {
        c.before_send(|e| {
            (e.properties().get("$ai_metric_name") != Some(&json!("hidden"))).then_some(e)
        });
    }));
    let a = &rt.state.analytics;
    assert!(matches!(
        a.capture_trace_feedback(42, "Clear explanation"),
        CaptureOutcome::Accepted { .. }
    ));
    a.capture_trace_metric(42, "helpful", true);
    a.capture_trace_metric("trace-2", "score", 0.75);
    a.capture_trace_metric("trace-2", "category", "precise");
    assert_eq!(
        a.capture_trace_metric(42, "hidden", false),
        CaptureOutcome::Dropped
    );
    a.opt_out();
    assert_eq!(
        a.capture_trace_feedback("trace-2", "private"),
        CaptureOutcome::OptedOut
    );
    a.flush_blocking();
    let events = project.events();
    assert_eq!(events.len(), 4);
    assert_eq!(events[0]["event"], "$ai_feedback");
    let first = &events[0]["properties"];
    assert_eq!(first["$ai_feedback_text"], "Clear explanation");
    assert_eq!(first["$ai_trace_id"], "42");
    assert!(events[0]["session_id"].is_string());
    for (event, (id, name, value)) in events[1..].iter().zip([
        ("42", "helpful", "true"),
        ("trace-2", "score", "0.75"),
        ("trace-2", "category", "precise"),
    ]) {
        assert_eq!(event["event"], "$ai_metric");
        let props = &event["properties"];
        assert_eq!(props["$ai_trace_id"], id);
        assert_eq!(props["$ai_metric_name"], name);
        assert_eq!(props["$ai_metric_value"], value);
        assert_eq!(event["session_id"], events[0]["session_id"]);
    }
}

#[test]
fn recovered_panic_omits_the_payload() {
    let project = Project::new();
    let mut rt = desktop(project.options().track_panics(true));
    rt.update(|_, _| panic!("PRIVATE MESSAGE"));
    rt.state.analytics.flush_blocking();
    let events = project.events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["event"], "$exception");
    assert_eq!(events[0]["properties"]["rune_phase"], "update");
    assert!(!json!(events).to_string().contains("PRIVATE"));
}

#[test]
fn quit_barrier_expires_while_a_delivery_is_still_waiting() {
    let (entered, waiting) = mpsc::channel();
    let (release, held) = mpsc::channel();
    let server = support::LocalProject::start(move |_| {
        entered.send(()).unwrap();
        let _ = held.recv_timeout(Duration::from_secs(3));
    });
    let mut rt = desktop(server.options().shutdown_timeout(Duration::from_secs(1)));
    rt.state.analytics.capture("pending");
    rt.request_quit(QuitReason::User);
    waiting.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(rt.quit_cleanup_status(), QuitCleanupStatus::Waiting);
    rt.frame(1.1);
    assert_eq!(rt.quit_cleanup_status(), QuitCleanupStatus::TimedOut);
    release.send(()).unwrap();
}

#[test]
fn unselected_hooks_and_other_app_instances_are_independent() {
    let first = Project::new();
    let second = Project::new();
    let mut rt = App::new(AppSpec::new("A", SIZE, State::default, view))
        .on_focus(|s, _, _| s.saves += 1)
        .on_quit(|s, _| s.saves += 2)
        .on_quit_cleanup(Duration::from_secs(1), |s, token, _| {
            s.saves += 4;
            token.finish();
        })
        .posthog(first.options().shutdown_timeout(Duration::ZERO))
        .headless_runtime(SIZE, Env::default());
    rt.frame(0.);
    let mut other = desktop(second.options());
    rt.window_focus(true);
    rt.request_quit(QuitReason::User);
    assert_eq!(rt.state.saves, 7);
    other.click("save");
    rt.state.analytics.flush_blocking();
    other.state.analytics.flush_blocking();
    assert!(first.events().is_empty());
    assert_eq!(second.events()[0]["event"], "document_saved");
}

#[test]
fn events_queued_offline_are_sent_on_the_next_launch() {
    let project = Project::new();
    let storage = tempfile::tempdir().unwrap();
    let options = || {
        project.options().configure(|c| {
            c.persistence = Persistence::Directory(storage.path().into());
        })
    };
    // Hold the address without accepting connections. Dropping the client
    // must still preserve its local event queue without a server response.
    let offline = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut rt = desktop(options().host(format!("http://{}", offline.local_addr().unwrap())));
    rt.click("save");
    let id = rt.state.analytics.get_distinct_id();
    drop(rt);
    drop(offline);
    let restored = desktop(options());
    restored.state.analytics.flush_blocking();
    wait_until(|| !project.events().is_empty());
    let events = project.events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["event"], "document_saved");
    assert_eq!(events[0]["distinct_id"], id);
}
