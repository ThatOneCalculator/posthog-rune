use super::*;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::thread;
use tiny_http::{Header, Response, Server};

#[derive(Default)]
struct Data {
    config: Value,
    calls: Vec<(String, Value)>,
    replies: VecDeque<(u16, Value)>,
}

struct Channel {
    api: Arc<Server>,
    data: Arc<Mutex<Data>>,
    worker: Option<thread::JoinHandle<()>>,
}

const APP: &str = "com.example.notes";

impl Channel {
    fn new() -> Self {
        let api = Arc::new(Server::http(("127.0.0.1", 0)).unwrap());
        let data = Arc::new(Mutex::new(Data {
            config: json!({"push":{"appIds":[APP]}}),
            ..Data::default()
        }));
        let server = api.clone();
        let sink = data.clone();
        let worker = thread::spawn(move || {
            for mut request in server.incoming_requests() {
                let (code, response) = match request.url() {
                    "/proxy/array/phc_push/config" => (200, sink.lock().unwrap().config.clone()),
                    "/proxy/api/push_subscriptions/" => {
                        let method = request.method().as_str().to_owned();
                        let body =
                            serde_json::from_reader::<_, Value>(request.as_reader()).unwrap();
                        let mut d = sink.lock().unwrap();
                        let result = d
                            .replies
                            .pop_front()
                            .unwrap_or_else(|| (200, json!({"distinct_id":body["distinct_id"]})));
                        d.calls.push((method, body));
                        result
                    }
                    "/proxy/flags/?v=2" => (200, json!({"featureFlags":{}})),
                    "/proxy/i/v1/analytics/events" => {
                        let body: Value = serde_json::from_reader(request.as_reader()).unwrap();
                        assert!(!body.to_string().contains("private-device"));
                        let mut result = json!({"results":{}});
                        for event in body["batch"].as_array().unwrap() {
                            result["results"][event["uuid"].as_str().unwrap()] =
                                json!({"result":"ok"});
                        }
                        (200, result)
                    }
                    _ => (404, json!({})),
                };
                let mut resp = Response::from_string(response.to_string()).with_status_code(code);
                if code == 307 {
                    resp.add_header(
                        Header::from_bytes("Location", "/proxy/api/push_subscriptions/").unwrap(),
                    );
                }
                let _ = request.respond(resp);
            }
        });
        Self {
            api,
            data,
            worker: Some(worker),
        }
    }

    fn options(&self) -> PostHog {
        PostHog::new("phc_push")
            .host(format!("http://{}/proxy/", self.api.server_addr()))
            .configure(|c| {
                c.persistence = Persistence::Memory;
                c.capture_compression = None;
                c.preload_feature_flags = false;
                c.request_timeout = TIMEOUT;
                c.bootstrap_anonymous_id = Some("guest".into());
            })
            .push_subscriptions(APP)
    }

    fn take(&self) -> Vec<(String, Value)> {
        std::mem::take(&mut self.data.lock().unwrap().calls)
    }

    fn reply(&self, code: u16, value: Value) {
        self.data.lock().unwrap().replies.push_back((code, value));
    }
}

impl Drop for Channel {
    fn drop(&mut self) {
        self.api.unblock();
        if let Err(e) = self.worker.take().unwrap().join()
            && !thread::panicking()
        {
            std::panic::resume_unwind(e);
        }
    }
}

fn expected(method: &str, id: &str, token: &str) -> (String, Value) {
    (
        method.into(),
        json!({
            "distinct_id":id, "device_token":token,
            "platform":std::env::consts::OS, "app_id":APP, "api_key":"phc_push",
        }),
    )
}

fn check(a: &Analytics, status: Status) {
    assert!(
        a.flush_push_blocking(TIMEOUT),
        "{:?}",
        a.push_subscription_status()
    );
    assert_eq!(a.push_subscription_status(), status);
}

#[test]
fn token_lifecycle_uses_the_current_identity_and_unregisters_previous_bindings() {
    let channel = Channel::new();
    let rt = desktop(channel.options());
    let a = &rt.state;
    assert!(!a.register_push_notification_token("   "));
    assert!(!a.register_apns_token(&[]));
    check(a, Status::Idle);
    assert!(a.register_apns_token(&[0, 10, 239, 255]));
    check(a, Status::Registered);
    let token = "000aefff";
    assert_eq!(channel.take(), vec![expected("POST", "guest", token)]);
    assert!(a.register_push_notification_token(token));
    a.flush_blocking();
    assert!(channel.take().is_empty());
    a.identify("alice");
    check(a, Status::Registered);
    assert_eq!(
        channel.take(),
        vec![
            expected("DELETE", "guest", token),
            expected("POST", "alice", token)
        ]
    );
    a.identify("alice");
    assert!(a.clone().register_push_notification_token("private-device"));
    check(a, Status::Registered);
    assert_eq!(
        channel.take(),
        vec![
            expected("DELETE", "alice", token),
            expected("POST", "alice", "private-device")
        ]
    );
    a.reset();
    let guest = a.get_distinct_id();
    assert_ne!(guest, "alice");
    check(a, Status::Registered);
    assert_eq!(
        channel.take(),
        vec![
            expected("DELETE", "alice", "private-device"),
            expected("POST", &guest, "private-device")
        ]
    );
    assert!(a.unregister_push_notification_token());
    check(a, Status::Idle);
    assert_eq!(
        channel.take(),
        vec![expected("DELETE", &guest, "private-device")]
    );
    a.shutdown_blocking(None);
    assert_eq!(a.push_subscription_status(), Status::Closed);
    assert!(!a.register_push_notification_token("late"));
}

#[test]
fn permission_and_analytics_consent_are_independent() {
    let channel = Channel::new();
    let rt = desktop(channel.options().opt_out_by_default(true));
    let a = &rt.state;
    assert!(!a.register_push_notification_token("not-consented"));
    a.opt_in();
    a.set_push_permission(Permission::NotDetermined);
    assert!(a.register_push_notification_token("test"));
    check(a, Status::Paused);
    a.set_push_permission(Permission::Unavailable);
    check(a, Status::Paused);
    assert!(channel.take().is_empty());
    a.set_push_permission(Permission::Provisional);
    check(a, Status::Registered);
    a.set_push_permission(Permission::Allowed);
    a.set_push_permission(Permission::Unavailable);
    check(a, Status::Registered);
    a.set_push_permission(Permission::Denied);
    check(a, Status::Paused);
    a.set_push_permission(Permission::Allowed);
    check(a, Status::Registered);
    a.opt_out();
    check(a, Status::Paused);
    assert!(!a.register_push_notification_token("not-consented"));
    a.opt_in();
    check(a, Status::Registered);
    a.reset();
    check(a, Status::Paused);
    assert_eq!(
        channel.take(),
        ["POST", "DELETE", "POST", "DELETE", "POST", "DELETE"]
            .map(|m| expected(m, "guest", "test"))
    );
}

#[test]
fn never_profiles_and_blank_channels_disable_registration() {
    let channel = Channel::new();
    for config in [
        channel
            .options()
            .configure(|c| c.person_profiles = PersonProfiles::Never),
        channel.options().push_subscriptions(" "),
    ] {
        let rt = desktop(config);
        assert_eq!(rt.state.push_subscription_status(), Status::Disabled);
        assert!(!rt.state.register_push_notification_token("test"));
    }
    assert!(channel.take().is_empty());
}

#[test]
fn disabled_channel_is_reported_and_rechecked_even_after_http_success() {
    let channel = Channel::new();
    let config = |value| channel.data.lock().unwrap().config = value;
    config(json!({"push":{"appIds":["other-channel"]}}));
    let rt = desktop(channel.options());
    let a = &rt.state;
    a.register_push_notification_token("test");
    check(a, Status::NoChannel);
    assert!(channel.take().is_empty());
    config(json!({})); // Older self-hosted versions do not publish appIds.
    channel.reply(200, json!({"stored":false,"push_enabled":false}));
    a.refresh_push_subscriptions();
    check(a, Status::NoChannel);
    assert_eq!(channel.take(), vec![expected("POST", "guest", "test")]);
    config(json!({"push":{"appIds":[APP]}}));
    a.refresh_push_subscriptions();
    check(a, Status::Registered);
    assert_eq!(channel.take(), vec![expected("POST", "guest", "test")]);
    config(json!({"push":{"appIds":[]}}));
    a.refresh_push_subscriptions();
    check(a, Status::NoChannel);
    a.unregister_push_notification_token();
    check(a, Status::Idle);
    assert_eq!(channel.take(), vec![expected("DELETE", "guest", "test")]);
}

#[test]
fn credentials_refresh_after_unauthorized_and_redirects_are_never_followed() {
    let channel = Channel::new();
    let counter = std::sync::atomic::AtomicU32::new(0);
    let rt = desktop(channel.options().push_identity_provider(move |id, app| {
        let n = counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Some(format!("signed-{id}-{app}-{n}"))
    }));
    let a = &rt.state;
    channel.reply(401, json!({}));
    a.register_push_notification_token("test");
    check(a, Status::Registered);
    let calls = channel.take();
    assert_eq!(calls.len(), 2);
    for (n, (_, body)) in calls.iter().enumerate() {
        assert_eq!(body["identity_token"], format!("signed-guest-{APP}-{n}"));
    }
    channel.reply(307, json!({}));
    a.unregister_push_notification_token();
    assert!(!a.flush_push_blocking(TIMEOUT));
    assert_eq!(a.push_subscription_status(), Status::Failed);
    let calls = channel.take();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "DELETE");
    assert_eq!(
        calls[0].1["identity_token"],
        format!("signed-guest-{APP}-2")
    );
    a.refresh_push_subscriptions();
    check(a, Status::Idle);
}

#[test]
fn registration_retries_transient_errors_without_duplicating_the_request_on_flush() {
    let channel = Channel::new();
    let rt = desktop(channel.options());
    let a = &rt.state;
    channel.reply(503, json!({}));
    a.register_push_notification_token("test");
    assert!(!a.flush_push_blocking(TIMEOUT));
    assert_eq!(a.push_subscription_status(), Status::Retrying);
    a.register_push_notification_token("test");
    wait_until(|| a.push_subscription_status() == Status::Registered);
    assert_eq!(channel.take(), vec![expected("POST", "guest", "test"); 2]);
}

#[test]
fn disk_survives_restart_and_an_offline_opt_out_retries_only_removal() {
    let channel = Channel::new();
    let dir = tempfile::tempdir().unwrap();
    let launch = || {
        desktop(
            channel
                .options()
                .configure(|cfg| cfg.persistence = Persistence::Directory(dir.path().to_owned()))
                .push_identity_provider(|_, _| Some("never-write-this-credential".into())),
        )
    };
    {
        let rt = launch();
        assert!(rt.state.register_push_notification_token("private-device"));
        rt.state.shutdown_blocking(None);
        assert_eq!(channel.take().len(), 1);
    }
    let state_file = std::fs::read_dir(dir.path().join("posthog-rune-push"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let saved = std::fs::read_to_string(&state_file).unwrap();
    assert!(saved.contains("private-device"));
    assert!(!saved.contains("never-write-this-credential"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            state_file.metadata().unwrap().permissions().mode() & 0o077,
            0
        );
    }
    {
        let rt = launch();
        check(&rt.state, Status::Registered);
        assert!(channel.take().is_empty());
        channel.reply(503, json!({}));
        rt.state.opt_out();
        assert!(!rt.state.flush_push_blocking(TIMEOUT));
        rt.state.shutdown_blocking(None);
        let calls = channel.take();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "DELETE");
    }
    {
        let rt = launch();
        check(&rt.state, Status::Paused);
        let calls = channel.take();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "DELETE");
        assert_eq!(calls[0].1["distinct_id"], "guest");
        rt.state.unregister_push_notification_token();
        rt.state.shutdown_blocking(None);
        assert!(
            !std::fs::read_to_string(&state_file)
                .unwrap()
                .contains("private-device")
        );
    }
}

#[test]
fn switching_channels_discards_even_an_unregistered_device_token() {
    let channel = Channel::new();
    let dir = tempfile::tempdir().unwrap();
    let launch = |app| {
        desktop(
            channel
                .options()
                .push_subscriptions(app)
                .configure(|cfg| cfg.persistence = Persistence::Directory(dir.path().to_owned())),
        )
    };
    channel.data.lock().unwrap().config = json!({"push":{"appIds":[]}});
    {
        let rt = launch(APP);
        rt.state.register_push_notification_token("old-token");
        check(&rt.state, Status::NoChannel);
        rt.state.shutdown_blocking(None);
    }
    channel.data.lock().unwrap().config = json!({"push":{"appIds":[APP, "other"]}});
    for app in ["other", APP] {
        let rt = launch(app);
        check(&rt.state, Status::Idle);
        rt.state.shutdown_blocking(None);
    }
    assert!(channel.take().is_empty());
}

#[test]
fn signing_out_during_identity_verification_cancels_an_unsent_token() {
    let channel = Channel::new();
    let (started, ready) = std::sync::mpsc::channel();
    let (resume, wait) = std::sync::mpsc::channel();
    let wait = Mutex::new(wait);
    let rt = desktop(channel.options().push_identity_provider(move |user, _| {
        started.send(user.to_string()).unwrap();
        wait.lock().unwrap().recv_timeout(TIMEOUT).unwrap();
        Some("signed".into())
    }));
    let a = &rt.state;
    assert!(a.register_push_notification_token("private-device"));
    assert_eq!(ready.recv_timeout(TIMEOUT).unwrap(), "guest");
    a.opt_out();
    assert!(!a.flush_push_blocking(Duration::ZERO));
    resume.send(()).unwrap();
    check(a, Status::Paused);
    assert!(channel.take().is_empty());
}

#[test]
fn shutdown_times_out_a_stalled_provider_and_discards_its_late_signature() {
    let channel = Channel::new();
    let (started, ready) = std::sync::mpsc::channel();
    let (resume, wait) = std::sync::mpsc::channel();
    let wait = Mutex::new(wait);
    let rt = desktop(channel.options().push_identity_provider(move |_, _| {
        started.send(()).unwrap();
        wait.lock().unwrap().recv_timeout(TIMEOUT).unwrap();
        Some("signed".into())
    }));
    let a = &rt.state;
    assert!(a.register_push_notification_token("private-device"));
    ready.recv_timeout(TIMEOUT).unwrap();
    let start = std::time::Instant::now();
    a.shutdown_blocking(Some(Duration::from_millis(35)));
    assert!(start.elapsed() < TIMEOUT / 2);
    assert_eq!(a.push_subscription_status(), Status::Closed);
    resume.send(()).unwrap();
    // The provider owns the only sender. Wait for the worker to drop it
    // before checking that no registration slipped through after shutdown.
    assert_eq!(
        ready.recv_timeout(TIMEOUT),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
    );
    assert!(channel.take().is_empty());
}

#[test]
fn anonymous_rejection_does_not_block_an_authenticated_registration() {
    let channel = Channel::new();
    channel.reply(401, json!({"error":"identity_verification_failed"}));
    let rt = desktop(channel.options());
    let a = &rt.state;
    a.register_push_notification_token("test");
    assert!(!a.flush_push_blocking(TIMEOUT));
    assert_eq!(a.push_subscription_status(), Status::Failed);
    a.identify("alice");
    check(a, Status::Registered);
    assert_eq!(
        channel.take(),
        vec![
            expected("POST", "guest", "test"),
            expected("POST", "alice", "test")
        ]
    );
}
