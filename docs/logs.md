# Logs in Rune

A log can appear alongside a recording, in [PostHog Logs](https://posthog.com/docs/logs), or in both places.
The two switches are independent. Both default to off.

| What you want | Cargo features | Builder options |
| --- | --- | --- |
| A console in replay | `session-replay` | `.session_replay(Replay::window().capture_console(true))` |
| Searchable records, even without replay | `logs` | `.logs(true)` |
| Both | `session-replay` and `logs` | Both options above |

## Connect the Rune logger

The [Rune logging facade](https://github.com/anomalyco/rune/tree/b7eaa69d5e9cb3f5074d32c1540acaaad6027ea2/crates/rune-log)
is named `rune-log`. Either feature re-exports it as `posthog_rune::rune_log`.
This example uses `Analytics` as the whole app state. If yours is a field,
use `state.analytics` inside the update.

```rust
use posthog_rune::{Analytics, PostHog, PostHogAppExt, Replay, rune_log};
use rune::App;

fn instrument(app: App<Analytics>, token: String) -> App<Analytics> {
    let app = app.posthog(
        PostHog::new(token)
            .logs(true)
            .log_service_name("notes")
            .log_level(rune_log::LevelFilter::Info)
            .session_replay(Replay::window().capture_console(true))
            .before_log(|mut log| {
                // This example only exports the editor's own messages.
                if log.target != "editor" {
                    return None;
                }
                log.attributes.remove("code.file.path");
                Some(log)
            }),
    );
    // Rune processes updates in order. The first one installs Analytics.
    app.handle().update(|analytics, _| {
        if let Err(error) = analytics.install_rune_logger() {
            eprintln!("Rune logger unavailable ({error})");
        }
    });
    app
}

fn save_finished() {
    rune_log::info!(target: "editor", "Draft saved");
}
```

Installation is optional. Rune permits one global logger per process.
`install_rune_logger()` returns `InstallLoggerError::InUse` if another
logger or a different live app owns it. It preserves the existing logger
and level. Reinstalling for the same app is safe. The bridge holds a weak
reference, so another app can claim it after shutdown. The global Rune
slot itself stays installed.

If you already have a logger, keep it and forward records to
`analytics.rune_logger()`. This per-app sink implements `rune_log::Log`,
works with multiple clients and leaves the global level alone.
The bridge only observes Rune records forwarded to it. It does not tap
stdout, stderr, `println!`, `log` or `tracing`.

## Structured logs

`capture_log` works without a global logger. It also works for console-only
apps. The return value tells you which queues admitted the message.

```rust
use posthog_rune::{Analytics, LogOutcome, LogRecord, rune_log::Level};

fn saved(analytics: &Analytics, bytes: u64) -> LogOutcome {
    analytics.capture_log(
        LogRecord::new(Level::Info, "Draft saved")
            .target("editor")
            .attribute("bytes", bytes)
            .attribute("autosave", true),
    )
}
```

The `logs` feature sends [OTLP/HTTP JSON](https://posthog.com/docs/logs/installation/other)
to `/i/v1/logs` under the configured PostHog ingestion host or proxy prefix.
It uses the same public project token and TLS selection as analytics, with
redirects disabled. No extra key or collector is needed. Use HTTPS in production.

- `service.name` defaults to `posthog-rune`. Set it to your app name.
  A string `$app_version` in `Config::platform_context` becomes `service.version`.
- Records include severity, message, timestamp and a nonempty target as
  `log.target`. Rune macros also supply module, file and line when available.
  Custom fields support JSON scalars, arrays and objects. Unsigned integers
  above `i64::MAX` travel as strings to preserve precision.
- `posthogDistinctId` and an active `sessionId` [link the record to the user
  and session](https://posthog.com/docs/logs/link-session-replay). An idle
  background log does not start a new session. Automatic screen tracking
  supplies `screen.name` and `rune_window`. Outside a window turn it uses the
  main window. Manual `analytics.screen(...)` supplies the last accepted name.
- These records use a separate endpoint and in-memory queue. They do not
  create analytics events or enter the SDK's disk queue.

### Trace context

Pass the current trace and span IDs to link a log to a distributed trace.

```rust
use posthog_rune::{Analytics, LogOutcome, LogRecord, rune_log::Level};

fn synced(analytics: &Analytics, trace_id: &str, span_id: &str, flags: u8) -> LogOutcome {
    analytics.capture_log(
        LogRecord::new(Level::Info, "Changes synced")
            .trace_id(trace_id)
            .span_id(span_id)
            .trace_flags(flags),
    )
}
```

The exporter writes the OTLP fields `traceId` (32 hex digits), `spanId`
(16 hex digits) and `flags` (one byte). It normalizes IDs to lowercase and
omits malformed or all-zero IDs without dropping the log. An explicit
`trace_flags(0)` means the trace was unsampled. Omit the call when unknown.
You can also set or clear these fields in `.before_log(...)` for records
from Rune macros. Replay console messages contain only the level and body.

### Log rate limits

With `.logs(true)`, each client accepts **500 structured logs per 10 seconds**
by default. All `Analytics` clones, `rune-log` messages and `capture_log` calls
for that client share the limit. To change it, set the maximum and window
on the builder.

```rust
use posthog_rune::PostHog;
use std::time::Duration;

let options = PostHog::new("phc_...")
    .logs(true)
    .log_rate_limit(100, Duration::from_secs(5));
```

The first accepted record starts a fixed window. Excess records are dropped
immediately. The next record at or after the boundary starts a fresh window.
Unused capacity does not carry over. Filtering, queue rejections and retries
cost no allowance. Flushing or switching accounts does not reset the limit.

For a rate-limited call, `LogOutcome.structured` is `false`. The message can
still reach the replay console. `analytics.log_stats().rate_limited` counts
these drops and is included in `dropped`.

Set `.log_rate_limit(0, Duration::ZERO)` to disable the cap. Either zero
argument is sufficient. The [queue and record size limits](#privacy-and-delivery)
still apply.

## Replay console

The console works with whole-window and isolated subtree replay. It records
app-wide messages even if they came from outside the recorded subtree.
It requires an eligible recording, a visible window and an active session.
Enable recording in the project and explicitly opt in to console capture
in the app. The Rust SDK exposes the recording decision, but does not expose
a separate remote console switch to the adapter.

The console receives only severity and message in the
[native replay format](https://github.com/PostHog/posthog-ios/blob/42bb10d1e53548c399c23a610b7b867247bef33e/PostHog/Replay/Plugins/Console%20Logs/PostHogSessionReplayConsoleLogsPlugin.swift).
The adapter keeps at most 64 pending messages. It truncates each message
after 2,000 Unicode characters and appends `...[truncated]`. It attaches
recent messages to the next eligible screenshot for the same person and
session before SDK `before_send` hooks. Messages older than five seconds
at frame acquisition are dropped. A log never forces a redraw. If there is
no subsequent frame, a message can still appear in structured logs alone.

## Privacy and delivery

`Info` is the default maximum verbosity. Use `.log_level(...)` to change
it for both paths. Rune macros also obey their compile-time and global
levels. `LevelFilter::Off` disables both destinations.

**Screen masks do not redact logs.** Avoid sensitive message text and
attributes. Use `.before_log(...)` to edit the body, target or attributes,
including identifiers, or return `None` to discard the message. Filters run
in registration order on the emitting thread. Keep them fast. A panicking
filter drops that record, and recursive log calls are suppressed. The SDK's
`before_send` hook sees completed replay snapshots, but never OTLP requests.

`analytics.opt_out()` blocks new calls and clears pending console messages,
unsent structured logs and scheduled retries. An HTTP request already in
flight may finish. Account changes clear pending console messages. Already
admitted structured logs retain their original attribution.

One background worker batches structured logs. It uses the SDK settings
for queue length, batch size, interval and timeouts. The queue is capped
at 4,096 waiting records and 4 MiB. The default is 1,000 waiting records
and a flush every 20 records or 10 seconds. Each record is limited to
64 KiB of encoded JSON, with nested attributes up to 12 levels deep.
New records are dropped when full. Network failures and HTTP 429, 502,
503 and 504 get up to two retries. Delivery is best effort.

Rune quit cleanup starts both drains with a shared time budget.
`analytics.flush_logs_blocking(timeout)` returns false on timeout. Check
`analytics.log_stats()` for accepted, sent, failed and dropped counts.
`analytics.flush_blocking()` also requests log delivery and returns the
SDK's own report. Keep blocking flushes off the UI thread.

## Verify delivery

```sh
cargo run --locked --features session-replay,logs --example replay_check -- --logs
```

The example renders a synthetic search, logs twice with Rune macros and
once with typed fields, and checks for three console messages and three
structured acknowledgments on loopback. Pass only `--features session-replay`
to exercise the console alone.

For a test project, [configure the project token and host](../README.md#verify-a-recording)
and append `--send` after `--logs`. This writes one recording, a screen
event and three structured logs. Open the printed session in Replay. Look
for two info messages and one warning. In Logs, filter by service
`posthog-rune-replay-check` and the printed session ID. The final
`Trail search completed` record includes `cache_hit` and `result_count`.
