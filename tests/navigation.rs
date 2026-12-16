mod support;

use posthog_rune::stateful::{Capture, CaptureOutcome, Screen};
use posthog_rune::{
    Analytics, PostHog, PostHogAppExt, PostHogElExt, PostHogSharedWindowExt, PostHogState,
};
use rune::{
    App, AppSpec, Cx, El, Env, QuitCleanupStatus, QuitReason, QuitResponse, Runtime,
    SharedWindowSpec, col, el,
};
use serde_json::Value;
use std::{io, thread};
use support::{Project, wait_until};

const SIZE: (f32, f32) = (240., 160.);

#[derive(Default)]
struct State {
    analytics: Analytics,
    page: String,
    inspector: bool,
}

impl PostHogState for State {
    fn analytics(&mut self) -> &mut Analytics {
        &mut self.analytics
    }
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let button = |key| el().key(key).role("button").size(160., 36.);
    col()
        .w_full()
        .h_full()
        .child(
            button("navigate")
                .track("opened_settings")
                .on_press(|s: &mut State| {
                    s.page = "Settings".into();
                }),
        )
        .child(button("save").on_press(|s: &mut State| {
            s.analytics
                .capture_exception(&io::Error::other("disk full"));
        }))
        .children(
            (s.page == "Settings")
                .then(|| el().key("settings-view").track_screen::<State>("Settings")),
        )
        .observe_all_presses(&s.analytics)
}

fn app(config: impl Into<PostHog<State>>) -> App<State> {
    App::new(AppSpec::new(
        "Private title",
        SIZE,
        || State {
            page: "Editor".into(),
            ..State::default()
        },
        view,
    ))
    .posthog(config.into().reactive_flags(false))
}

fn desktop(config: impl Into<PostHog<State>>) -> Runtime<State> {
    let mut rt = app(config).headless_runtime_with_on_ready(SIZE, Env::default());
    rt.frame(0.);
    rt
}

fn received(rt: &Runtime<State>, project: &Project) -> Vec<Value> {
    rt.state.analytics.flush_blocking();
    project.events()
}

fn props<'a>(events: &'a [Value], name: &str) -> Vec<&'a Value> {
    events
        .iter()
        .filter(|event| event["event"] == name)
        .map(|event| &event["properties"])
        .collect()
}

#[test]
fn turns_deduplicate_mounts_renders_and_manual_screens_but_allow_return_visits() {
    let project = Project::new();
    let mut rt = desktop(
        project
            .options()
            .track_screens(true)
            .initial_screen("Fallback")
            .screen_resolver(|s: &State| &s.page)
            .track_lifecycle(true)
            .heatmaps(true)
            .autocapture(true),
    );
    rt.frame(0.);
    rt.click("navigate");
    rt.frame(0.);
    assert_eq!(
        rt.state.analytics.screen("Settings"),
        CaptureOutcome::Dropped
    );
    rt.click("save");
    rt.frame(0.);
    rt.update(|s, _| s.page = "Editor".into());
    rt.state.analytics.capture("returned");
    let events = received(&rt, &project);
    let screens = props(&events, "$screen");
    assert_eq!(screens.len(), 3, "{screens:?}");
    assert_eq!(screens[0]["$screen_name"], "Editor");
    assert!(screens[0].get("rune_previous_screen").is_none());
    assert_eq!(screens[1]["$screen_name"], "Settings");
    assert_eq!(screens[1]["rune_previous_screen"], "Editor");
    assert!(screens[1]["rune_previous_screen_duration_ms"].is_u64());
    assert_eq!(screens[2]["$screen_name"], "Editor");
    assert_eq!(screens[2]["rune_previous_screen"], "Settings");
    assert_eq!(props(&events, "returned")[0]["$screen_name"], "Editor");
    assert_eq!(props(&events, "$exception")[0]["$screen_name"], "Settings");
    for name in ["rune_heatmap", "$autocapture"] {
        let hits = props(&events, name);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0]["$screen_name"], "Editor");
        assert_eq!(hits[1]["$screen_name"], "Settings");
    }
    assert!(screens.iter().all(|screen| screen["rune_window"] == "main"));
    assert!(!format!("{events:?}").contains("Private title"));
}

fn inspector() -> SharedWindowSpec<State> {
    SharedWindowSpec::new("inspector", "Private inspector", SIZE, view).track_screens()
}

#[test]
fn shared_window_navigation_context_is_scoped_to_its_turn_and_lifetime() {
    let project = Project::new();
    let mut app = app(project
        .options()
        .heatmaps(true)
        .window_screen_resolver(|s: &State, key| match key {
            "main" => &s.page,
            "inspector" if s.inspector => "Details",
            "inspector" => "Editor",
            _ => key,
        }));
    app.shared_window(inspector());
    let mut rt = app.headless_runtime(SIZE, Env::default());
    rt.frame(0.);
    rt.with_window("inspector", |w| {
        w.frame(0.);
        w.update(|s, _| s.inspector = true);
        w.frame(0.);
        w.click("save");
        w.update(|s, _| {
            let bg = s.analytics.clone();
            thread::spawn(move || bg.capture("background"))
                .join()
                .unwrap();
            s.analytics.capture("foreground");
        });
    })
    .unwrap();
    rt.state.analytics.capture("unscoped");
    assert!(rt.request_close_window("inspector"));
    assert_eq!(props(&received(&rt, &project), "$screen").len(), 3);
    rt.update(|s, tx| {
        s.inspector = false;
        tx.open_shared_window(inspector());
    });
    rt.with_window("inspector", |w| w.frame(0.)).unwrap();
    let events = received(&rt, &project);
    let screens = props(&events, "$screen");
    assert_eq!(screens.len(), 4, "{screens:?}");
    assert_eq!(screens[0]["rune_window"], "main");
    assert_eq!(screens[1]["rune_window"], "inspector");
    assert_eq!(screens[1]["$screen_name"], "Editor");
    assert!(screens[1].get("rune_previous_screen").is_none());
    assert_eq!(screens[2]["rune_previous_screen"], "Editor");
    assert_eq!(screens[2]["$screen_name"], "Details");
    assert_eq!(screens[3]["$screen_name"], "Editor");
    assert!(screens[3].get("rune_previous_screen").is_none());
    let exits = props(&events, "rune_screen_leave");
    assert_eq!(exits.len(), 1, "{exits:?}");
    assert_eq!(exits[0]["rune_window"], "inspector");
    assert_eq!(exits[0]["rune_reason"], "close");
    for name in ["background", "unscoped"] {
        let event = props(&events, name)[0];
        assert_eq!(event["rune_window"], "main");
        assert_eq!(event["$screen_name"], "Editor");
    }
    for name in ["foreground", "$exception", "rune_heatmap"] {
        let event = props(&events, name)[0];
        assert_eq!(event["rune_window"], "inspector");
        assert_eq!(event["$screen_name"], "Details");
    }
}

#[test]
fn opt_out_and_reset_forget_history_and_quit_finishes_the_last_visit_once() {
    let project = Project::new();
    let mut rt = desktop(
        project
            .options()
            .opt_out_by_default(true)
            .screen_resolver(|s: &State| &s.page),
    );
    rt.update(|s, _| s.page = "Private".into());
    rt.update(|s, _| {
        s.page = "Start".into();
        s.analytics.opt_in();
    });
    rt.update(|s, _| s.analytics.opt_out());
    rt.update(|s, _| s.page = "Hidden".into());
    rt.update(|s, _| {
        s.page = "Middle".into();
        s.analytics.opt_in();
    });
    rt.update(|s, _| {
        s.analytics.reset();
        s.page = "End".into();
        s.analytics.opt_in();
    });
    assert_eq!(rt.request_quit(QuitReason::User), QuitResponse::Quit);
    wait_until(|| {
        rt.frame(0.);
        rt.quit_cleanup_status() == QuitCleanupStatus::Completed
    });
    let events = project.events();
    let screens = props(&events, "$screen");
    assert_eq!(screens.len(), 3, "{screens:?}");
    for (event, name) in screens.iter().zip(["Start", "Middle", "End"]) {
        assert_eq!(event["$screen_name"], name);
        assert!(event.get("rune_previous_screen").is_none());
    }
    let exits = props(&events, "rune_screen_leave");
    assert_eq!(exits.len(), 1);
    assert_eq!(exits[0]["$screen_name"], "End");
    assert!(exits[0]["rune_screen_duration_ms"].is_u64());
    assert_eq!(exits[0]["rune_reason"], "quit");
    assert_eq!(events.len(), 4);
}

#[test]
fn without_a_resolver_window_names_are_initial_only_and_explicit_properties_survive() {
    let project = Project::new();
    let mut rt = desktop(
        project
            .options()
            .track_screens(true)
            .initial_screen("Start"),
    );
    let mut screen = Screen::new("Checkout");
    screen.properties.insert("plan".into(), "annual".into());
    screen
        .properties
        .insert("$screen_name".into(), "wrong".into());
    rt.state.analytics.screen(screen);
    rt.frame(0.);
    let mut event = Capture::new("paid");
    event
        .properties
        .insert("$screen_name".into(), "Custom".into());
    rt.state.analytics.capture(event);
    rt.state.analytics.capture("next");
    let events = received(&rt, &project);
    let screens = props(&events, "$screen");
    assert_eq!(screens.len(), 2);
    assert_eq!(screens[0]["$screen_name"], "Start");
    assert_eq!(screens[1]["$screen_name"], "Checkout");
    assert_eq!(screens[1]["plan"], "annual");
    assert_eq!(props(&events, "paid")[0]["$screen_name"], "Custom");
    assert_eq!(props(&events, "next")[0]["$screen_name"], "Checkout");
}

#[cfg(feature = "session-replay")]
#[test]
fn the_encoder_uses_the_screen_at_frame_acquisition_even_after_navigation() {
    use posthog_rune::{Replay, stateful::SubmitOutcome};
    use std::sync::mpsc;
    use std::time::Duration;

    let project = Project::new();
    let replay = Replay::window();
    let (started, wait) = mpsc::channel();
    let (release, paused) = mpsc::channel();
    let mut block_first = Some(paused);
    let mut rt = desktop(
        project
            .options()
            .screen_resolver(|s: &State| s.page.as_str())
            .session_replay(replay.clone())
            .configure(move |c| {
                c.session_replay.throttle_delay = Duration::ZERO;
                c.session_replay.max_frames_in_flight = 4;
                // SDK hooks serialize individually. Let the first hook unblock
                // the encoder before the new screen reaches the second hook.
                c.before_send(move |event| {
                    if event.event_name() == "$screen"
                        && event.properties()["$screen_name"] == "Preview"
                    {
                        release.send(()).unwrap();
                    }
                    Some(event)
                });
                c.before_send(move |event| {
                    if event.event_name() == "$snapshot"
                        && let Some(hold) = block_first.take()
                    {
                        started.send(()).unwrap();
                        hold.recv_timeout(Duration::from_secs(5)).unwrap();
                    }
                    Some(event)
                });
            }),
    );
    let analytics = rt.state.analytics.clone();
    wait_until(|| analytics.session_replay().is_active());
    let sample = |rt: &Runtime<State>| {
        assert_eq!(
            replay.capture_drawn(&analytics, rt),
            Ok(SubmitOutcome::Accepted)
        );
    };
    sample(&rt);
    wait.recv_timeout(Duration::from_secs(5)).unwrap();
    // Queue a second Editor frame. The worker can only encode it after
    // the visit has changed to Preview.
    sample(&rt);
    rt.update(|s, _| s.page = "Preview".into());
    rt.frame(0.);
    sample(&rt);
    rt.update(|s, _| s.page = "Library".into());
    rt.frame(0.);
    sample(&rt);
    let events = received(&rt, &project);
    let frames = props(&events, "$snapshot");
    assert_eq!(frames.len(), 4);
    let session = &events.iter().find(|e| e["event"] == "$screen").unwrap()["session_id"];
    for (frame, name) in frames
        .iter()
        .zip(["Editor", "Editor", "Preview", "Library"])
    {
        assert_eq!(frame["$screen_name"], name);
        assert_eq!(frame["rune_window"], "main");
        assert_eq!(&frame["$session_id"], session);
    }
}

#[test]
fn hidden_navigation_waits_until_visible_and_user_filters_see_context() {
    let project = Project::new();
    let mut rt = desktop(
        project
            .options()
            .screen_resolver(|s: &State| &s.page)
            .configure(|config| {
                config.before_send(|mut event| {
                    if event.event_name() == "filtered"
                        && event.properties()["$screen_name"] == "Library"
                    {
                        event.remove_prop("$screen_name");
                        event.remove_prop("rune_window");
                    }
                    Some(event)
                });
            }),
    );
    rt.set_live_visible(false);
    rt.update(|s, _| s.page = "Intermediate".into());
    rt.update(|s, _| s.page = "Library".into());
    rt.set_live_visible(true);
    rt.state.analytics.capture("filtered");
    rt.state.analytics.capture("normal");
    let events = received(&rt, &project);
    let screens = props(&events, "$screen");
    assert_eq!(screens.len(), 2, "{screens:?}");
    assert_eq!(screens[1]["$screen_name"], "Library");
    assert_eq!(screens[1]["rune_previous_screen"], "Editor");
    let filtered = props(&events, "filtered")[0];
    assert!(filtered.get("$screen_name").is_none());
    assert!(filtered.get("rune_window").is_none());
    assert_eq!(props(&events, "normal")[0]["$screen_name"], "Library");
}

#[test]
fn disabling_automatic_screens_keeps_the_original_sdk_behavior() {
    let project = Project::new();
    let mut rt = desktop(
        project
            .options()
            .screen_resolver(|_: &State| panic!("disabled resolver"))
            .track_screens(false)
            .initial_screen("Home"),
    );
    rt.frame(0.);
    rt.state.analytics.screen("Home");
    rt.state.analytics.capture("action");
    let events = received(&rt, &project);
    assert_eq!(props(&events, "$screen").len(), 2);
    assert_eq!(props(&events, "action")[0]["$screen_name"], "Home");
    assert!(
        events
            .iter()
            .all(|e| e["properties"].get("rune_window").is_none())
    );
}

#[test]
fn a_blank_or_panicking_resolver_does_not_break_rune_or_forget_the_previous_route() {
    let project = Project::new();
    let mut rt = desktop(
        project
            .options()
            .screen_resolver(|s: &State| match s.page.as_str() {
                "Broken" => panic!("failed to resolve"),
                name => name,
            }),
    );
    for page in [" ", "Broken", "Editor", "Library"] {
        rt.update(|s, _| s.page = page.into());
    }
    let events = received(&rt, &project);
    let screens = props(&events, "$screen");
    assert_eq!(screens.len(), 2);
    assert_eq!(screens[1]["$screen_name"], "Library");
    assert_eq!(screens[1]["rune_previous_screen"], "Editor");
}

#[cfg(feature = "session-replay")]
#[test]
fn subtree_readback_does_not_survive_a_round_trip_to_the_same_screen_name() {
    use posthog_rune::Replay;
    let project = Project::new();
    let replay = Replay::new("save", (160, 36));
    let mut rt = desktop(
        project
            .options()
            .screen_resolver(|s: &State| &s.page)
            .configure(|c| c.session_replay.throttle_delay = std::time::Duration::ZERO)
            .session_replay(replay.clone()),
    );
    wait_until(|| rt.state.analytics.session_replay().is_active());
    rt.update(|s, tx| replay.capture_with_context(&s.analytics, tx).unwrap());
    rt.update(|s, _| s.page = "Other".into());
    rt.update(|s, _| s.page = "Editor".into());
    rt.frame(0.);
    rt.frame(0.);
    assert!(props(&received(&rt, &project), "$snapshot").is_empty());
    rt.update(|s, tx| replay.capture_with_context(&s.analytics, tx).unwrap());
    rt.frame(0.);
    rt.frame(0.);
    let events = received(&rt, &project);
    let frames = props(&events, "$snapshot");
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0]["$screen_name"], "Editor");
    assert_eq!(frames[0]["rune_window"], "main");
}

#[test]
fn combined_turn_hooks_resolve_swapped_state_and_queued_changes() {
    let project = Project::new();
    let mut app = app(project
        .options()
        .window_screen_resolver(|s: &State, _| &s.page))
    .turn_scope_with_key(
        |s, key| {
            if key == Some("inspector") {
                assert_eq!(s.page, "Editor");
                s.page = "Properties".into();
            }
            Analytics::begin_screen_turn(s, key);
        },
        |s, key| {
            Analytics::end_screen_turn(s, key);
            if key == Some("inspector") {
                s.page = "Editor".into();
            }
        },
    );
    app.shared_window(inspector());
    let handle = app.handle();
    let mut rt = app.headless_runtime(SIZE, Env::default());
    rt.frame(0.);
    rt.with_window("inspector", |w| w.frame(0.)).unwrap();
    assert_eq!(rt.state.page, "Editor");
    let mut event = Capture::new("inspector_loaded");
    event
        .properties
        .insert("rune_window".into(), "inspector".into());
    rt.state.analytics.capture(event);
    assert!(rt.request_close_window("inspector"));
    handle.update(|s, _| s.page = "Queued".into());
    rt.frame(0.);
    let events = received(&rt, &project);
    assert_eq!(
        props(&events, "inspector_loaded")[0]["$screen_name"],
        "Properties"
    );
    let screens = props(&events, "$screen");
    assert_eq!(screens.len(), 3, "{screens:?}");
    assert_eq!(screens[1]["$screen_name"], "Properties");
    assert_eq!(screens[2]["$screen_name"], "Queued");
    assert_eq!(screens[2]["rune_previous_screen"], "Editor");
}

#[test]
fn automatic_window_names_and_direct_shutdown_work_without_a_resolver() {
    let project = Project::new();
    let mut app = app(project.options().track_screens(true));
    app.shared_window(inspector());
    let mut rt = app.headless_runtime(SIZE, Env::default());
    rt.frame(0.);
    rt.with_window("inspector", |w| w.frame(0.)).unwrap();
    rt.state.analytics.shutdown_blocking(None);
    let events = project.events();
    for name in ["$screen", "rune_screen_leave"] {
        let rows = props(&events, name);
        assert_eq!(rows.len(), 2, "{rows:?}");
        for key in ["main", "inspector"] {
            assert!(
                rows.iter()
                    .any(|props| props["rune_window"] == key && props["$screen_name"] == key)
            );
        }
    }
}

#[test]
fn primary_close_finishes_without_quit_and_retained_windows_restart_on_show() {
    let project = Project::new();
    let mut app = app(project.options().track_screens(true));
    let handle = app.shared_window(inspector().keep_running());
    let mut rt = app.headless_runtime(SIZE, Env::default());
    rt.frame(0.);
    rt.with_window("inspector", |w| w.frame(0.)).unwrap();
    assert!(rt.request_close_window("inspector"));
    assert_eq!(props(&received(&rt, &project), "$screen").len(), 2);
    handle.open();
    rt.frame(0.);
    rt.with_window("inspector", |w| w.frame(0.)).unwrap();
    assert_eq!(rt.request_close(), rune::CloseResponse::Close);
    let events = received(&rt, &project);
    let screens = props(&events, "$screen");
    assert_eq!(screens.len(), 3, "{screens:?}");
    assert_eq!(screens[2]["rune_window"], "inspector");
    assert!(screens[2].get("rune_previous_screen").is_none());
    let exits = props(&events, "rune_screen_leave");
    assert_eq!(exits.len(), 2, "{exits:?}");
    assert_eq!(exits[0]["rune_window"], "inspector");
    assert_eq!(exits[1]["rune_window"], "main");
}
