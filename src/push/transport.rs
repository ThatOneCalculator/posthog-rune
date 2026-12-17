//! Workflows subscriptions are a separate person API. Never put either a
//! device token or a signed identity token into the analytics event queue.
use super::IdentityProvider;
use super::subscriptions::Binding;
use crate::{endpoint, stateful::Config};
use reqwest::{
    Method,
    blocking::{Client, Response},
    header, redirect,
};
use serde_json::{Value, json};
use std::io::Read;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::Duration;
use url::Url;

pub(super) struct Transport {
    url: Url,
    config_url: Url,
    project: String,
    timeout: Duration,
    identity: Option<IdentityProvider>,
}

pub(super) enum Outcome {
    Sent,
    NoChannel,
    Retry(Option<Duration>),
    Rejected,
    Failed,
    Superseded,
}

fn read(response: Response, limit: u64) -> Option<Value> {
    let mut bytes = Vec::new();
    response.take(limit + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > limit {
        return None;
    }
    if bytes.is_empty() {
        return Some(json!({}));
    }
    serde_json::from_slice(&bytes).ok()
}

impl Transport {
    pub fn new(config: &Config, identity: Option<IdentityProvider>) -> Option<Self> {
        let mut url = endpoint::ingestion(config)?;
        let project = config.project_token.trim().to_owned();
        // Match posthog-rs's asset host selection and keep reverse proxy prefixes.
        let mut config_url = match url.as_str().trim_end_matches('/') {
            "https://us.i.posthog.com" => Url::parse("https://us-assets.i.posthog.com").ok()?,
            "https://eu.i.posthog.com" => Url::parse("https://eu-assets.i.posthog.com").ok()?,
            _ => url.clone(),
        };
        config_url
            .path_segments_mut()
            .ok()?
            .pop_if_empty()
            .extend(["array", &project, "config"]);
        url.path_segments_mut()
            .ok()?
            .pop_if_empty()
            .extend(["api", "push_subscriptions", ""]);
        Some(Self {
            url,
            config_url,
            project,
            timeout: endpoint::timeout(config),
            identity,
        })
    }

    pub fn client(&self) -> Option<Client> {
        Client::builder()
            .timeout(self.timeout)
            .redirect(redirect::Policy::none())
            .build()
            .ok()
    }

    // The stateful SDK only exposes flags and replay. Query this slice once
    // when a token exists. Unknown means an older server, so try registration.
    // An unavailable response leaves the last cached decision intact.
    pub fn channel(&self, client: &Client, app_id: &str) -> Option<bool> {
        let response = client.get(self.config_url.clone()).send().ok()?;
        if !response.status().is_success() {
            return None;
        }
        let config = read(response, 4 * 1024 * 1024)?;
        config.as_object()?;
        match config.pointer("/push/appIds") {
            None => Some(true),
            Some(ids) => Some(ids.as_array()?.iter().any(|id| id.as_str() == Some(app_id))),
        }
    }

    pub fn send(
        &self,
        client: &Client,
        device: &Binding,
        remove: bool,
        current: impl Fn() -> bool,
    ) -> Outcome {
        let method = if remove { Method::DELETE } else { Method::POST };
        let mut body = json!({
            "api_key": self.project,
            "distinct_id": device.distinct_id,
            "device_token": device.device_token,
            "platform": std::env::consts::OS,
            "app_id": device.app_id,
        });
        let mut refreshed = false;
        loop {
            if let Some(provider) = &self.identity {
                match catch_unwind(AssertUnwindSafe(|| {
                    provider(&device.distinct_id, &device.app_id)
                })) {
                    Ok(Some(signed)) => body["identity_token"] = signed.into(),
                    Ok(None) => {
                        body.as_object_mut().unwrap().remove("identity_token");
                    }
                    Err(_) => return Outcome::Failed,
                }
            }
            // The app may have signed out while its backend minted the token.
            if !current() {
                return Outcome::Superseded;
            }
            let response = client
                .request(method.clone(), self.url.clone())
                .header(header::CONTENT_TYPE, "application/json")
                .body(body.to_string())
                .send();
            let Ok(response) = response else {
                return Outcome::Retry(None);
            };
            match response.status().as_u16() {
                401 if !refreshed && self.identity.is_some() => {
                    refreshed = true;
                    continue;
                }
                408 | 429 | 500..=599 => {
                    let delay = response
                        .headers()
                        .get(header::RETRY_AFTER)
                        .and_then(|value| value.to_str().ok()?.parse::<u64>().ok())
                        .map(Duration::from_secs);
                    return Outcome::Retry(delay);
                }
                400..=499 => return Outcome::Rejected,
                200..=299 => {}
                _ => return Outcome::Failed,
            }
            let Some(Value::Object(reply)) = read(response, 64 * 1024) else {
                return Outcome::Failed;
            };
            return if !remove
                && (reply.get("stored") == Some(&Value::Bool(false))
                    || reply.get("push_enabled") == Some(&Value::Bool(false)))
            {
                Outcome::NoChannel
            } else {
                Outcome::Sent
            };
        }
    }
}
