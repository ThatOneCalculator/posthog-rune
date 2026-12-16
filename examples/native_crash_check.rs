//! Use scripts/symbols.py check --native to package the stripped executable
//! and its release helper together. Only the child process aborts.
#[path = "desktop/local.rs"]
mod local;

use posthog_rune::stateful::{Persistence, PersonProfiles};
use posthog_rune::{Analytics, NativeCrashStatus, PostHog, PostHogAppExt};
use rune::{App, AppSpec, Env, Runtime, el};
use std::path::Path;
use std::process::Command;
use std::sync::mpsc;
use std::{env, fs};

const SCREEN: &str = "Rune native crash check";
const ROOT: &str = "POSTHOG_RUNE_CHECK_ROOT";
const LOOPBACK: &str = "POSTHOG_RUNE_CHECK_LOOPBACK";

#[inline(never)]
fn synthetic_abort() -> ! {
    fixture::abort()
}

#[path = "desktop/abort.rs"]
mod fixture;

fn app(config: PostHog, directory: &Path) -> Runtime<Analytics> {
    let size = (300., 200.);
    let spec = AppSpec::new("Crash check", size, Analytics::default, |_, _| el());
    let config = config
        .native_crash_reporting(true)
        .capture_stack_traces(true)
        .server_side_symbolication(true)
        .app_version(env!("CARGO_PKG_VERSION"))
        .reactive_flags(false)
        .configure(|c| {
            c.persistence = Persistence::Directory(directory.to_owned());
            c.capture_compression = None;
            c.person_profiles = PersonProfiles::Never;
            c.preload_feature_flags = false;
            c.disable_geoip = true;
            c.before_send(|mut event| {
                let _ = event.insert_prop("rune_native_check", true);
                Some(event)
            });
        });
    let mut rt = App::new(spec)
        .posthog(config)
        .headless_runtime(size, Env::default());
    rt.frame(0.);
    assert_eq!(
        rt.state.native_crash_status(),
        NativeCrashStatus::Active,
        "Package the matching crash helper beside this executable"
    );
    rt
}

fn hosted() -> Result<PostHog, &'static str> {
    let key = env::var("POSTHOG_PROJECT_TOKEN").map_err(|_| "Set POSTHOG_PROJECT_TOKEN")?;
    if !key.starts_with("phc_") {
        return Err("Expected a project token");
    }
    Ok(PostHog::new(key)
        .host(env::var("POSTHOG_HOST").unwrap_or_else(|_| "https://us.i.posthog.com".into())))
}

fn main() -> Result<(), &'static str> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    let (child, send) = match args.as_slice() {
        [] => (false, false),
        [a] if a == "--send" => (false, true),
        [a] if a == "--child" => (true, false),
        [a, b] if a == "--child" && b == "--send" => (true, true),
        _ => return Err("Expected no arguments for localhost or --send for a test project"),
    };
    if child {
        let directory = env::var_os(ROOT).ok_or("Run the parent check first")?;
        let config = if send {
            hosted()?
        } else {
            let host = env::var(LOOPBACK).map_err(|_| "Missing test endpoint")?;
            assert!(host.starts_with("http://127.0.0.1:"));
            PostHog::new("phc_test").host(host)
        };
        let path = Path::new(&directory);
        let rt = app(config, path);
        rt.state.screen(SCREEN);
        rt.state.flush_blocking();
        let session = rt.state.get_session_id().ok_or("Missing session")?;
        fs::write(path.join("session"), session.to_string())
            .map_err(|_| "Cannot record session")?;
        synthetic_abort();
    }

    let local = (!send).then(|| {
        local::LocalProject::start(|event| {
            println!("Local server received {}", event["event"]);
        })
    });
    let directory = tempfile::tempdir().map_err(|_| "Cannot create a temporary test directory")?;
    let mut process = Command::new(env::current_exe().map_err(|_| "Missing executable")?);
    process.arg("--child").env(ROOT, directory.path());
    let config = match &local {
        Some(server) => server.options().configure(|c| {
            process.env(LOOPBACK, &c.host);
        }),
        None => {
            process.arg("--send");
            hosted()?
        }
    };
    eprintln!("Triggering a synthetic abort in an isolated child process");
    let status = process.status().map_err(|_| "Cannot start the child")?;
    if status.success() {
        return Err("Child unexpectedly exited successfully");
    }
    let session = fs::read_to_string(directory.path().join("session"))
        .map_err(|_| "Child failed before reaching the abort")?;
    println!("Session {session}");
    // Relaunch immediately, exercising the writer handoff and actual SDK.
    let (tx, rx) = mpsc::channel();
    let rt = app(
        config.configure(|c| {
            c.before_send(move |event| {
                if event.event_name() == "$exception" {
                    let p = event.properties();
                    let root = &p.get("$exception_list")?[0];
                    if p.get("rune_native_crash")? != true
                        || p.get("$session_id")? != &session
                        || p.get("$screen_name")? != SCREEN
                        || root["mechanism"]["handled"] != false
                    {
                        return None;
                    }
                    let images = p.get("$debug_images")?.as_array()?;
                    let app = images.iter().find(|image| {
                        image["code_file"]
                            .as_str()
                            .is_some_and(|name| name.contains("native_crash_check"))
                    })?;
                    let frames = root["stacktrace"]["frames"].as_array()?;
                    let count = frames
                        .iter()
                        .filter(|f| {
                            f["in_app"] == true
                                && f["image_addr"] == app["image_addr"]
                                && f["instruction_addr"].is_string()
                        })
                        .count();
                    let _ = tx.send((app["debug_id"].clone(), count));
                }
                Some(event)
            });
        }),
        directory.path(),
    );
    rt.state.flush_blocking();
    rt.state.shutdown_blocking(None);
    let events = rx.try_iter().collect::<Vec<_>>();
    let [(id, count)] = events.as_slice() else {
        return Err("Expected one recovered native crash");
    };
    if *count == 0 {
        return Err("Missing native application stack");
    }
    println!("Debug ID {id}, {count} addressed application frames");
    Ok(())
}
