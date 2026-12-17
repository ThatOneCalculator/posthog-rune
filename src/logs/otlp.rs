//! PostHog Logs accepts the OTLP/HTTP JSON representation. The protocol
//! uses decimal strings for 64-bit integer values and nanosecond timestamps.
use super::{Config, Level, LogRecord};
use crate::endpoint;
use reqwest::{blocking::Client, header, redirect};
use serde_json::{Value, json};
use std::io::Read;
use std::time::Duration;
use url::Url;

const MAX_RECORD_BYTES: usize = 64 * 1024;
const MAX_RESPONSE_BYTES: u64 = 64 * 1024;

fn any_value(value: Value, depth: usize) -> Option<Value> {
    if depth > 12 {
        return None;
    }
    Some(match value {
        Value::Bool(b) => json!({"boolValue": b}),
        Value::Number(n) if n.is_i64() => json!({"intValue":n.to_string()}),
        // Values beyond signed int64 would lose precision as doubles.
        Value::Number(n) if n.is_u64() => json!({"stringValue":n.to_string()}),
        Value::Number(n) => json!({"doubleValue":n}),
        Value::String(s) => json!({"stringValue":s}),
        Value::Array(items) => {
            let values = items
                .into_iter()
                .map(|v| any_value(v, depth + 1))
                .collect::<Option<Vec<_>>>()?;
            json!({"arrayValue":{"values":values}})
        }
        Value::Object(fields) => json!({"kvlistValue":{"values":attributes(fields, depth+1)?}}),
        Value::Null => json!({}),
    })
}

fn attributes(
    fields: impl IntoIterator<Item = (String, Value)>,
    depth: usize,
) -> Option<Vec<Value>> {
    fields
        .into_iter()
        .filter(|(key, _)| !key.is_empty())
        .map(|(key, v)| {
            let value = any_value(v, depth)?;
            Some(json!({"key":key,"value":value}))
        })
        .collect()
}

// Validate after before_log so a malformed ID can't spoil the whole batch.
fn hex_id(mut id: String, digits: usize) -> Option<String> {
    if id.len() != digits
        || !id.bytes().all(|b| b.is_ascii_hexdigit())
        || id.bytes().all(|b| b == b'0')
    {
        return None;
    }
    id.make_ascii_lowercase();
    Some(id)
}

pub(super) fn record(mut log: LogRecord, time: Duration) -> Option<Vec<u8>> {
    if log.body.len() > MAX_RECORD_BYTES {
        return None;
    }
    let number = match log.level {
        Level::Trace => 1,
        Level::Debug => 5,
        Level::Info => 9,
        Level::Warn => 13,
        Level::Error => 17,
    };
    if !log.target.is_empty() {
        log.attributes
            .insert("log.target".into(), log.target.into());
    }
    let fields = attributes(log.attributes, 0)?;
    let nanos = time.as_nanos().to_string();
    let mut record = json!({
        "timeUnixNano":nanos,"observedTimeUnixNano":nanos,
        "severityText":log.level.as_str(), "severityNumber":number,
        "body":{"stringValue":log.body}, "attributes":fields,
    });
    if let Some(id) = log.trace_id.and_then(|id| hex_id(id, 32)) {
        record["traceId"] = id.into();
    }
    if let Some(id) = log.span_id.and_then(|id| hex_id(id, 16)) {
        record["spanId"] = id.into();
    }
    if let Some(flags) = log.trace_flags {
        record["flags"] = flags.into();
    }
    let bytes = serde_json::to_vec(&record).ok()?;
    (bytes.len() <= MAX_RECORD_BYTES).then_some(bytes)
}

pub(super) struct Destination {
    url: Url,
    auth: header::HeaderValue,
    timeout: Duration,
    resource: Value,
}

impl Destination {
    pub(super) fn new(config: &Config, name: String) -> Option<Self> {
        let mut url = endpoint::ingestion(config)?;
        url.path_segments_mut()
            .ok()?
            .pop_if_empty()
            .extend(["i", "v1", "logs"]);
        let mut auth =
            header::HeaderValue::from_str(&format!("Bearer {}", config.project_token.trim()))
                .ok()?;
        auth.set_sensitive(true);
        let service = if name.trim().is_empty() {
            env!("CARGO_PKG_NAME")
        } else {
            name.trim()
        };
        let mut resource = vec![json!({"key":"service.name","value":{"stringValue":service}})];
        if let Some(version) = config
            .platform_context
            .get("$app_version")
            .and_then(Value::as_str)
        {
            resource.push(json!({"key":"service.version","value":{"stringValue":version}}));
        }
        Some(Self {
            url,
            auth,
            timeout: endpoint::timeout(config),
            resource: json!({"attributes":resource}),
        })
    }

    pub(super) fn connect(self) -> Option<Transport> {
        let client = Client::builder()
            .timeout(self.timeout)
            .redirect(redirect::Policy::none())
            .build()
            .ok()?;
        Some(Transport {
            client,
            destination: self,
        })
    }
}

pub(super) struct Transport {
    client: Client,
    destination: Destination,
}

pub(super) enum Response {
    Complete { rejected: usize },
    Retry,
    Failed,
}

impl Transport {
    // Individual records are already valid, size-checked JSON. Concatenate
    // their bytes to avoid parsing and serializing each attribute again.
    pub(super) fn body(&self, records: &[Vec<u8>]) -> Vec<u8> {
        let scope = json!({"name":env!("CARGO_PKG_NAME"),"version":env!("CARGO_PKG_VERSION")});
        let mut body = format!(
            r#"{{"resourceLogs":[{{"resource":{},"scopeLogs":[{{"scope":{},"logRecords":["#,
            self.destination.resource, scope
        )
        .into_bytes();
        for (i, record) in records.iter().enumerate() {
            if i > 0 {
                body.push(b',');
            }
            body.extend_from_slice(record);
        }
        body.extend_from_slice(b"]}]}]}");
        body
    }

    pub(super) fn send(&self, body: &[u8], timeout: Duration) -> Response {
        let response = self
            .client
            .post(self.destination.url.clone())
            .header(header::AUTHORIZATION, self.destination.auth.clone())
            .header(header::CONTENT_TYPE, "application/json")
            .timeout(timeout.min(self.destination.timeout))
            .body(body.to_vec())
            .send();
        let Ok(response) = response else {
            return Response::Retry;
        };
        match response.status().as_u16() {
            429 | 502..=504 => return Response::Retry,
            200..=299 => {}
            _ => return Response::Failed,
        }
        let mut data = Vec::new();
        if response
            .take(MAX_RESPONSE_BYTES + 1)
            .read_to_end(&mut data)
            .is_err()
            || data.len() as u64 > MAX_RESPONSE_BYTES
        {
            return Response::Failed;
        }
        if data.is_empty() {
            return Response::Complete { rejected: 0 };
        }
        let Ok(result) = serde_json::from_slice::<Value>(&data) else {
            return Response::Failed;
        };
        let count = &result["partialSuccess"]["rejectedLogRecords"];
        let rejected = count
            .as_u64()
            .or_else(|| count.as_str()?.parse().ok())
            .unwrap_or_default();
        Response::Complete {
            rejected: rejected.try_into().unwrap_or(usize::MAX),
        }
    }
}
