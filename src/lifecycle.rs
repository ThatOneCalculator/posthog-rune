//! Compare app releases once at client setup, independently of the user
//! identity and of how often Rune recreates the native window.
use crate::local_state::LocalState;
use crate::stateful::{Capture, Client, Config, Persistence};
use posthog::{PostHogError, StorageOperation};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Deserialize, Serialize, PartialEq)]
struct Release {
    version: Option<String>,
    build: Option<Value>,
}

pub(crate) struct Installation {
    file: LocalState,
    current: Release,
    unavailable: Arc<AtomicBool>,
}

impl Installation {
    pub fn prepare(config: &mut Config, enabled: bool) -> Option<Self> {
        if !enabled || config.disabled || matches!(config.persistence, Persistence::Memory) {
            return None;
        }
        // The SDK locks the project/instance namespace at initialization.
        // A second process falls back to memory and must not advance the marker.
        let unavailable = Arc::new(AtomicBool::new(false));
        let failed = unavailable.clone();
        config.on_error(move |error| {
            if let PostHogError::Storage(failure) = error
                && matches!(
                    failure.operation(),
                    StorageOperation::Open | StorageOperation::Read
                )
            {
                failed.store(true, Ordering::Release);
            }
        });
        let context = &config.platform_context;
        Some(Self {
            file: LocalState::open(config, "posthog-rune-lifecycle"),
            current: Release {
                version: context
                    .get("$app_version")
                    .and_then(Value::as_str)
                    .filter(|v| !v.trim().is_empty())
                    .map(str::to_owned),
                build: context
                    .get("$app_build")
                    .filter(|v| v.is_number() || v.as_str().is_some_and(|s| !s.trim().is_empty()))
                    .cloned(),
            },
            unavailable,
        })
    }

    pub fn record(self, client: &Client) {
        if self.unavailable.load(Ordering::Acquire) {
            return;
        }
        let Ok(previous) = self.file.read::<Release>() else {
            return;
        };
        if previous.as_ref() == Some(&self.current) {
            return;
        }
        // Keep a local release marker even if consent or before_send prevents
        // capture. A later launch should never backfill a suppressed event.
        if self.file.save(&self.current).is_err() || client.is_opt_out() {
            return;
        }
        let Some(previous) = previous else {
            client.capture("Application Installed");
            return;
        };
        // Providing metadata for the first time isn't evidence of an upgrade.
        if !changed(&previous.version, &self.current.version)
            && !changed(&previous.build, &self.current.build)
        {
            return;
        }
        let mut event = Capture::new("Application Updated");
        if let Some(version) = previous.version {
            event
                .properties
                .insert("previous_version".into(), version.into());
        }
        if let Some(build) = previous.build {
            event.properties.insert("previous_build".into(), build);
        }
        client.capture(event);
    }
}

fn changed<T: PartialEq>(previous: &Option<T>, current: &Option<T>) -> bool {
    matches!((previous, current), (Some(a), Some(b)) if a != b)
}
