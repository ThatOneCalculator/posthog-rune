use std::sync::Arc;
use std::thread;
use std::time::Duration;

use posthog_rune::PostHog;
use posthog_rune::stateful::Persistence;
use serde_json::{Value, json};
use tiny_http::{Response, Server};

#[path = "heatmap.rs"]
mod heatmap;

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
        Self::with_endpoints(available, || json!({"surveys":[]}), receive)
    }

    pub fn with_endpoints(
        available: impl Fn() -> bool + Send + 'static,
        surveys: impl Fn() -> Value + Send + 'static,
        receive: impl Fn(Value) + Send + 'static,
    ) -> Self {
        Self::with_resources(
            available,
            surveys,
            |_, _| json!({"earlyAccessFeatures":[]}),
            receive,
        )
    }

    pub fn with_resources(
        available: impl Fn() -> bool + Send + 'static,
        surveys: impl Fn() -> Value + Send + 'static,
        catalog: impl Fn(&str, &str) -> Value + Send + 'static,
        receive: impl Fn(Value) + Send + 'static,
    ) -> Self {
        let server = Arc::new(Server::http(("127.0.0.1", 0)).unwrap());
        let listener = server.clone();
        let worker = thread::spawn(move || {
            let mut viewer = heatmap::Viewer::default();
            for mut req in listener.incoming_requests() {
                #[cfg(any(feature = "surveys", feature = "early-access"))]
                if matches!(req.url(), "/survey-preview.png" | "/preview.png") {
                    let _ = req.respond(
                        Response::from_data(include_bytes!("../../docs/heatmap.png").as_slice())
                            .with_header(
                                tiny_http::Header::from_bytes("Content-Type", "image/png").unwrap(),
                            ),
                    );
                    continue;
                }
                if req.url().starts_with("/heatmap/") {
                    viewer.serve(req, &listener.server_addr().to_string());
                    continue;
                }
                let body = match req.url().split('?').next().unwrap() {
                    "/array/phc_test/config" => json!({
                        "hasFeatureFlags": true, "sessionRecording": {"enabled": true}
                    }),
                    "/api/surveys/"
                        if req.url() == "/api/surveys/?token=phc_test"
                            && req.method() == &tiny_http::Method::Get =>
                    {
                        surveys()
                    }
                    "/api/early_access_features/" if req.method() == &tiny_http::Method::Get => {
                        catalog(req.url(), &format!("http://{}", listener.server_addr()))
                    }
                    "/flags/" => {
                        let mut flags = json!({"editor": "treatment"});
                        if let Ok(request) = serde_json::from_reader::<_, Value>(req.as_reader())
                            && let Some(properties) = request["person_properties"].as_object()
                        {
                            for (property, value) in properties {
                                if let Some(key) = property.strip_prefix("$feature_enrollment/") {
                                    // Only active previews honor enrollment. The local
                                    // draft-history concept has a 0% rollout.
                                    flags[key] = json!(key != "draft-history" && value == true);
                                }
                            }
                        }
                        json!({"featureFlags":flags})
                    }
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
                            viewer.record(event);
                            receive(event.clone());
                        }
                        response
                    }
                    #[cfg(feature = "logs")]
                    "/i/v1/logs" => {
                        let body: Value = serde_json::from_reader(req.as_reader()).unwrap();
                        if !available() {
                            let _ = req.respond(Response::empty(503));
                            continue;
                        }
                        receive(body);
                        json!({})
                    }
                    "/s/" => {
                        let frames: Vec<Value> = serde_json::from_reader(req.as_reader()).unwrap();
                        for frame in frames {
                            receive(frame);
                        }
                        json!({})
                    }
                    _ => {
                        let _ = req.respond(Response::empty(404));
                        continue;
                    }
                };
                let _ = req.respond(Response::from_string(body.to_string()));
            }
        });
        Self {
            server,
            worker: Some(worker),
        }
    }

    pub fn origin(&self) -> String {
        format!("http://{}", self.server.server_addr())
    }

    pub fn options(&self) -> PostHog {
        PostHog::new("phc_test")
            .host(self.origin())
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
