# Push subscriptions and notification opens

Enable `features = ["push"]` on `posthog-rune`. This re-exports
[`rune-notify`](https://github.com/anomalyco/rune/tree/b7eaa69d5e9cb3f5074d32c1540acaaad6027ea2/crates/rune-notify)
as `posthog_rune::rune_notify`. Automatic opens and subscription management
are independent. Both default to off.

| App | How to receive a notification | What Rune can track |
| --- | --- | --- |
| Local desktop alerts | Post with `rune_notify::post` | Clicks and action buttons, including Windows activation links |
| APNs on iOS | Enable push entitlements and use `apns_subscriptions` | Permission, device token changes and opens |
| App-managed APNs or Firebase | Pass the token from the provider and handle delivery in the app | Registration, removal and opens |

## Track opens

The automatic handler runs on every `rune_notify::Click`, including local
notifications. It queues a Rune UI update and captures
`$push_notification_opened` through the normal analytics client. Your
`PostHogState` receives the original click even if analytics is opted out,
the event filter drops it, or PostHog already counted the tap.

```rust
use posthog_rune::{Analytics, PostHog, PostHogAppExt, PostHogState, rune_notify};
use rune::{App, Tx};

#[derive(Default)]
struct Inbox {
    analytics: Analytics,
    selected: Option<String>,
}

impl PostHogState for Inbox {
    fn analytics(&mut self) -> &mut Analytics { &mut self.analytics }

    fn on_notification_click(&mut self, click: rune_notify::Click, _: &mut Tx) {
        self.selected = click.get("thread").map(str::to_owned);
    }
}

fn instrument(app: App<Inbox>, project_token: &str) -> App<Inbox> {
    app.posthog(PostHog::new(project_token).capture_push_notification_opened(true))
}
```

Rune Notify has one global click callback. If your app already owns it,
leave automatic opens off and call `analytics.capture_push_notification_opened(&click)`
from that callback. This also lets you limit collection to remote pushes.
Initialize your normal Rune Notify identity and permissions as usual.
On Windows, automatic opens also install `App::on_open_url`. A recognized
toast activation goes to the click handler. Other URLs follow the normal
[deep link path](../README.md#deep-link-attribution).
Validate routing data before acting on it.

### Workflow attribution and display text

Pass the original `posthog` JSON string through `Notification::info("posthog", value)`
when relaying a Workflows push through a local notification. Rune Notify
returns string user info and a button identifier. It does not return the
displayed title or body. The adapter keeps reply text, activation tokens and
other user info out of the event. For a provider that supplies the original
payload or to include display text, call the manual API.

```rust
use posthog_rune::{Analytics, PushOpen};
use serde_json::Value;

fn opened(analytics: &Analytics, payload: Value, delivery_id: &str) {
    analytics.capture_push_notification_opened(
        PushOpen::new().payload(payload).delivery_id(delivery_id)
            .title("Export ready").body("Your PDF is ready to download.").action("download")
    );
}
```

- Each key under `payload.posthog` becomes `$notification_<key>`, including
  `$notification_workflow_id`, `$notification_invocation_id` and
  `$notification_action_id`. Both a nested object and JSON string work.
- A button sets `$notification_action`. Optional `title`, `subtitle` and `body`
  set the corresponding `$notification_*` properties. Use `before_send` to
  edit or drop events. Replay masking does not redact these fields.
- As in [PostHog for iOS](https://posthog.com/docs/workflows/push/ios),
  repeats of one workflow invocation and action within five minutes are
  skipped unless both delivery IDs are present and differ. The last 20
  entries are kept in memory. Identifying a user preserves this history,
  while reset and opt-out clear it. The OS delivery ID stays local.
  Without an invocation ID, each call counts. Avoid handling one click twice.

## Register a device

[Connect a Workflows channel](https://posthog.com/docs/workflows/push) first.
Use the Firebase **project ID** for FCM or Apple **bundle ID** for APNs.
Each analytics instance manages one channel and token at a time.

```rust
use posthog_rune::{Analytics, PostHog, PostHogAppExt, rune_notify};
use rune::App;

fn instrument(app: App<Analytics>, project_token: &str) -> App<Analytics> {
    app.posthog(PostHog::new(project_token)
        .push_subscriptions("your-firebase-project-id")
        .watch_push_permission(true)
        .capture_push_notification_opened(true))
}

fn token_changed(analytics: &Analytics, token: &str) {
    analytics.register_push_notification_token(token);
}

// Call in response to an explicit user action.
fn ask_permission(analytics: Analytics) {
    rune_notify::request_permission(move |result| analytics.set_push_permission(result));
}
```

On iOS with direct APNs, replace `push_subscriptions` and `watch_push_permission`
with `.apns_subscriptions("com.example.inbox")`. It checks permission, requests
a device token when allowed, registers the raw bytes as lowercase hex and
forwards Rune's original result to `PostHogState::on_remote_notification_token`.
If APNs returns an error, the next successful permission check requests
the token again.
If your app owns that hook, use `push_subscriptions` and forward successful
bytes to `analytics.register_apns_token(&bytes)` instead.

Permission monitoring reads the current value without prompting and checks
again on focus. Linux also uses Rune Notify's single `on_permission_change`
callback. An app that owns this slot can omit monitoring and forward changes
using `set_push_permission`. Allowed and provisional permit delivery. Denied
or undetermined pause registration and remove an existing subscription.
An unavailable notification backend alone leaves the previous choice intact.

### Identity, delivery and privacy

Registration returns local admission. Inspect `push_subscription_status()`
for `Registered`, `Paused`, `NoChannel`, `Retrying` or `Failed`. In particular,
PostHog can return HTTP 200 without storing an unconfigured token. Call
`refresh_push_subscriptions()` after connecting a channel. The adapter checks
`push.appIds` at startup with a saved token or when the first token arrives.
It uses a separate config request because the Rust SDK does not expose this
field. Proxies must forward `/array/<project-token>/config` and both `POST`
and `DELETE` on `/api/push_subscriptions/`.

- `identify` and `reset` move the token to the current distinct ID.
  `opt_out` queues removal and parks the token. `opt_in` can resume it.
  `PersonProfiles::Never` disables registration. Use the `Analytics` methods
  for identity and consent so the adapter sees changes.
- `unregister_push_notification_token()` forgets the token and queues removal.
  Call it before logout if the device should stay unsubscribed after reset.
  For channels with identity verification, `push_identity_provider` receives
  the distinct ID and app ID on a worker for both operations. Fetch a signed
  token from your backend. Keep old account credentials available until the
  removal succeeds. The worker requests a new signature once on HTTP 401.
- Subscription requests bypass analytics `before_send`. They carry the project
  token, app ID, platform, device token, distinct ID and optional signature.
  Device tokens never go into analytics events. Signed credentials stay in
  memory. Use HTTPS in production.
- With disk persistence, `posthog-rune-push` stores the device token, permission
  decision, channel availability and last possible server binding in a private
  JSON file. It is unencrypted. `Persistence::Memory` disables disk storage and
  recovery after restart. Removal retries can require keeping the previous
  token and distinct ID until the server acknowledges the deletion.
- `flush_push_blocking(timeout)` waits for a delivery attempt. Check the status
  afterward. Temporary failures retry in the background. Normal `flush_blocking`
  and bounded shutdown also include push work.

## Verify locally

Run `cargo test --locked --features push --test push`. Tests use synthetic
tokens and loopback endpoints. On Linux, `dbus-run-session` starts a private
notification bus for the real Rune Notify callback test. No live project
or provider credentials are required.
