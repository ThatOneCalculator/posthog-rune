use std::sync::Arc;
use std::thread;
use std::time::Duration;

use posthog_rune::PostHog;
use posthog_rune::stateful::Persistence;
use serde_json::{Value, json};
use tiny_http::{Response, Server};

/// In-memory PostHog endpoints for the demo and integration tests.
pub struct LocalProject {
    server: Arc<Server>,
    worker: Option<thread::JoinHandle<()>>,
}

impl LocalProject {
    pub fn start(receive: impl Fn(Value) + Send + 'static) -> Self {
        Self::with_availability(|| true, receive)
    }

    /// Return HTTP 503 during the offline phase of a delivery test.
    pub fn with_availability(
        available: impl Fn() -> bool + Send + 'static,
        receive: impl Fn(Value) + Send + 'static,
    ) -> Self {
        let server = Arc::new(Server::http(("127.0.0.1", 0)).unwrap());
        let listener = server.clone();
        let worker = thread::spawn(move || {
            for mut req in listener.incoming_requests() {
                let body = match req.url().split('?').next().unwrap() {
                    "/array/phc_test/config" => json!({
                        "hasFeatureFlags": true, "sessionRecording": {"enabled": true}
                    }),
                    "/flags/" => json!({"featureFlags": {"editor": "treatment"}}),
                    "/i/v1/analytics/events" => {
                        let body: Value = serde_json::from_reader(req.as_reader()).unwrap();
                        if !available() {
                            let _ = req.respond(Response::empty(503));
                            continue;
                        }
                        let mut response = json!({"results": {}});
                        for event in body["batch"].as_array().unwrap() {
                            response["results"][event["uuid"].as_str().unwrap()] =
                                json!({"result": "ok"});
                            receive(event.clone());
                        }
                        response
                    }
                    "/s/" => {
                        let frames: Vec<Value> = serde_json::from_reader(req.as_reader()).unwrap();
                        for frame in frames {
                            receive(frame);
                        }
                        json!({})
                    }
                    path => panic!("unexpected SDK endpoint {path}"),
                };
                let _ = req.respond(Response::from_string(body.to_string()));
            }
        });
        Self {
            server,
            worker: Some(worker),
        }
    }

    pub fn options(&self) -> PostHog {
        PostHog::new("phc_test")
            .host(format!("http://{}", self.server.server_addr()))
            .configure(|cfg| {
                cfg.persistence = Persistence::Memory;
                cfg.capture_compression = None;
                cfg.preload_feature_flags = false;
                cfg.request_timeout = Duration::from_secs(2);
            })
    }
}

impl Drop for LocalProject {
    fn drop(&mut self) {
        self.server.unblock();
        let result = self.worker.take().unwrap().join();
        if !thread::panicking() {
            result.unwrap();
        }
    }
}
