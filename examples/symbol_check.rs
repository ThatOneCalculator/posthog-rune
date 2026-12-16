//! Verify symbol upload with an isolated Rune runtime and two synthetic errors.
//! Without --send, requests go to an ephemeral local server.
#[path = "desktop/local.rs"]
mod local;

use posthog_rune::stateful::{CaptureOutcome, Persistence, PersonProfiles};
use posthog_rune::{Analytics, PostHog, PostHogAppExt};
use rune::{App, AppSpec, Env, el};
use std::{env, io, sync::mpsc};

#[inline(never)]
fn synthetic_save(client: &Analytics) {
    let result = client.capture_exception(&io::Error::other("Synthetic stripped save error"));
    assert!(matches!(result, CaptureOutcome::Accepted { .. }));
}

#[inline(never)]
fn synthetic_refresh() {
    panic!("Synthetic stripped refresh panic");
}

fn main() -> Result<(), &'static str> {
    let send = match env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [] => false,
        [arg] if arg == "--send" => true,
        _ => return Err("Expected no arguments for localhost or --send for a test project"),
    };
    let local = (!send).then(|| {
        local::LocalProject::start(|event| {
            println!("Local server received {}", event["event"]);
        })
    });
    let options = if let Some(project) = &local {
        project.options()
    } else {
        let key = env::var("POSTHOG_PROJECT_TOKEN").map_err(|_| "Set POSTHOG_PROJECT_TOKEN")?;
        if !key.starts_with("phc_") {
            return Err("Expected a project token");
        }
        PostHog::new(key)
            .host(env::var("POSTHOG_HOST").unwrap_or_else(|_| "https://us.i.posthog.com".into()))
    };
    let (tx, rx) = mpsc::channel();
    let options = options
        .app_version(env!("CARGO_PKG_VERSION"))
        .track_panics(true)
        .capture_stack_traces(true)
        .capture_error_messages(true)
        .server_side_symbolication(true)
        .reactive_flags(false)
        .configure(|c| {
            c.persistence = Persistence::Memory;
            c.person_profiles = PersonProfiles::Never;
            c.preload_feature_flags = false;
            c.disable_geoip = true;
            c.before_send(move |mut event| {
                let _ = event.insert_prop("rune_symbol_check", true);
                if event.event_name() == "$exception" {
                    let p = event.properties();
                    let frames = p.get("$exception_list")?[0]["stacktrace"]["frames"].as_array()?;
                    let modules = p.get("$debug_images")?.as_array()?;
                    let image = modules.iter().find(|i| {
                        i["code_file"]
                            .as_str()
                            .is_some_and(|f| f.contains("symbol_check"))
                    })?;
                    let addressed = frames
                        .iter()
                        .filter(|f| {
                            f["in_app"] == true
                                && f["image_addr"] == image["image_addr"]
                                && f["instruction_addr"].is_string()
                        })
                        .count();
                    let _ = tx.send((image["debug_id"].clone(), addressed));
                }
                Some(event)
            });
        });
    let size = (300., 200.);
    let spec = AppSpec::new("Symbols", size, Analytics::default, |_, _| el());
    let mut rt = App::new(spec)
        .posthog(options)
        .headless_runtime(size, Env::default());
    rt.frame(0.);
    rt.state.screen("Rune symbol check");
    println!(
        "Session {}",
        rt.state.get_session_id().ok_or("Missing session")?
    );
    synthetic_save(&rt.state);
    eprintln!("Triggering a synthetic panic for Rune to recover");
    rt.update(|_, _| synthetic_refresh());
    rt.recover_panic();
    rt.state.shutdown_blocking(None);
    let results: Vec<_> = rx.try_iter().collect();
    if results.len() != 2 || results.iter().any(|(_, n)| *n == 0) {
        return Err(
            "Missing native frame addresses. Check the build ID and symbols configuration.",
        );
    }
    for (id, count) in results {
        println!("Debug ID {id}, {count} addressed application frames");
    }
    Ok(())
}
