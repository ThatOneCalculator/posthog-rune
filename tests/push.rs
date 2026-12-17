#![cfg(feature = "push")]

#[cfg(target_os = "linux")]
#[path = "push/linux.rs"]
mod linux;
#[path = "push/subscriptions.rs"]
mod subscriptions;
mod support;

use posthog_rune::rune_notify::{Click, Permission};
use posthog_rune::stateful::{CaptureOutcome, Persistence, PersonProfiles};
use posthog_rune::{Analytics, PostHog, PostHogAppExt, PushOpen, PushSubscriptionStatus as Status};
use rune::{App, AppSpec, Env, Runtime, el};
use serde_json::{Value, json};
use std::time::Duration;
use support::{Project, wait_until};

const TIMEOUT: Duration = Duration::from_secs(4);
const SIZE: (f32, f32) = (140., 80.);

fn desktop(options: PostHog) -> Runtime<Analytics> {
    let spec = AppSpec::new("Push", SIZE, Analytics::default, |_, _| el());
    let mut rt = App::new(spec)
        .posthog(options.reactive_flags(false))
        .headless_runtime_with_on_ready(SIZE, Env::default());
    rt.frame(0.);
    rt
}

#[test]
fn clicks_map_only_attribution_and_action_and_keep_sdk_context() {
    let project = Project::new();
    let rt = desktop(
        project
            .options()
            .track_screens(true)
            .initial_screen("Inbox"),
    );
    let a = &rt.state;
    let attribution = json!({
        "workflow_id":"workflow", "action_id":"step", "invocation_id":"run",
        "parent_run_id":"batch", "count":2,
    });
    let mut click = Click {
        id: "private-delivery-id".into(),
        info: vec![
            ("posthog".into(), attribution.to_string()),
            ("rune.action".into(), "reply".into()),
            ("rune.input.reply".into(), "private-reply".into()),
            ("rune.activation_token".into(), "private-token".into()),
            ("body".into(), "private-body".into()),
            ("unrelated".into(), "private-info".into()),
        ],
    };
    assert!(matches!(
        a.capture_push_notification_opened(&click),
        CaptureOutcome::Accepted { .. }
    ));
    let raw = || PushOpen::new().payload(json!({"posthog":attribution}));
    assert_eq!(
        a.clone().capture_push_notification_opened(raw()),
        CaptureOutcome::Dropped
    );
    assert_eq!(
        a.capture_push_notification_opened(&click),
        CaptureOutcome::Dropped
    );
    click.id = "another-delivery".into();
    assert!(matches!(
        a.capture_push_notification_opened(click),
        CaptureOutcome::Accepted { .. }
    ));
    a.flush_blocking();
    let events = project.events();
    let opens: Vec<_> = events
        .iter()
        .filter(|e| e["event"] == "$push_notification_opened")
        .collect();
    assert_eq!(opens.len(), 2);
    for event in opens {
        let p = &event["properties"];
        assert_eq!(p["$notification_action"], "reply");
        for (key, value) in attribution.as_object().unwrap() {
            assert_eq!(p[format!("$notification_{key}")], *value);
        }
        assert_eq!(event["session_id"], a.get_session_id().unwrap().to_string());
        assert_eq!(p["$screen_name"], "Inbox");
        assert!(!event.to_string().contains("private-"));
    }
}

#[test]
fn raw_fields_match_ios_and_unattributed_clicks_are_never_deduplicated() {
    let project = Project::new();
    let rt = desktop(project.options());
    let a = &rt.state;
    let open =
        |step| {
            PushOpen::new().title("Message").subtitle("New").body("Ready")
        .action("com.apple.UNNotificationDefaultActionIdentifier")
        .payload(json!({"posthog":{"invocation_id":"same","action_id":step},"do_not_forward":true}))
        };
    a.capture_push_notification_opened(open("first"));
    a.capture_push_notification_opened(open("second"));
    assert_eq!(
        a.capture_push_notification_opened(open("second")),
        CaptureOutcome::Dropped
    );
    for _ in 0..2 {
        a.capture_push_notification_opened(Click {
            id: "local".into(),
            info: vec![("posthog".into(), "invalid-json".into())],
        });
        a.capture_push_notification_opened(
            PushOpen::new()
                .action("")
                .title("")
                .payload(json!({"posthog":"[]"})),
        );
    }
    a.flush_blocking();
    let events = project.events();
    assert_eq!(events.len(), 6);
    let props = &events[0]["properties"];
    assert_eq!(props["$notification_title"], "Message");
    assert_eq!(props["$notification_subtitle"], "New");
    assert_eq!(props["$notification_body"], "Ready");
    assert_eq!(props["$notification_action_id"], "first");
    assert_eq!(events[1]["properties"]["$notification_action_id"], "second");
    for event in events {
        assert!(event["properties"].get("$notification_action").is_none());
        assert!(!event.to_string().contains("do_not_forward"));
    }
}

#[test]
fn opens_respect_consent_and_filters_and_subscriptions_are_opt_in() {
    let project = Project::new();
    let rt = desktop(
        project
            .options()
            .opt_out_by_default(true)
            .configure(|config| {
                config.before_send(|event| {
                    (event.properties().get("$notification_body").is_none()).then_some(event)
                });
            }),
    );
    let a = &rt.state;
    assert_eq!(a.push_subscription_status(), Status::Disabled);
    assert_eq!(
        a.capture_push_notification_opened(Click::default()),
        CaptureOutcome::OptedOut
    );
    a.opt_in();
    assert!(!a.register_push_notification_token("device"));
    assert!(!a.unregister_push_notification_token());
    assert_eq!(
        a.capture_push_notification_opened(PushOpen::new().body("drop")),
        CaptureOutcome::Dropped
    );
    assert!(matches!(
        a.capture_push_notification_opened(Click::default()),
        CaptureOutcome::Accepted { .. }
    ));
    a.flush_blocking();
    assert_eq!(project.events().len(), 1);
    assert_eq!(
        Analytics::default().capture_push_notification_opened(Click::default()),
        CaptureOutcome::Disabled
    );
}

#[test]
fn identifying_from_the_click_handler_does_not_count_the_same_tap_twice() {
    let project = Project::new();
    let rt = desktop(project.options());
    let a = &rt.state;
    let open = || PushOpen::new().payload(json!({"posthog":{"invocation_id":"tap"}}));
    assert!(matches!(
        a.capture_push_notification_opened(open()),
        CaptureOutcome::Accepted { .. }
    ));
    a.identify("alice");
    a.opt_in();
    assert_eq!(
        a.capture_push_notification_opened(open()),
        CaptureOutcome::Dropped
    );
    a.reset();
    assert!(matches!(
        a.capture_push_notification_opened(open()),
        CaptureOutcome::Accepted { .. }
    ));
}

#[test]
fn concurrent_reports_share_one_bounded_window() {
    let project = Project::new();
    let rt = desktop(project.options());
    let a = &rt.state;
    let open = |n| PushOpen::new().payload(json!({"posthog":{"invocation_id":format!("run-{n}")}}));
    std::thread::scope(|scope| {
        for _ in 0..10 {
            scope.spawn(|| a.capture_push_notification_opened(open(0)));
        }
    });
    a.flush_blocking();
    assert_eq!(project.events().len(), 1);
    for n in 1..=20 {
        a.capture_push_notification_opened(open(n));
    }
    assert!(matches!(
        a.capture_push_notification_opened(open(0)),
        CaptureOutcome::Accepted { .. }
    ));
}
