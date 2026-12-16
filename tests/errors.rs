mod support;

use posthog_rune::stateful::CaptureOutcome;
use posthog_rune::{Analytics, ExceptionOptions, PostHog, PostHogAppExt};
use rune::{App, AppSpec, Env, Runtime, el};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::{error::Error, fmt, io};
use support::{Project, wait_until};

fn app(options: PostHog) -> Runtime<Analytics> {
    let size = (320., 240.);
    let spec = AppSpec::new("Test", size, Analytics::default, |_, _| el());
    let mut rt = App::new(spec)
        .posthog(options.reactive_flags(false))
        .headless_runtime_with_on_ready(size, Env::default());
    rt.frame(0.);
    rt
}

#[derive(Debug)]
struct SaveError(io::Error);

impl fmt::Display for SaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("document save failed")
    }
}

impl Error for SaveError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.0)
    }
}

#[inline(never)]
fn save(analytics: &Analytics) -> u32 {
    let error = SaveError(io::Error::other("disk full"));
    let line = line!() + 1;
    let outcome = analytics.capture_exception(&error);
    assert!(matches!(outcome, CaptureOutcome::Accepted { .. }));
    line
}

fn check_stack(error: &Value, name: &str, line: u32) {
    let trace = &error["stacktrace"];
    assert_eq!(trace["type"], "raw");
    let frames = trace["frames"].as_array().unwrap();
    let leaf = frames.last().unwrap();
    // Debug info may give a bare name, or the fully qualified Rust symbol.
    let function = leaf["function"].as_str().unwrap();
    assert_eq!(function.rsplit("::").next(), Some(name), "{frames:#?}");
    assert_eq!(leaf["filename"], "errors.rs");
    assert_eq!(leaf["lineno"], line);
    assert!(leaf["colno"].as_u64().unwrap() > 0);
    assert_eq!(leaf["platform"], "native");
    assert_eq!(leaf["lang"], "rust");
    assert_eq!(leaf["client_resolved"], true);
    assert_eq!(leaf["in_app"], true);
    assert!(frames.len() > 1 && frames.len() <= 64);
    assert!(frames.iter().all(|frame| {
        let file = frame["filename"].as_str().unwrap_or_default();
        !file.contains(['/', '\\'])
            && !frame["function"]
                .as_str()
                .unwrap()
                .contains("posthog_rune::errors")
    }));
}

#[test]
fn manual_chain_has_the_reporting_site_and_current_context() {
    let project = Project::new();
    let rt = app(project
        .options()
        .capture_stack_traces(true)
        .capture_error_messages(true));
    rt.state.screen("Editor");
    let line = save(&rt.state);
    rt.state.screen("Settings");
    rt.state.capture_exception_with(
        &io::Error::other("disk unavailable"),
        ExceptionOptions::new().fingerprint("  document-save  "),
    );
    rt.state.flush_blocking();
    wait_until(|| project.events().len() >= 4);
    let events = project.events();
    let props = &events[1]["properties"];
    assert_eq!(events[1]["event"], "$exception");
    assert_eq!(props["$exception_level"], "error");
    assert!(props.get("$debug_images").is_none());
    assert!(
        !props["$exception_list"]
            .to_string()
            .contains("instruction_addr")
    );
    assert_eq!(props["$screen_name"], "Editor");
    // Stateful ingestion promotes $session_id into the envelope on the wire.
    assert!(events[1]["session_id"].is_string());
    assert_eq!(events[1]["session_id"], events[0]["session_id"]);
    assert!(props.get("$exception_fingerprint").is_none());
    assert!(props.get("rune_phase").is_none());
    let list = props["$exception_list"].as_array().unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0]["type"], "errors::SaveError");
    assert_eq!(list[0]["value"], "document save failed");
    assert_eq!(
        list[0]["mechanism"],
        json!({
            "type":"generic", "handled":true, "synthetic":false, "exception_id":0
        })
    );
    assert_eq!(list[1]["type"], "std::io::Error");
    assert_eq!(list[1]["value"], "disk full");
    assert_eq!(
        list[1]["mechanism"],
        json!({
            "type":"chained", "handled":true, "synthetic":false, "exception_id":1, "parent_id":0
        })
    );
    assert!(list[1].get("stacktrace").is_none());
    check_stack(&list[0], "save", line);
    let second = &events[3]["properties"];
    assert_eq!(second["$screen_name"], "Settings");
    assert_eq!(second["$exception_fingerprint"], "document-save");
    assert_eq!(events[3]["session_id"], events[1]["session_id"]);
}

#[test]
fn native_addresses_match_registered_images_and_respect_the_sanitizer() {
    let project = Project::new();
    let calls = AtomicUsize::new(0);
    let rt = app(project
        .options()
        .capture_stack_traces(true)
        .server_side_symbolication(true)
        .sanitize_exception(move |report| {
            assert!(!report.native_crash);
            assert!(
                report
                    .frames
                    .iter()
                    .any(
                        |f| f.native.as_ref().is_some_and(|n| !n.debug_id().is_empty()
                            && n.instruction_address() > 0
                            && !n.module().contains(['/', '\\']))
                    )
            );
            if calls.fetch_add(1, Ordering::Relaxed) == 1 {
                for frame in &mut report.frames {
                    frame.native = None;
                }
            }
            true
        }));
    save(&rt.state);
    save(&rt.state);
    rt.state.flush_blocking();
    wait_until(|| project.events().len() == 2);
    let events = project.events();
    let props = &events[0]["properties"];
    let modules = props["$debug_images"].as_array().unwrap();
    let frames = props["$exception_list"][0]["stacktrace"]["frames"]
        .as_array()
        .unwrap();
    let hex = |value: &Value| {
        u64::from_str_radix(value.as_str().unwrap().strip_prefix("0x").unwrap(), 16).unwrap()
    };
    for image in modules {
        let base = hex(&image["image_addr"]);
        assert!(!image["code_file"].as_str().unwrap().contains(['/', '\\']));
        assert!(!image["debug_id"].as_str().unwrap().is_empty());
        assert!(frames.iter().any(|frame| {
            frame["image_addr"] == image["image_addr"]
                && (base..base + image["image_size"].as_u64().unwrap())
                    .contains(&hex(&frame["instruction_addr"]))
        }));
    }
    assert!(
        frames
            .iter()
            .any(|f| f["in_app"] == true && f["instruction_addr"].is_string())
    );
    let filtered = &events[1]["properties"];
    assert!(filtered.get("$debug_images").is_none());
    for field in ["instruction_addr", "image_addr", "symbol_addr"] {
        assert!(!filtered["$exception_list"].to_string().contains(field));
    }
}

const PANIC_LINE: u32 = line!() + 3;
#[inline(never)]
fn panic_in_update() {
    panic!("failed to refresh document")
}

#[test]
fn recovered_panic_captures_the_original_stack_once() {
    let project = Project::new();
    let mut rt = app(project
        .options()
        .track_panics(true)
        .capture_stack_traces(true)
        .capture_error_messages(true));
    rt.state.screen("Editor");
    let _ = std::panic::catch_unwind(|| panic!("unrelated"));
    rt.update(|_, _| panic_in_update());
    rt.state.flush_blocking();
    let events = project.events();
    assert_eq!(events.len(), 2);
    let props = &events[1]["properties"];
    assert_eq!(props["$screen_name"], "Editor");
    assert!(events[1]["session_id"].is_string());
    assert_eq!(events[1]["session_id"], events[0]["session_id"]);
    assert_eq!(props["rune_phase"], "update");
    assert_eq!(props["rune_count"], 1);
    assert_eq!(props["rune_repeat"], false);
    let error = &props["$exception_list"][0];
    assert_eq!(error["type"], "RunePanic");
    assert_eq!(error["value"], "failed to refresh document");
    assert_eq!(
        error["mechanism"],
        json!({"type":"panic","handled":true,"synthetic":false})
    );
    check_stack(error, "panic_in_update", PANIC_LINE);
}

#[derive(Debug)]
struct PrivateError(Arc<AtomicUsize>);

impl fmt::Display for PrivateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fetch_add(1, Ordering::Relaxed);
        f.write_str("PRIVATE")
    }
}

impl Error for PrivateError {}

#[test]
fn default_manual_capture_never_formats_errors_and_omits_the_stack() {
    let project = Project::new();
    let rt = app(project.options());
    let error = PrivateError(Arc::default());
    rt.state
        .capture_exception_with(&error, ExceptionOptions::new().fingerprint("  "));
    rt.state
        .capture_exception(&SaveError(io::Error::other("PRIVATE SOURCE")));
    rt.state.flush_blocking();
    let events = project.events();
    assert_eq!(events.len(), 2);
    assert_eq!(error.0.load(Ordering::Relaxed), 0);
    let props = &events[0]["properties"];
    let failure = &props["$exception_list"][0];
    assert_eq!(failure["value"], "errors::PrivateError");
    assert!(failure.get("stacktrace").is_none());
    assert!(props.get("$exception_fingerprint").is_none());
    assert!(!json!(events).to_string().contains("PRIVATE"));
}

#[test]
fn consent_applies_before_formatting_and_opt_in_reactivates_panic_stacks() {
    let project = Project::new();
    let error = PrivateError(Arc::default());
    assert_eq!(
        Analytics::default().capture_exception(&error),
        CaptureOutcome::Disabled
    );
    let mut rt = app(project
        .options()
        .opt_out_by_default(true)
        .track_panics(true)
        .capture_stack_traces(true)
        .capture_error_messages(true));
    assert_eq!(rt.state.capture_exception(&error), CaptureOutcome::OptedOut);
    rt.update(|_, _| panic!("PRIVATE"));
    rt.recover_panic();
    rt.state.opt_in();
    rt.update(|_, _| panic_in_update());
    rt.state.flush_blocking();
    rt.state.opt_out();
    assert_eq!(rt.state.capture_exception(&error), CaptureOutcome::OptedOut);
    assert_eq!(error.0.load(Ordering::Relaxed), 0);
    let events = project.events();
    assert_eq!(events.len(), 1);
    let report = &events[0]["properties"];
    assert_eq!(report["rune_repeat"], true);
    assert_eq!(report["rune_count"], 2);
    check_stack(&report["$exception_list"][0], "panic_in_update", PANIC_LINE);
    assert!(!json!(events).to_string().contains("PRIVATE"));
}

#[test]
fn sanitize_before_sdk_hooks_for_both_manual_and_panic_events() {
    let project = Project::new();
    let (sent, received) = mpsc::channel();
    let mut rt = app(project
        .options()
        .track_panics(true)
        .capture_error_messages(true)
        .capture_stack_traces(true)
        .sanitize_exception(|report| {
            assert!(!report.frames.is_empty());
            report.frames.clear();
            for item in &mut report.exceptions {
                item.value = item.value.replace("PRIVATE", "[redacted]");
            }
            report.fingerprint = Some(if report.rune_phase.is_some() {
                "editor-panic".into()
            } else {
                "editor-save".into()
            });
            true
        })
        .configure(|c| {
            c.before_send(move |event| {
                sent.send(json!(event.properties())).unwrap();
                Some(event)
            });
        }));
    rt.state.capture_exception_with(
        &SaveError(io::Error::other("PRIVATE")),
        ExceptionOptions::new().fingerprint("PRIVATE"),
    );
    rt.update(|_, _| panic!("PRIVATE"));
    rt.state.flush_blocking();
    let calls: Vec<_> = received.try_iter().collect();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0]["$exception_list"][1]["value"], "[redacted]");
    assert_eq!(calls[1]["$exception_list"][0]["value"], "[redacted]");
    assert_eq!(calls[0]["$exception_fingerprint"], "editor-save");
    assert_eq!(calls[1]["$exception_fingerprint"], "editor-panic");
    for props in calls {
        assert!(props["$exception_list"][0].get("stacktrace").is_none());
        assert!(!props.to_string().contains("PRIVATE"));
    }
    assert_eq!(project.events().len(), 2);
    assert!(!json!(project.events()).to_string().contains("PRIVATE"));
}

#[test]
fn callback_failures_and_reentrant_captures_do_not_leak_the_unsanitized_report() {
    let project = Project::new();
    let nested = Arc::new(Mutex::new(None::<Analytics>));
    let slot = nested.clone();
    let mut rt = app(project
        .options()
        .track_panics(true)
        .capture_error_messages(true)
        .sanitize_exception(move |report| {
            match report.exceptions[0].value.as_str() {
                "drop" => return false,
                "panic" => panic!("failed to sanitize"),
                "empty" => report.exceptions.clear(),
                "allow" => {
                    let client = slot.lock().unwrap().take().unwrap();
                    assert_eq!(
                        client.capture_exception(&io::Error::other("nested")),
                        CaptureOutcome::Reentrant
                    );
                }
                _ => return false,
            }
            true
        }));
    *nested.lock().unwrap() = Some(rt.state.clone());
    for message in ["drop", "panic", "empty"] {
        assert_eq!(
            rt.state.capture_exception(&io::Error::other(message)),
            CaptureOutcome::Dropped
        );
    }
    rt.update(|_, _| panic!("drop"));
    rt.state.capture_exception(&io::Error::other("allow"));
    rt.state.flush_blocking();
    let events = project.events();
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0]["properties"]["$exception_list"][0]["value"],
        "allow"
    );
}

#[test]
fn traces_and_messages_can_be_selected_independently() {
    let one = Project::new();
    let two = Project::new();
    let mut stacks = app(one.options().track_panics(true).capture_stack_traces(true));
    let mut messages = app(two
        .options()
        .track_panics(true)
        .capture_error_messages(true));
    stacks.update(|_, _| panic_in_update());
    messages.update(|_, _| panic!("public message"));
    stacks.state.flush_blocking();
    messages.state.flush_blocking();
    assert_eq!(one.events().len(), 1);
    assert_eq!(two.events().len(), 1);
    let first = &one.events()[0]["properties"]["$exception_list"][0];
    assert_eq!(first["value"], "Panic in Rune update");
    check_stack(first, "panic_in_update", PANIC_LINE);
    let second = &two.events()[0]["properties"]["$exception_list"][0];
    assert_eq!(second["value"], "public message");
    assert!(second.get("stacktrace").is_none());
}

#[derive(Debug)]
struct BrokenError;

impl fmt::Display for BrokenError {
    fn fmt(&self, _: &mut fmt::Formatter<'_>) -> fmt::Result {
        panic!("broken error formatter")
    }
}

impl Error for BrokenError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(self)
    }
}

#[test]
fn cyclic_sources_and_failed_formatting_are_bounded() {
    let server = Project::new();
    let default = app(server.options());
    default.state.capture_exception(&BrokenError);
    default.state.flush_blocking();
    let events = server.events();
    assert!(
        events[0]["properties"]["$exception_list"]
            .as_array()
            .unwrap()
            .len()
            <= 2
    );
    let messages = app(server.options().capture_error_messages(true));
    assert_eq!(
        messages.state.capture_exception(&BrokenError),
        CaptureOutcome::Dropped
    );
    let unicode = io::Error::other("日".repeat(1000));
    let erased: &dyn Error = &unicode;
    messages.state.capture_exception(erased);
    messages.state.flush_blocking();
    let events = server.events();
    assert_eq!(events.len(), 2);
    let report = &events[1]["properties"]["$exception_list"][0];
    assert_eq!(report["type"], "Error");
    assert_eq!(report["value"], "日".repeat(2048 / 3));
}
