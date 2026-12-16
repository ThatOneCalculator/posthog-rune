#[path = "../../examples/desktop/local.rs"]
mod local;

pub use local::LocalProject;
use posthog_rune::PostHog;
use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

pub struct Project {
    server: LocalProject,
    events: Arc<Mutex<Vec<Value>>>,
}

impl Project {
    pub fn new() -> Self {
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        let server = LocalProject::start(move |event| sink.lock().unwrap().push(event));
        Self { server, events }
    }

    #[cfg(feature = "surveys")]
    #[allow(dead_code)] // This module is compiled separately for each integration test.
    pub fn with_surveys(surveys: impl Fn() -> Value + Send + 'static) -> Self {
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        let server = LocalProject::with_endpoints(
            || true,
            surveys,
            move |event| sink.lock().unwrap().push(event),
        );
        Self { server, events }
    }

    pub fn options(&self) -> PostHog {
        self.server.options()
    }

    #[cfg(feature = "early-access")]
    #[allow(dead_code)]
    pub fn with_catalog(catalog: impl Fn(&str, &str) -> Value + Send + 'static) -> Self {
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        let server = LocalProject::with_resources(
            || true,
            || serde_json::json!({"surveys":[]}),
            catalog,
            move |event| sink.lock().unwrap().push(event),
        );
        Self { server, events }
    }

    pub fn events(&self) -> Vec<Value> {
        self.events.lock().unwrap().clone()
    }
}

pub fn wait_until(mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for SDK worker"
        );
        thread::sleep(Duration::from_millis(5));
    }
}
