#![cfg(feature = "logs")]

#[allow(dead_code)]
mod support;

use posthog_rune::rune_log::{self, LevelFilter, Log, Metadata, Record};
use posthog_rune::{Analytics, InstallLoggerError, PostHogAppExt};
use rune::{App, AppSpec, Env, el};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Existing(AtomicUsize);
static LOGGER: Existing = Existing(AtomicUsize::new(0));

impl Log for Existing {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }
    fn log(&self, record: &Record<'_>) {
        if record.target() == "previous" {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }
    fn flush(&self) {}
}

#[test]
fn installation_preserves_existing_logger_and_level() {
    rune_log::set_logger(&LOGGER).unwrap();
    rune_log::set_max_level(LevelFilter::Warn);
    let project = support::Project::new();
    let size = (32., 32.);
    let mut rt = App::new(AppSpec::new("test", size, Analytics::default, |_, _| el()))
        .posthog(project.options().logs(true))
        .headless_runtime(size, Env::default());
    rt.frame(0.);
    assert_eq!(
        rt.state.install_rune_logger(),
        Err(InstallLoggerError::InUse)
    );
    assert_eq!(rune_log::max_level(), LevelFilter::Warn);
    rune_log::warn!(target: "previous", "Still routed to app");
    assert_eq!(LOGGER.0.load(Ordering::Relaxed), 1);
    assert_eq!(rt.state.log_stats().accepted, 0);
}
