//! Demo-only viewer. No query credentials, network listener or history in the SDK.
use serde_json::{Value, json};
use std::collections::VecDeque;
use tiny_http::{Header, Method, Request, Response};

#[derive(Default)]
pub(super) struct Viewer {
    points: VecDeque<Value>,
    total: u64,
}

impl Viewer {
    pub(super) fn record(&mut self, event: &Value) {
        if event["event"] != "rune_heatmap" {
            return;
        }
        // Project only the chart fields. In particular, never expose the raw
        // event, user identity, UTM values, control text or replay payloads.
        let mut point = json!({});
        for name in [
            "$screen_name",
            "rune_window",
            "rune_key",
            "rune_role",
            "rune_width",
            "rune_height",
            "rune_x",
            "rune_y",
            "rune_target_x",
            "rune_target_y",
            "rune_target_width",
            "rune_target_height",
            "rune_scroll_x",
            "rune_scroll_y",
        ] {
            if let Some(value) = event["properties"].get(name) {
                point[name] = value.clone();
            }
        }
        if self.points.len() == 10_000 {
            self.points.pop_front();
        }
        self.points.push_back(point);
        self.total += 1;
    }

    pub(super) fn serve(&self, req: Request, address: &str) {
        let local = req
            .headers()
            .iter()
            .any(|h| h.field.equiv("Host") && h.value.as_str() == address);
        if req.method() != &Method::Get || !local {
            let _ = req.respond(Response::empty(403));
            return;
        }
        let (path, query) = req.url().split_once('?').unwrap_or((req.url(), ""));
        let (mime, bytes): (&str, Vec<u8>) = match path {
            "/heatmap/" => (
                "text/html; charset=utf-8",
                include_bytes!("../../tools/heatmap/index.html").to_vec(),
            ),
            "/heatmap/style.css" => (
                "text/css",
                include_bytes!("../../tools/heatmap/style.css").to_vec(),
            ),
            "/heatmap/model.js" => (
                "text/javascript",
                include_bytes!("../../tools/heatmap/model.js").to_vec(),
            ),
            "/heatmap/viewer.js" => (
                "text/javascript",
                include_bytes!("../../tools/heatmap/viewer.js").to_vec(),
            ),
            "/heatmap/demo.js" => (
                "text/javascript",
                include_bytes!("../../tools/heatmap/demo.js").to_vec(),
            ),
            "/heatmap/points" => {
                if query == format!("after={}", self.total) {
                    let _ = req.respond(Response::empty(204));
                    return;
                }
                (
                    "application/json",
                    serde_json::to_vec(&json!({"total": self.total, "results": self.points}))
                        .unwrap(),
                )
            }
            _ => {
                let _ = req.respond(Response::empty(404));
                return;
            }
        };
        let mut response = Response::from_data(bytes);
        for (key, value) in [
            ("Content-Type", mime),
            ("Cache-Control", "no-store"),
            ("Cross-Origin-Resource-Policy", "same-origin"),
            ("X-Frame-Options", "DENY"),
            ("X-Content-Type-Options", "nosniff"),
        ] {
            response.add_header(Header::from_bytes(key, value).unwrap());
        }
        let _ = req.respond(response);
    }
}
