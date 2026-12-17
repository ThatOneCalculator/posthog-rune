//! Exercise real rune-notify D-Bus dispatch without touching the user's bus.
use super::*;
use posthog_rune::{PostHogState, rune_notify};
use rune_dbus::{
    CallContext, Connection, DbusDecode, Decoder, EncodedBody, Interface, MethodError, VarDict, fdo,
};
use std::process::Command;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const ID: u32 = 73;

struct Notifications(Arc<AtomicBool>);

impl Interface for Notifications {
    fn name(&self) -> &'static str {
        NAME
    }

    fn call(
        &self,
        _: &CallContext<'_>,
        member: &str,
        args: &mut Decoder<'_>,
    ) -> Result<EncodedBody, MethodError> {
        match member {
            "GetCapabilities" => Ok(EncodedBody::encode(&(vec!["actions", "body"],)).unwrap()),
            "Notify" => {
                let _app = String::decode(args)?;
                let _replaces = u32::decode(args)?;
                let _icon = String::decode(args)?;
                assert_eq!(String::decode(args)?, "Private title");
                assert_eq!(String::decode(args)?, "Private preview");
                let actions = Vec::<String>::decode(args)?;
                assert!(actions.contains(&"read".to_string()));
                let _hints = VarDict::decode(args)?;
                let _expires = i32::decode(args)?;
                self.0.store(true, Ordering::Release);
                Ok(EncodedBody::encode(&(ID,)).unwrap())
            }
            _ => Err(MethodError::unknown_method(member)),
        }
    }
}

#[derive(Default)]
struct State {
    analytics: Analytics,
    clicks: Vec<Click>,
}

impl PostHogState for State {
    fn analytics(&mut self) -> &mut Analytics {
        &mut self.analytics
    }
    fn on_notification_click(&mut self, click: Click, _: &mut rune::Tx) {
        self.clicks.push(click);
    }
}

#[test]
fn notification_click_reaches_the_app_and_respects_consent() {
    const MARKER: &str = "POSTHOG_RUNE_TEST_PARENT_BUS";
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap_or_default();
    let Ok(parent_bus) = std::env::var(MARKER) else {
        let child = Command::new("dbus-run-session")
            .arg("--")
            .arg(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "linux::notification_click_reaches_the_app_and_respects_consent",
            ])
            .env(MARKER, address)
            .env_remove("FLATPAK_ID")
            .status()
            .expect("install dbus-run-session to test notification clicks");
        assert!(child.success());
        return;
    };
    assert!(!address.is_empty() && address != parent_bus);
    let bus = Connection::session().unwrap();
    assert_eq!(
        bus.request_name(NAME, fdo::REQUEST_NAME_DO_NOT_QUEUE, TIMEOUT)
            .unwrap(),
        fdo::REQUEST_NAME_REPLY_PRIMARY_OWNER
    );
    let posted = Arc::new(AtomicBool::new(false));
    assert!(bus.serve_at(PATH, Notifications(posted.clone())));

    let project = Project::new();
    let spec = AppSpec::new("Notifications", SIZE, State::default, |_, _| el());
    let mut rt = App::new(spec)
        .posthog(
            project
                .options()
                .capture_push_notification_opened(true)
                .push_subscriptions("test")
                .watch_push_permission(true)
                .reactive_flags(false),
        )
        .headless_runtime_with_on_ready(SIZE, Env::default());
    rt.frame(0.);
    wait_until(|| {
        bus.pump_incoming().unwrap();
        rune_notify::available() && rt.state.analytics.push_subscription_status() == Status::Idle
    });
    let notification = rune_notify::Notification::new("toast-id", "Private title")
        .body("Private preview")
        .info("thread", "Private route")
        .info(
            "posthog",
            json!({"invocation_id":"test-run","workflow_id":"workflow"}).to_string(),
        )
        .action("read", "Mark as read");
    assert!(rune_notify::post(&notification));
    wait_until(|| {
        bus.pump_incoming().unwrap();
        posted.load(Ordering::Acquire)
    });
    for n in 1..=3 {
        if n == 3 {
            rt.state.analytics.opt_out();
        }
        bus.emit_signal(
            None,
            PATH,
            NAME,
            "ActivationToken",
            &(ID, "Private activation"),
        )
        .unwrap();
        bus.emit_signal(None, PATH, NAME, "ActionInvoked", &(ID, "read"))
            .unwrap();
        wait_until(|| {
            rt.frame(0.);
            rt.state.clicks.len() == n
        });
        let click = &rt.state.clicks[n - 1];
        assert_eq!(click.id, "toast-id");
        assert_eq!(click.activation_token(), Some("Private activation"));
        assert_eq!(click.get("thread"), Some("Private route"));
    }
    rt.state.analytics.flush_blocking();
    let events = project.events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["event"], "$push_notification_opened");
    assert_eq!(events[0]["properties"]["$notification_action"], "read");
    assert_eq!(
        events[0]["properties"]["$notification_workflow_id"],
        "workflow"
    );
    assert!(!events[0].to_string().contains("Private"));
}
