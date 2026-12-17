#![cfg(any(feature = "logs", feature = "session-replay"))]

#[cfg(feature = "session-replay")]
#[path = "logs/console.rs"]
mod console;
#[cfg(feature = "logs")]
#[path = "logs/delivery.rs"]
mod delivery;
mod support;

use posthog_rune::rune_log::{self, Level, LevelFilter, Log, Metadata, Record};
use posthog_rune::{Analytics, InstallLoggerError, LogOutcome, LogRecord, PostHog, PostHogAppExt};
use rune::{App, AppSpec, Env, Runtime, el};
use serde_json::Value;
use std::time::Duration;
use support::{Project, wait_until};

fn desktop(config: PostHog) -> Runtime<Analytics> {
    let size = (96., 64.);
    let spec = AppSpec::new("Private title", size, Analytics::default, |_, _| el());
    let mut rt = App::new(spec)
        .posthog(config.reactive_flags(false))
        .headless_runtime_with_on_ready(size, Env::default());
    rt.frame(0.);
    rt
}

fn info(message: &str) -> LogRecord {
    LogRecord::new(Level::Info, message)
}

#[test]
fn both_destinations_default_to_off() {
    let project = Project::new();
    let rt = desktop(project.options());
    assert_eq!(rt.state.capture_log(info("unused")), LogOutcome::default());
    assert_eq!(
        rt.state.install_rune_logger(),
        Err(InstallLoggerError::Disabled)
    );
    assert!(!rt.state.rune_logger().enabled(&Metadata::builder().build()));
    rt.state.flush_blocking();
    assert!(project.events().is_empty());
}

#[cfg(feature = "logs")]
fn records(project: &Project) -> Vec<Value> {
    project
        .events()
        .into_iter()
        .filter_map(|mut e| e.get_mut("resourceLogs").map(Value::take))
        .flat_map(|r| {
            r[0]["scopeLogs"][0]["logRecords"]
                .as_array()
                .unwrap()
                .clone()
        })
        .collect()
}

#[cfg(feature = "logs")]
fn attr<'a>(record: &'a Value, key: &str) -> &'a Value {
    record["attributes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["key"] == key)
        .map(|a| &a["value"])
        .unwrap_or(&Value::Null)
}

// Only this test installs a global in this test binary. The conflicting
// third-party logger case runs in its own process.
#[test]
fn facade_forwards_to_configured_sinks_then_releases_the_client() {
    let project = Project::new();
    let options = || {
        let options = project
            .options()
            .log_level(LevelFilter::Info)
            .before_log(|mut record| {
                if record.target != "editor" {
                    return None;
                }
                rune_log::warn!(target: "editor", "recursive");
                record.body = record.body.replace("secret", "***");
                Some(record)
            })
            .before_log(|record| (!record.body.contains("discard")).then_some(record));
        #[cfg(feature = "logs")]
        let options = options.logs(true);
        #[cfg(feature = "session-replay")]
        let options = options.session_replay(posthog_rune::Replay::window().capture_console(true));
        options
    };
    let rt = desktop(options());
    let next = desktop(options());
    let client = &rt.state;
    #[cfg(feature = "session-replay")]
    wait_until(|| client.session_replay().is_active());
    client.install_rune_logger().unwrap();
    client.install_rune_logger().unwrap();
    assert_eq!(
        next.state.install_rune_logger(),
        Err(InstallLoggerError::InUse)
    );
    rune_log::info!(target: "editor", "Saved {} secret", 4);
    rune_log::error!(target: "other", "excluded");
    rune_log::warn!(target: "editor", "discard");
    rune_log::debug!(target: "editor", "below threshold");
    client.rune_logger().log(
        &Record::builder()
            .args(format_args!("Forwarded"))
            .target("editor")
            .level(Level::Warn)
            .build(),
    );
    rune_log::logger().flush();
    #[cfg(feature = "session-replay")]
    {
        let messages = console::submit(client, &project);
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["payload"], "Saved 4 ***");
        assert_eq!(messages[0]["level"], "info");
        assert_eq!(messages[1]["level"], "warn");
    }
    #[cfg(feature = "logs")]
    {
        let batch = records(&project);
        assert_eq!(batch.len(), 2);
        assert_eq!(batch[0]["body"]["stringValue"], "Saved 4 ***");
        assert_eq!(attr(&batch[0], "log.target")["stringValue"], "editor");
        assert!(
            attr(&batch[0], "code.file.path")["stringValue"]
                .as_str()
                .unwrap()
                .ends_with("logs.rs")
        );
        assert_eq!(
            attr(&batch[0], "code.module.name")["stringValue"],
            module_path!()
        );
        assert!(
            attr(&batch[0], "code.line.number")["intValue"]
                .as_str()
                .unwrap()
                .parse::<u32>()
                .unwrap()
                > 0
        );
        assert_eq!(batch[1]["body"]["stringValue"], "Forwarded");
        assert_eq!(batch[1]["severityNumber"], 13);
    }
    client.shutdown_blocking(Some(Duration::from_secs(2)));
    assert_eq!(
        client.install_rune_logger(),
        Err(InstallLoggerError::Disabled)
    );
    assert_eq!(
        client.capture_log(info("closed").target("editor")),
        LogOutcome::default()
    );
    next.state.install_rune_logger().unwrap();
    let sink = next.state.rune_logger();
    drop(next);
    assert!(!sink.enabled(&Metadata::builder().build()));
}
