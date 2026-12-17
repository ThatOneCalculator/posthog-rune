use super::*;
use posthog_rune::Replay;
use posthog_rune::stateful::{FrameLayout, PixelFormat, SubmitOutcome};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

pub(super) fn submit(client: &Analytics, project: &Project) -> Vec<Value> {
    let recorder = client.session_replay();
    let mut frame = recorder
        .begin_frame(FrameLayout::new(32, 16, 128, PixelFormat::Bgra8888))
        .unwrap();
    frame.pixels_mut().fill(255);
    assert_eq!(recorder.submit_frame(frame), SubmitOutcome::Accepted);
    client.flush_blocking();
    let events = project.events();
    let frame = events
        .iter()
        .rev()
        .find(|e| e["event"] == "$snapshot")
        .unwrap();
    let records = frame["properties"]["$snapshot_data"].as_array().unwrap();
    assert_eq!(records[0]["type"], 4);
    assert_eq!(records[1]["type"], 2);
    records
        .iter()
        .skip(2)
        .map(|r| {
            assert_eq!(r["type"], 6);
            assert!(r["timestamp"].as_u64().unwrap() <= records[0]["timestamp"].as_u64().unwrap());
            assert_eq!(r["data"]["plugin"], "rrweb/console@1");
            r["data"]["payload"].clone()
        })
        .collect()
}

fn options(project: &Project) -> PostHog {
    project
        .options()
        .configure(|c| c.session_replay.throttle_delay = Duration::ZERO)
        .session_replay(Replay::new("demo", (32, 16)).capture_console(true))
}

#[cfg(feature = "logs")]
#[test]
fn rate_limited_structured_log_still_reaches_the_replay_console() {
    let project = Project::new();
    let rt = desktop(
        options(&project)
            .logs(true)
            .log_rate_limit(1, Duration::from_secs(60)),
    );
    let a = &rt.state;
    wait_until(|| a.session_replay().is_active());
    assert_eq!(
        a.capture_log(info("both")),
        LogOutcome {
            structured: true,
            console: true
        }
    );
    assert_eq!(
        a.capture_log(info("replay only")),
        LogOutcome {
            structured: false,
            console: true
        }
    );
    let messages = submit(a, &project);
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[1]["payload"], "replay only");
    assert_eq!(records(&project).len(), 1);
    assert_eq!(a.log_stats().rate_limited, 1);
}

#[test]
fn replay_alone_has_no_console_and_structured_fields_never_enter_snapshots() {
    let project = Project::new();
    let rt = desktop(project.options().session_replay(Replay::window()));
    wait_until(|| rt.state.session_replay().is_active());
    assert_eq!(
        rt.state.capture_log(info("not configured")),
        LogOutcome::default()
    );
    assert!(submit(&rt.state, &project).is_empty());

    let inspected = Arc::new(AtomicUsize::new(0));
    let observed = inspected.clone();
    let rt = desktop(options(&project).configure(|config| {
        config.before_send(move |event| {
            if event.event_name() == "$snapshot" {
                let records = event.properties()["$snapshot_data"].as_array().unwrap();
                observed.fetch_add(records.len() - 2, Ordering::Relaxed);
                assert!(
                    !event.properties()["$snapshot_data"]
                        .to_string()
                        .contains("private")
                );
            }
            Some(event)
        });
    }));
    let a = &rt.state;
    wait_until(|| a.session_replay().is_active());
    assert!(a.register_for_session([("session_only".into(), true.into())].into()));
    let outcome = a.capture_log(
        info("public")
            .target("private")
            .trace_id("4bf92f3577b34da6a3ce929d0e0e4736")
            .span_id("00f067aa0ba902b7")
            .trace_flags(1)
            .attribute("private", "private"),
    );
    assert!(outcome.console && !outcome.structured);
    assert_eq!(
        submit(a, &project),
        vec![serde_json::json!({"level":"info","payload":"public"})]
    );
    assert!(submit(a, &project).is_empty());
    assert_eq!(inspected.load(Ordering::Relaxed), 1);
    assert!(project.events().iter().all(|e| e["event"] == "$snapshot"));
    assert!(
        project
            .events()
            .iter()
            .all(|e| e["properties"].get("session_only").is_none())
    );
}

#[test]
fn hidden_stopped_or_out_of_session_messages_are_excluded() {
    let project = Project::new();
    let rt = desktop(options(&project));
    let a = &rt.state;
    wait_until(|| a.session_replay().is_active());
    assert!(a.capture_log(info("before hide")).console);
    a.replay_visibility_changed(false);
    assert!(!a.capture_log(info("hidden")).console);
    a.replay_visibility_changed(true);
    assert!(submit(a, &project).is_empty());
    a.session_replay().stop();
    assert!(!a.capture_log(info("stopped")).console);
    a.session_replay().start();
    assert!(a.capture_log(info("previous session")).console);
    a.end_session();
    a.start_session();
    assert!(submit(a, &project).is_empty());
    assert!(a.capture_log(info("anonymous")).console);
    a.identify("test-user");
    assert!(submit(a, &project).is_empty());
    assert!(a.capture_log(info("pending")).console);
    a.opt_out();
    assert!(!a.capture_log(info("opted out")).console);
    a.opt_in();
    a.session_replay().start();
    assert!(a.capture_log(info("allowed")).console);
    let messages = submit(a, &project);
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["payload"], "allowed");
}

#[test]
fn pending_console_is_bounded_and_unicode_safe() {
    let project = Project::new();
    let rt = desktop(options(&project).log_level(LevelFilter::Trace));
    let a = &rt.state;
    wait_until(|| a.session_replay().is_active());
    for i in 0..65 {
        assert!(a.capture_log(info(&i.to_string())).console);
    }
    assert!(
        a.capture_log(LogRecord::new(Level::Error, "🍂".repeat(2001)))
            .console
    );
    let messages = submit(a, &project);
    assert_eq!(messages.len(), 64);
    assert_eq!(messages[0]["payload"], "2");
    assert_eq!(messages[63]["level"], "error");
    assert_eq!(
        messages[63]["payload"],
        format!("{}...[truncated]", "🍂".repeat(2000))
    );
}
