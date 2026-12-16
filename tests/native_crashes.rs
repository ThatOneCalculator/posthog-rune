#![cfg(feature = "native-crashes")]

#[path = "../examples/desktop/abort.rs"]
mod fixture;
mod support;

use posthog_rune::stateful::Persistence;
use posthog_rune::{Analytics, NativeCrashStatus, PostHog, PostHogAppExt};
use rune::{App, AppSpec, Env, Runtime, el};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;
use support::{Project, wait_until};
use tempfile::TempDir;

const HELPER: &str = env!("CARGO_BIN_EXE_posthog-rune-crash-handler");
const FIXTURE: &str = "POSTHOG_RUNE_ABORT_FIXTURE";
const USER: &str = "synthetic-crash-user";
static SERIAL: Mutex<()> = Mutex::new(());

fn app(options: PostHog) -> Runtime<Analytics> {
    let size = (320., 240.);
    let spec = AppSpec::new("Native", size, Analytics::default, |_, _| el());
    let mut rt = App::new(spec)
        .posthog(options.reactive_flags(false))
        .headless_runtime_with_on_ready(size, Env::default());
    rt.frame(0.);
    rt
}

fn options(base: PostHog, root: &Path) -> PostHog {
    base.native_crash_handler(HELPER)
        .native_crash_reporting(true)
        .capture_stack_traces(true)
        .server_side_symbolication(true)
        .app_version("1.2.3")
        .configure(|c| {
            c.persistence = Persistence::Directory(root.to_owned());
            c.preload_feature_flags = false;
            c.request_timeout = Duration::from_secs(2);
            c.capture_compression = None;
        })
}

// Only execute the fatal path inside the separately spawned test process.
#[test]
#[ignore = "spawned only by the restart test"]
fn child_abort() {
    let Some(directory) = std::env::var_os(FIXTURE) else {
        return;
    };
    let root = PathBuf::from(directory);
    let host = std::env::var("POSTHOG_RUNE_TEST_HOST").unwrap();
    assert!(host.starts_with("http://127.0.0.1:"));
    let mode = std::env::var("POSTHOG_RUNE_FIXTURE_MODE").unwrap();
    let config = options(PostHog::new("phc_test").host(host), &root)
        .capture_stack_traces(mode != "signal")
        .server_side_symbolication(mode != "offsets");
    let rt = if mode == "abort" {
        app(config.track_screens(true).initial_screen("Document"))
    } else {
        app(config)
    };
    assert_eq!(rt.state.native_crash_status(), NativeCrashStatus::Active);
    rt.state.identify(USER);
    if mode != "abort" {
        rt.state.screen("Document");
    }
    let _ = rt.state.flush_blocking();
    let session = rt.state.get_session_id().unwrap().to_string();
    fs::write(root.join("original-session"), session).unwrap();
    #[cfg(target_os = "linux")]
    if mode == "signal" {
        // Deliver SIGSEGV to this disposable process without a memory fault.
        Command::new("kill")
            .arg("-SEGV")
            .arg(std::process::id().to_string())
            .status()
            .unwrap();
        // A different thread may be in the crash callback. Don't unwind
        // the monitor while the handler and helper are still talking.
        std::thread::sleep(Duration::from_secs(5));
        std::process::exit(1);
    }
    fixture::abort();
}

fn reports(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for dir in fs::read_dir(root.join("posthog-rune-crashes"))
        .into_iter()
        .flatten()
        .flatten()
    {
        files.extend(
            fs::read_dir(dir.path())
                .unwrap()
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.extension().is_some_and(|ext| ext == "json")),
        );
    }
    files
}

fn crash_fixture(config: PostHog, root: &Path, mode: &str) {
    let mut host = String::new();
    let _ = config.configure(|c| host.clone_from(&c.host));
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_abort", "--ignored", "--nocapture"])
        .env(FIXTURE, root)
        .env("POSTHOG_RUNE_FIXTURE_MODE", mode)
        .env("POSTHOG_RUNE_TEST_HOST", host)
        .env("POSTHOG_RUNE_TEST_SECRET", "secret-must-not-appear")
        .stdin(Stdio::null())
        .status()
        .unwrap();
    assert!(!status.success());
    assert!(
        root.join("original-session").exists(),
        "child failed before abort"
    );
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(status.signal(), Some(if mode == "signal" { 11 } else { 6 }));
    }
}

fn abort_fixture(project: &Project, root: &Path) -> PathBuf {
    crash_fixture(project.options(), root, "abort");
    wait_until(|| reports(root).len() == 1);
    reports(root).pop().unwrap()
}

#[test]
fn fatal_abort_is_recovered_once_with_original_session_and_build() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let project = Project::new();
    let tmp = TempDir::new().unwrap();
    let path = abort_fixture(&project, tmp.path());
    let session = fs::read_to_string(tmp.path().join("original-session")).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.len() < 256 * 1024);
    for private in [
        USER,
        "secret-must-not-appear",
        "phc_test",
        "target/debug",
        "/home/",
        r"\Users\",
    ] {
        assert!(!text.contains(private), "unexpected private data in report");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
    }
    let saved: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(saved["context"]["session"], session);
    assert_eq!(saved["context"]["screen"], "Document");
    assert_eq!(saved["context"]["window"], "main");
    assert_eq!(saved["context"]["version"], "1.2.3");
    assert!(
        saved["frames"].as_array().is_some_and(|v| !v.is_empty()),
        "{saved}"
    );
    #[cfg(target_os = "linux")]
    assert_eq!(saved["reason"], "SIGABRT");
    #[cfg(windows)]
    assert_eq!(saved["reason"], "STATUS_FATAL_APP_EXIT");

    let rt = app(options(project.options(), tmp.path())
        .track_screens(true)
        .initial_screen("Relaunched")
        .app_version("2.0.0")
        .sanitize_exception(|report| {
            if !report.native_crash {
                return true;
            }
            report.exceptions[0].value = "Filtered native failure".into();
            report.fingerprint = Some("synthetic-abort".into());
            true
        }));
    assert_eq!(rt.state.native_crash_status(), NativeCrashStatus::Active);
    wait_until(|| !path.exists());
    let events = project.events();
    let event = events.iter().find(|e| e["event"] == "$exception").unwrap();
    assert_eq!(event["session_id"], session);
    assert_eq!(event["uuid"], saved["id"]);
    assert_eq!(
        chrono::DateTime::parse_from_rfc3339(event["timestamp"].as_str().unwrap())
            .unwrap()
            .timestamp_millis(),
        saved["timestamp_ms"].as_i64().unwrap()
    );
    let props = &event["properties"];
    assert_eq!(props["$app_version"], "1.2.3");
    assert_eq!(props["$screen_name"], "Document");
    assert_eq!(props["rune_window"], "main");
    assert_eq!(props["$exception_fingerprint"], "synthetic-abort");
    assert_eq!(props["$exception_level"], "fatal");
    assert_eq!(props["rune_native_crash"], true);
    let exception = &props["$exception_list"][0];
    assert_eq!(exception["mechanism"]["handled"], false);
    assert_eq!(exception["value"], "Filtered native failure");
    let frames = exception["stacktrace"]["frames"].as_array().unwrap();
    assert!(
        frames
            .iter()
            .any(|frame| frame["instruction_addr"].is_string())
    );
    assert!(
        props["$debug_images"]
            .as_array()
            .is_some_and(|v| !v.is_empty())
    );
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    {
        let app = props["$debug_images"]
            .as_array()
            .unwrap()
            .iter()
            .find(|image| {
                image["code_file"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("native_crashes"))
            })
            .expect("missing application build ID in recovered stack");
        #[cfg(windows)]
        eprintln!("Windows application debug ID {}", app["debug_id"]);
        assert!(
            frames
                .iter()
                .any(|frame| frame["in_app"] == true && frame["image_addr"] == app["image_addr"])
        );
        // The reporting app is another instance of the same executable.
        // Compare the minidump's image ID with the live unwinder's ID.
        rt.state
            .capture_exception(&std::io::Error::other("compare build"));
        rt.state.flush_blocking();
        let events = project.events();
        let manual = events
            .iter()
            .find(|e| e["event"] == "$exception" && e["properties"]["rune_native_crash"] != true)
            .unwrap();
        assert!(
            manual["properties"]["$debug_images"]
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["debug_id"] == app["debug_id"])
        );
    }
    rt.state.shutdown_blocking(None);
    assert_eq!(rt.state.native_crash_status(), NativeCrashStatus::Disabled);
    drop(rt);
    let second = app(options(project.options(), tmp.path()));
    second.state.shutdown_blocking(None);
    assert_eq!(
        project
            .events()
            .iter()
            .filter(|e| e["properties"]["rune_native_crash"] == true)
            .count(),
        1
    );
}

#[cfg(target_os = "linux")]
#[test]
fn signal_without_stack_consent_survives_an_immediate_restart() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let project = Project::new();
    let tmp = TempDir::new().unwrap();
    crash_fixture(project.options(), tmp.path(), "signal");
    // Deliberately do not wait for the previous helper to finish publishing.
    let rt = app(options(project.options(), tmp.path()));
    assert_eq!(rt.state.native_crash_status(), NativeCrashStatus::Active);
    wait_until(|| project.events().iter().any(|e| e["event"] == "$exception"));
    let events = project.events();
    let event = events.iter().find(|e| e["event"] == "$exception").unwrap();
    let props = &event["properties"];
    assert_eq!(props["$exception_list"][0]["type"], "SIGSEGV");
    assert!(props["$exception_list"][0].get("stacktrace").is_none());
    assert!(props.get("$debug_images").is_none());
    rt.state.shutdown_blocking(None);
}

#[test]
fn recovery_respects_opt_out_identity_and_changed_stack_permission() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let project = Project::new();
    let tmp = TempDir::new().unwrap();
    let path = abort_fixture(&project, tmp.path());
    let original = fs::read(&path).unwrap();
    let rt = app(options(project.options(), tmp.path()).opt_out_by_default(true));
    assert_eq!(rt.state.native_crash_status(), NativeCrashStatus::OptedOut);
    assert!(!path.exists());
    rt.state.shutdown_blocking(None);
    drop(rt);
    let mut changed: Value = serde_json::from_slice(&original).unwrap();
    changed["context"]["identity_hash"] = "another-user".into();
    fs::write(&path, serde_json::to_vec(&changed).unwrap()).unwrap();
    let rt = app(options(project.options(), tmp.path()));
    assert!(!path.exists());
    rt.state.shutdown_blocking(None);
    drop(rt);
    fs::write(&path, &original).unwrap();
    let rt = app(options(project.options(), tmp.path()).sanitize_exception(|_| false));
    assert!(!path.exists());
    rt.state.shutdown_blocking(None);
    drop(rt);
    assert!(!project.events().iter().any(|e| e["event"] == "$exception"));
    fs::write(&path, &original).unwrap();
    let rt = app(options(project.options(), tmp.path()).capture_stack_traces(false));
    wait_until(|| !path.exists());
    let events = project.events();
    let event = events.iter().find(|e| e["event"] == "$exception").unwrap();
    assert!(event["properties"].get("$debug_images").is_none());
    assert!(
        event["properties"]["$exception_list"][0]
            .get("stacktrace")
            .is_none()
    );
    rt.state.shutdown_blocking(None);
}

#[test]
fn consent_and_configuration_control_the_monitor() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let project = Project::new();
    let tmp = TempDir::new().unwrap();
    let rt = app(options(project.options(), tmp.path()).opt_out_by_default(true));
    assert_eq!(rt.state.native_crash_status(), NativeCrashStatus::OptedOut);
    assert!(!tmp.path().join("posthog-rune-crashes").exists());
    rt.state.opt_in();
    assert_eq!(rt.state.native_crash_status(), NativeCrashStatus::Active);
    let other = TempDir::new().unwrap();
    let second = app(options(project.options(), other.path()));
    assert!(matches!(
        second.state.native_crash_status(),
        NativeCrashStatus::Unavailable(_)
    ));
    second.state.shutdown_blocking(None);
    drop(second);
    assert_eq!(rt.state.native_crash_status(), NativeCrashStatus::Active);
    rt.state.opt_out();
    assert_eq!(rt.state.native_crash_status(), NativeCrashStatus::OptedOut);
    rt.state.opt_in();
    assert_eq!(rt.state.native_crash_status(), NativeCrashStatus::Active);
    rt.state.reset();
    assert_eq!(rt.state.native_crash_status(), NativeCrashStatus::OptedOut);
    rt.state.shutdown_blocking(None);
    drop(rt);
    let rt = app(project.options().native_crash_reporting(true));
    assert!(matches!(
        rt.state.native_crash_status(),
        NativeCrashStatus::Unavailable(_)
    ));
    let missing = app(project
        .options()
        .native_crash_reporting(true)
        .native_crash_directory(tmp.path())
        .native_crash_handler(tmp.path().join("missing")));
    assert!(matches!(
        missing.state.native_crash_status(),
        NativeCrashStatus::Unavailable(_)
    ));
    missing.state.capture("still working");
    missing.state.flush_blocking();
    wait_until(|| {
        project
            .events()
            .iter()
            .any(|e| e["event"] == "still working")
    });
}

#[test]
fn sdk_retries_the_original_crash_id_after_an_offline_restart() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    };

    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let online = Arc::new(AtomicBool::new(true));
    let status = online.clone();
    let (failed, attempts) = mpsc::channel();
    let (sent, received) = mpsc::channel();
    let project = support::LocalProject::with_availability(
        move || {
            if status.load(Ordering::Acquire) {
                return true;
            }
            let _ = failed.send(());
            false
        },
        move |event| {
            if event["event"] == "$exception" {
                let _ = sent.send(event);
            }
        },
    );
    let tmp = TempDir::new().unwrap();
    crash_fixture(project.options(), tmp.path(), "offsets");
    wait_until(|| reports(tmp.path()).len() == 1);
    let path = reports(tmp.path()).pop().unwrap();
    let original: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert!(
        original["frames"]
            .as_array()
            .unwrap()
            .iter()
            .all(|frame| frame["image"].is_null())
    );

    online.store(false, Ordering::Release);
    let rt = app(options(project.options(), tmp.path()));
    attempts.recv_timeout(Duration::from_secs(5)).unwrap();
    rt.state.shutdown_blocking(None);
    drop(rt);
    assert!(received.try_recv().is_err());

    online.store(true, Ordering::Release);
    let rt = app(options(project.options(), tmp.path()));
    rt.state.flush_blocking();
    let event = received.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(event["uuid"], original["id"]);
    assert_eq!(event["session_id"], original["context"]["session"]);
    let props = &event["properties"];
    assert!(props.get("$debug_images").is_none());
    assert!(
        !props["$exception_list"]
            .to_string()
            .contains("instruction_addr")
    );
    rt.state.shutdown_blocking(None);
    assert!(
        received
            .try_iter()
            .all(|event| event["uuid"] == original["id"])
    );
}
