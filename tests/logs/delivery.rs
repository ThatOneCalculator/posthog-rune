use super::*;
use posthog_rune::LogStats;
use posthog_rune::stateful::{Persistence, SessionMode};
use serde_json::json;
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::Instant;
use tiny_http::{Header, Request, Response, Server};

#[test]
fn default_rate_limit_survives_flush_and_zero_disables_it() {
    let project = Project::new();
    for capped in [true, false] {
        let options = project.options().logs(true).configure(|c| {
            c.flush_at = 250;
            c.max_batch_size = 250;
        });
        let rt = desktop(if capped {
            options
        } else {
            options.log_rate_limit(0, Duration::from_secs(10))
        });
        let a = &rt.state;
        for _ in 0..500 {
            assert!(a.capture_log(info("within budget")).structured);
        }
        assert!(a.flush_logs_blocking(Duration::from_secs(5)));
        assert_eq!(a.capture_log(info("one more")).structured, !capped);
        assert_eq!(a.log_stats().rate_limited, u64::from(capped));
        assert_eq!(a.log_stats().dropped, u64::from(capped));
        assert!(a.flush_logs_blocking(Duration::from_secs(5)));
    }
    assert_eq!(records(&project).len(), 1001);
}

#[test]
fn custom_window_reopens_while_the_first_record_is_still_queued() {
    let project = Project::new();
    let window = Duration::from_millis(25);
    let rt = desktop(
        project
            .options()
            .logs(true)
            .log_rate_limit(1, window)
            .configure(|c| {
                c.flush_at = 100;
                c.flush_interval = Duration::from_secs(60);
            }),
    );
    let a = &rt.state;
    let start = Instant::now();
    assert!(a.capture_log(info("first")).structured);
    wait_until(|| a.capture_log(info("next")).structured);
    assert!(start.elapsed() >= window);
    assert_eq!(a.log_stats().sent, 0);
    assert!(a.flush_logs_blocking(Duration::from_secs(2)));
    assert_eq!(records(&project).len(), 2);
}

#[test]
fn only_admitted_records_consume_the_shared_rune_and_manual_budget() {
    let project = Project::new();
    let rt = desktop(
        project
            .options()
            .log_rate_limit(2, Duration::from_secs(60))
            .logs(true)
            .before_log(|r| (r.body != "filtered").then_some(r)),
    );
    let a = &rt.state;
    assert!(!a.capture_log(info("filtered")).structured);
    assert!(!a.capture_log(info(&"x".repeat(65_536))).structured);
    a.rune_logger().log(
        &Record::builder()
            .args(format_args!("facade"))
            .level(Level::Info)
            .build(),
    );
    assert!(a.clone().capture_log(info("manual")).structured);
    a.identify("another-user");
    assert!(!a.capture_log(info("excess")).structured);
    assert!(a.flush_logs_blocking(Duration::from_secs(2)));
    let batch = records(&project);
    assert_eq!(batch.len(), 2);
    assert_eq!(batch[0]["body"]["stringValue"], "facade");
    assert_eq!(batch[1]["body"]["stringValue"], "manual");
    assert_eq!(
        a.log_stats(),
        LogStats {
            accepted: 2,
            sent: 2,
            failed: 0,
            dropped: 2,
            rate_limited: 1,
        }
    );
}

#[test]
fn concurrent_producers_share_one_limit_per_client() {
    let project = Project::new();
    let start = || {
        desktop(
            project
                .options()
                .logs(true)
                .log_rate_limit(17, Duration::from_secs(60)),
        )
    };
    let first = start();
    let second = start();
    let gate = Barrier::new(4);
    thread::scope(|scope| {
        for _ in 0..4 {
            let a = first.state.clone();
            let gate = &gate;
            scope.spawn(move || {
                gate.wait();
                for _ in 0..25 {
                    let _ = a.capture_log(info("concurrent"));
                }
            });
        }
    });
    assert!(second.state.capture_log(info("independent")).structured);
    assert!(first.state.flush_logs_blocking(Duration::from_secs(2)));
    assert!(second.state.flush_logs_blocking(Duration::from_secs(2)));
    assert_eq!(
        first.state.log_stats(),
        LogStats {
            accepted: 17,
            sent: 17,
            failed: 0,
            dropped: 83,
            rate_limited: 83,
        }
    );
    assert_eq!(second.state.log_stats().rate_limited, 0);
    assert_eq!(records(&project).len(), 18);
}

#[test]
fn trace_context_is_filtered_and_exported_as_otlp_fields() {
    const TRACE: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
    const SPAN: &str = "00f067aa0ba902b7";
    let project = Project::new();
    let rt = desktop(project.options().logs(true).before_log(|mut log| {
        match log.body.as_str() {
            "redact" => {
                log.trace_id = None;
                log.span_id = None;
                log.trace_flags = None;
            }
            "facade" => return Some(log.trace_id(TRACE).span_id(SPAN).trace_flags(1)),
            "malformed" => log.span_id = Some("g".repeat(16)),
            _ => {}
        }
        Some(log)
    }));
    let a = &rt.state;
    for record in [
        info("unsampled")
            .trace_id(TRACE.to_uppercase())
            .span_id(SPAN)
            .trace_flags(0),
        info("redact").trace_id(TRACE).span_id(SPAN).trace_flags(1),
        info("malformed").trace_id("0".repeat(32)).span_id(SPAN),
        info("bad length").trace_id(SPAN).span_id(TRACE),
        info("trace only").trace_id(TRACE),
    ] {
        assert!(a.capture_log(record).structured);
    }
    a.rune_logger().log(
        &Record::builder()
            .args(format_args!("facade"))
            .level(Level::Info)
            .build(),
    );
    assert!(a.flush_logs_blocking(Duration::from_secs(2)));
    let batch = records(&project);
    assert_eq!(batch.len(), 6);
    assert_eq!(batch[0]["traceId"], TRACE);
    assert_eq!(batch[0]["spanId"], SPAN);
    assert_eq!(batch[0]["flags"], 0);
    for key in ["traceId", "spanId", "flags"] {
        assert_eq!(attr(&batch[0], key), &Value::Null);
        for record in &batch[1..4] {
            assert!(record.get(key).is_none());
        }
    }
    assert_eq!(batch[4]["traceId"], TRACE);
    assert!(batch[4].get("spanId").is_none());
    assert!(batch[4].get("flags").is_none());
    assert_eq!(batch[5]["traceId"], TRACE);
    assert_eq!(batch[5]["spanId"], SPAN);
    assert_eq!(batch[5]["flags"], 1);
}

#[test]
fn otlp_preserves_types_severity_and_automatic_screen_context() {
    let project = Project::new();
    let rt = desktop(
        project
            .options()
            .logs(true)
            .track_screens(true)
            .initial_screen("Editor")
            .log_service_name("test-editor")
            .log_level(LevelFilter::Trace)
            .configure(|c| {
                c.platform_context
                    .insert("$app_version".into(), "3.14".into());
            }),
    );
    let a = &rt.state;
    let session = a.get_session_id().unwrap().to_string();
    let outcome = a.capture_log(
        info("Saved")
            .target("editor")
            .attribute("sessionId", "untrusted")
            .attribute("posthogDistinctId", "untrusted")
            .attribute("count", 42)
            .attribute("large", u64::MAX)
            .attribute("ok", true)
            .attribute("latency", 1.25)
            .attribute("state", json!({"items":["one",2]})),
    );
    assert!(outcome.structured && !outcome.console);
    a.screen("Settings");
    for level in [Level::Trace, Level::Debug, Level::Warn, Level::Error] {
        assert!(a.capture_log(LogRecord::new(level, "next")).structured);
    }
    a.flush_blocking();
    let events = project.events();
    let envelopes: Vec<_> = events
        .iter()
        .filter(|e| e.get("resourceLogs").is_some())
        .collect();
    assert_eq!(envelopes.len(), 1);
    let resource = &envelopes[0]["resourceLogs"][0];
    assert_eq!(
        attr(&resource["resource"], "service.name")["stringValue"],
        "test-editor"
    );
    assert_eq!(
        attr(&resource["resource"], "service.version")["stringValue"],
        "3.14"
    );
    assert_eq!(resource["scopeLogs"][0]["scope"]["name"], "posthog-rune");
    let batch = records(&project);
    assert_eq!(batch.len(), 5);
    let r = &batch[0];
    assert_eq!(r["body"], json!({"stringValue":"Saved"}));
    assert_eq!(r["timeUnixNano"], r["observedTimeUnixNano"]);
    assert!(r["timeUnixNano"].as_str().unwrap().parse::<u64>().unwrap() > 0);
    assert_eq!(attr(r, "count"), &json!({"intValue":"42"}));
    assert_eq!(attr(r, "large")["stringValue"], u64::MAX.to_string());
    assert_eq!(attr(r, "latency")["doubleValue"], 1.25);
    assert_eq!(attr(r, "ok")["boolValue"], true);
    assert_eq!(
        attr(r, "state")["kvlistValue"]["values"][0]["value"]["arrayValue"]["values"][1]["intValue"],
        "2"
    );
    assert_eq!(attr(r, "sessionId")["stringValue"], session);
    assert_eq!(
        attr(r, "posthogDistinctId")["stringValue"],
        a.get_distinct_id()
    );
    assert_eq!(attr(r, "screen.name")["stringValue"], "Editor");
    assert_eq!(attr(r, "rune_window")["stringValue"], "main");
    assert_eq!(attr(&batch[1], "screen.name")["stringValue"], "Settings");
    for (record, (level, num)) in batch.iter().zip([
        ("INFO", 9),
        ("TRACE", 1),
        ("DEBUG", 5),
        ("WARN", 13),
        ("ERROR", 17),
    ]) {
        assert_eq!(record["severityText"], level);
        assert_eq!(record["severityNumber"], num);
    }
    assert_eq!(
        a.log_stats(),
        LogStats {
            accepted: 5,
            sent: 5,
            ..Default::default()
        }
    );
}

#[test]
fn a_background_log_does_not_create_a_foreground_session() {
    let project = Project::new();
    let rt = desktop(project.options().logs(true));
    let a = &rt.state;
    a.end_session();
    assert!(a.capture_log(info("housekeeping")).structured);
    assert!(!a.is_session_active());
    a.start_session();
    assert!(a.capture_log(info("during visit")).structured);
    assert!(a.flush_logs_blocking(Duration::from_secs(2)));
    let batch = records(&project);
    assert!(attr(&batch[0], "sessionId").is_null());
    assert_eq!(
        attr(&batch[1], "sessionId")["stringValue"],
        a.get_session_id().unwrap().to_string()
    );
}

#[test]
fn manual_session_and_screen_follow_identity_and_allow_redaction() {
    let project = Project::new();
    let rt = desktop(
        project
            .options()
            .logs(true)
            .configure(|c| c.session_mode = SessionMode::Manual)
            .before_log(|mut r| {
                if r.body == "panic" {
                    panic!("synthetic hook failure")
                }
                if r.body == "sanitize" {
                    r.attributes.remove("posthogDistinctId");
                    r.attributes.remove("sessionId");
                    r.target.clear();
                }
                Some(r)
            }),
    );
    let a = &rt.state;
    assert!(!a.capture_log(info("panic")).structured);
    assert!(
        !a.capture_log(LogRecord::new(Level::Trace, "suppressed"))
            .structured
    );
    assert!(
        a.capture_log(info("no session").attribute("sessionId", "spoof"))
            .structured
    );
    assert!(!a.is_session_active());
    a.start_session();
    a.screen("Welcome");
    assert!(a.capture_log(info("sanitize").target("private")).structured);
    a.identify("synthetic-user");
    assert!(a.capture_log(info("identified")).structured);
    a.reset();
    assert!(a.capture_log(info("reset")).structured);
    assert!(a.flush_logs_blocking(Duration::from_secs(2)));
    let batch = records(&project);
    assert_eq!(batch.len(), 4);
    assert!(attr(&batch[0], "sessionId").is_null());
    assert_eq!(attr(&batch[1], "screen.name")["stringValue"], "Welcome");
    for key in ["posthogDistinctId", "sessionId", "log.target"] {
        assert!(attr(&batch[1], key).is_null());
    }
    assert!(attr(&batch[2], "screen.name").is_null());
    assert_eq!(
        attr(&batch[2], "posthogDistinctId")["stringValue"],
        "synthetic-user"
    );
    assert_eq!(
        attr(&batch[3], "posthogDistinctId")["stringValue"],
        a.get_distinct_id()
    );
}

#[test]
fn opt_out_purges_waiting_records_and_invalidates_concurrent_filters() {
    let project = Project::new();
    let gate = Arc::new(Barrier::new(2));
    let hook = gate.clone();
    let rt = desktop(
        project
            .options()
            .logs(true)
            .configure(|c| {
                c.opt_out = true;
                c.flush_interval = Duration::from_secs(60);
            })
            .before_log(move |r| {
                if r.body == "formatting" {
                    hook.wait();
                    hook.wait();
                }
                Some(r)
            }),
    );
    let a = &rt.state;
    assert!(!a.capture_log(info("initially disabled")).structured);
    a.opt_in();
    assert!(a.capture_log(info("pending")).structured);
    let worker = a.clone();
    let concurrent = thread::spawn(move || worker.capture_log(info("formatting")));
    gate.wait();
    a.opt_out();
    assert!(!a.capture_log(info("disabled")).structured);
    a.opt_in();
    gate.wait();
    assert!(!concurrent.join().unwrap().structured);
    assert!(!a.capture_log(info(&"x".repeat(65_536))).structured);
    assert!(a.capture_log(info("allowed")).structured);
    a.shutdown_blocking(Some(Duration::from_secs(2)));
    assert_eq!(
        a.log_stats(),
        LogStats {
            accepted: 2,
            sent: 1,
            failed: 1,
            dropped: 1,
            rate_limited: 0,
        }
    );
    let batch = records(&project);
    assert_eq!(batch.len(), 1);
    assert_eq!(batch[0]["body"]["stringValue"], "allowed");
}

#[test]
fn concurrent_producers_and_interval_flush_do_not_need_sdk_events() {
    let project = Project::new();
    let rt = desktop(project.options().logs(true).configure(|c| {
        c.flush_at = 100;
        c.flush_interval = Duration::from_millis(25);
    }));
    let a = &rt.state;
    thread::scope(|scope| {
        for worker in 0..4 {
            scope.spawn(move || {
                for i in 0..10 {
                    assert!(
                        a.capture_log(info(&format!("item {worker}/{i}")))
                            .structured
                    );
                }
            });
        }
    });
    wait_until(|| a.log_stats().sent == 40);
    let mut messages: Vec<_> = records(&project)
        .into_iter()
        .map(|r| r["body"]["stringValue"].clone())
        .collect();
    messages.sort_by_key(Value::to_string);
    messages.dedup();
    assert_eq!(messages.len(), 40);
    assert!(
        project
            .events()
            .iter()
            .all(|event| event.get("resourceLogs").is_some())
    );
}

// A controlled OTLP endpoint lets tests hold the in-flight request, return
// partial success and inspect the transport without touching a public host.
fn server() -> (Server, PostHog) {
    let server = Server::http(("127.0.0.1", 0)).unwrap();
    let options = PostHog::new("phc_test")
        .host(format!("http://{}/proxy/", server.server_addr()))
        .logs(true)
        .configure(|c| {
            c.persistence = Persistence::Memory;
            c.preload_feature_flags = false;
            c.flush_interval = Duration::from_secs(60);
            c.request_timeout = Duration::from_secs(3);
        });
    (server, options)
}

fn receive(server: &Server) -> Request {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let request = server
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap()
            .expect("expected OTLP request");
        if request.url().contains("/config") {
            let _ = request.respond(Response::from_string("{}"));
            continue;
        }
        assert_eq!(request.url(), "/proxy/i/v1/logs");
        assert_eq!(request.method(), &tiny_http::Method::Post);
        for (key, value) in [
            ("Content-Type", "application/json"),
            ("Authorization", "Bearer phc_test"),
        ] {
            assert!(
                request
                    .headers()
                    .iter()
                    .any(|h| h.field.equiv(key) && h.value.as_str() == value)
            );
        }
        return request;
    }
}

#[test]
fn transport_retries_the_same_batch_and_counts_partial_success() {
    let (server, options) = server();
    let rt = desktop(options.configure(|c| c.flush_at = 2));
    let a = &rt.state;
    assert!(a.capture_log(info("first")).structured);
    assert!(a.capture_log(info("second")).structured);
    let mut original = receive(&server);
    let mut body = String::new();
    original.as_reader().read_to_string(&mut body).unwrap();
    assert!(!body.contains("phc_test"));
    original.respond(Response::empty(503)).unwrap();
    let mut retry = receive(&server);
    let mut retried = String::new();
    retry.as_reader().read_to_string(&mut retried).unwrap();
    assert_eq!(retried, body);
    retry
        .respond(Response::from_string(
            r#"{"partialSuccess":{"rejectedLogRecords":"1"}}"#,
        ))
        .unwrap();
    assert!(a.flush_logs_blocking(Duration::from_secs(2)));
    assert_eq!(
        a.log_stats(),
        LogStats {
            accepted: 2,
            sent: 1,
            failed: 1,
            dropped: 0,
            rate_limited: 0,
        }
    );
}

#[test]
fn redirect_is_terminal_and_never_forwards_credentials() {
    let (server, options) = server();
    let destination = Server::http(("127.0.0.1", 0)).unwrap();
    let rt = desktop(options.configure(|c| c.flush_at = 1));
    let a = &rt.state;
    assert!(a.capture_log(info("one")).structured);
    let url = format!("http://{}/redirect", destination.server_addr());
    receive(&server)
        .respond(Response::empty(307).with_header(Header::from_bytes("Location", url).unwrap()))
        .unwrap();
    assert!(a.flush_logs_blocking(Duration::from_secs(2)));
    assert_eq!(a.log_stats().failed, 1);
    assert!(destination.try_recv().unwrap().is_none());
}

#[test]
fn saturated_exporter_drops_new_records_and_shutdown_is_bounded() {
    let (server, options) = server();
    let rt = desktop(options.configure(|c| {
        c.flush_at = 1;
        c.max_queue_size = 1;
    }));
    let a = &rt.state;
    assert!(a.capture_log(info("in flight")).structured);
    let request = receive(&server);
    assert!(a.capture_log(info("waiting")).structured);
    assert!(!a.capture_log(info("full")).structured);
    assert!(!a.flush_logs_blocking(Duration::from_millis(5)));
    let start = Instant::now();
    a.shutdown_blocking(Some(Duration::from_millis(20)));
    assert!(start.elapsed() < Duration::from_secs(1));
    assert!(!a.capture_log(info("closed")).structured);
    let _ = request.respond(Response::empty(503));
    wait_until(|| a.log_stats().failed == 2);
    assert_eq!(a.log_stats().dropped, 1);
}

#[test]
fn opting_out_cancels_retries_even_after_opt_in() {
    let (server, options) = server();
    let rt = desktop(options.configure(|c| c.flush_at = 1));
    let a = &rt.state;
    assert!(a.capture_log(info("in flight")).structured);
    let request = receive(&server);
    a.opt_out();
    a.opt_in();
    request.respond(Response::empty(429)).unwrap();
    assert!(a.flush_logs_blocking(Duration::from_secs(1)));
    assert_eq!(a.log_stats().failed, 1);
    assert!(server.try_recv().unwrap().is_none());
}
