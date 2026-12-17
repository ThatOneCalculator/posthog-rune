# posthog-rune

PostHog analytics for native [Rune](https://github.com/anomalyco/rune) apps. This
independent integration uses the [official Rust SDK](https://github.com/PostHog/posthog-rs)
with its `stateful` feature. The SDK owns identity, consent, sessions, flag
caching, persistence and delivery. The adapter connects those to the Rune UI.

[Compare features with PostHog for JavaScript and iOS](docs/feature-comparison.md)

## Try it locally

```sh
cargo run --locked --example desktop
```

The [demo](examples/desktop/main.rs) runs a loopback server with an in-memory
queue and a sample feature flag. No account or credentials are needed. Watch
the terminal while clicking **Save draft** and **Reset**. Pause analytics and
save again. The counter still changes while event collection is paused.
Open **Activity** and choose **Back to drafts**. The terminal shows each
screen change and the time spent on the previous screen.

To try the click collectors, press **Reset** three times quickly while the
count is zero, then wait three seconds. The server should receive one
`$rageclick`, a `$dead_click` and three `rune_heatmap` points. Open the
**Live heatmap** URL printed in the terminal to [see the presses](#heatmap-viewer).
On Linux and Windows, pass a sample launch link to exercise attribution as well.

```sh
cargo run --locked --example desktop -- 'notes://draft?utm_source=demo&utm_campaign=launch'
```

To try [window replay](#session-replay), run
`cargo run --locked --example desktop --features session-replay`. Resize
the window, click **Save draft** and press Tab. The demo prints frame sizes
and counts of pointer and keyboard records alongside event names. It keeps
screenshots in memory and sends them only to the local server.

To try [replay console messages and structured logs](#logs), run
`cargo run --locked --features session-replay,logs --example replay_check -- --logs`.
It renders a synthetic search and checks delivery to a local server.

To try the [native survey gallery](#native-surveys), run
`cargo run --locked --features surveys --example survey`. Its ten examples
use the same local, in-memory server and require no credentials. Choose
**Rich text and images** to see the gallery load a heatmap from the server.

To try [Early Access Features](#early-access-features), run
`cargo run --locked --features early-access --example early_access`.
Open **Manage previews**, turn on **Heatmap previews** and join the
**Draft history** waitlist. Close the panel to see which flags changed.
The example runs entirely on loopback.

## Add to an existing app

For a sibling checkout, add these dependencies to the app's manifest.

```toml
[dependencies]
posthog-rune = { path = "../posthog-rune" }
rune = { git = "https://github.com/anomalyco/rune", rev = "b7eaa69d5e9cb3f5074d32c1540acaaad6027ea2" }
```

Use the same Git URL and revision for every Rune crate. This
[Rune revision](https://github.com/anomalyco/rune/tree/b7eaa69d5e9cb3f5074d32c1540acaaad6027ea2)
requires **no workspace patches**. If upgrading from the previous pin, remove
the nine Rune-specific entries from the workspace's `[patch.crates-io]` table.
Follow [Rune's upgrade guide](https://github.com/anomalyco/rune/blob/dev/crates/rune/README.md#bumping-rune)
when changing revisions. CI checks the pins against Rune's own manifest.

Add an `Analytics` field to your state. Several Rune hooks take function
pointers, so they get the client from the state of the app handling the event.

```rust
use posthog_rune::{Analytics, PostHog, PostHogAppExt, PostHogElExt, PostHogState};
use rune::{App, AppSpec, Cx, El, col, el, text};

#[derive(Default)]
struct State {
    analytics: Analytics,
    saves: u32,
}

impl PostHogState for State {
    fn analytics(&mut self) -> &mut Analytics { &mut self.analytics }
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let save = el().key("save").role("button").label("Save").focusable(true)
        .size(120., 44.).center().child(text("Save"))
        .track("document_saved")
        .on_press(|s: &mut State| s.saves += 1);
    col().w_full().h_full().center()
        .child(text(format!("Saved {} times", s.saves)))
        .child(save)
}

fn main() {
    let spec = AppSpec::new("Notes", (480., 360.), State::default, view);
    let mut app = App::new(spec);
    if !rune::is_headless() {
        let token = std::env::var("POSTHOG_PROJECT_TOKEN").expect("project token");
        app = app.posthog(PostHog::new(token)
            .track_lifecycle(true)
            .initial_screen("Editor"));
    }
    app.run();
}
```

Use a **project token**, never a personal API key. The US ingestion host is
the SDK default. Set `.host("https://eu.i.posthog.com")` for EU or use a full
reverse proxy URL. Check the URL carefully because the SDK falls back to
the US host for an invalid host. The default `tls` feature uses PostHog's
Rustls provider. Apps installing their own provider can set
`default-features = false, features = ["tls-no-provider"]` and install it
before startup. Turning off both TLS features is for HTTP-only setups.

## Events, identity and consent

The default `Analytics` field is inert. Installing the adapter initializes the
SDK locally and queues an update on the app handle. The field becomes available
when Rune drains that update, after `AppSpec::init` and `setup`. Cloning an installed
handle shares the same client across threads. For standalone use,
`Analytics::from_client` accepts an `Arc<stateful::Client>`.

```rust
use posthog_rune::{Analytics, stateful::Capture};

fn signed_in(analytics: &Analytics, user_id: &str) {
    analytics.identify(user_id);
    analytics.screen("Library");
    let mut event = Capture::new("import_started");
    event.properties.insert("source".into(), "menu".into());
    analytics.capture(event);
}
```

- Call `capture("event_name")` for an event without properties. A successful
  return reports local admission. Network delivery happens asynchronously.
- `.track(name).on_press(...)` and `.on_press_tx(...)` emit after the handler
  returns. Report an asynchronous operation's success from its completion
  handler instead. On this Rune revision, omit the handler on disabled controls.
- Use `.track_screen::<State>("Settings")` on a keyed route root to send
  `$screen` on mount. Use a distinct key for each route. Alternatively call
  `analytics.screen("Settings")` when navigation succeeds. Use stable names
  without window titles, document names or URLs.
- For opt-in collection, set `.opt_out_by_default(true)` and call
  `analytics.opt_in()` after consent. `opt_out()` stops new collection.
  Previously admitted events can still be delivered. `reset()` clears identity
  and the stored consent choice, reverting to the configured default. Reset
  before switching between identified users.
- The SDK can fetch remote configuration and flags while opted out. For
  zero network activity before consent, defer SDK initialization. The example
  above skips installation in Rune CLI previews.
- Use `.configure(|cfg| { ... })` for the SDK's `before_send`, `on_error`,
  `instance_name`, or `persistence` options. The default disk namespace
  depends on project token and instance name. Use separate names or
  `Persistence::Directory` for independent apps sharing a token, and
  `Persistence::Memory` for ephemeral storage.

### Session-only properties

Use `register_for_session` for context such as a flow or temporary mode
that applies to subsequent events from any clone of the installed handle.

```rust
use posthog_rune::Analytics;

fn import(analytics: &Analytics) {
    analytics.register_for_session([("flow".into(), "import".into())].into());
    analytics.capture("files_selected");
    analytics.unregister_for_session("flow");
}
```

Registration can start an automatic foreground session. In manual mode,
call `start_session()` first. Registration returns `false` for an empty map,
when opted out, when no session is available, or for `Analytics::from_client`,
which wraps a client whose hooks are already installed.

Session properties fill missing fields before your `before_send` filters.
Explicit values and properties already set by the SDK, including `register`,
take precedence. Reusing a session key replaces its value. Session properties
never enter replay snapshots. They expire on session rotation, end, reset,
opt-out or app exit, even when the session ID itself persists across launches.

### Install and update events

Enable lifecycle tracking and pass the version from the application crate.
Supply a build number too if you release multiple builds of the same version.

```rust
use posthog_rune::PostHog;

let options = PostHog::new("phc_...")
    .track_lifecycle(true)
    .app_version(env!("CARGO_PKG_VERSION"))
    .app_build(42);
```

With disk persistence the first tracked launch sends `Application Installed`
before `Application Opened`. A change to a known version or build sends
`Application Updated` with `previous_version` and `previous_build` when
available. The current values are `$app_version` and `$app_build` on events.
Numeric builds travel as integers. A build label such as `42-beta` stays a string.

The adapter keeps the last launch's version and build under
`posthog-rune-lifecycle`, scoped to the project, host and instance.
This marker survives `reset()` and window recreation. It advances even if
consent or a filter suppresses the event, so it won't be sent later.
Memory-only clients and clients without usable storage skip install and
update detection. Other lifecycle events still work.

### AI trace feedback and metrics

Use the same `$ai_trace_id` as the generation you're evaluating. The SDK
attaches the current person and session to both events.

```rust
use posthog_rune::Analytics;

fn rated(analytics: &Analytics, trace_id: &str, feedback: &str, helpful: bool) {
    analytics.capture_trace_feedback(trace_id, feedback);
    analytics.capture_trace_metric(trace_id, "helpful", helpful);
}
```

Like posthog-js, these helpers send `$ai_feedback` and `$ai_metric` through
the regular analytics queue. Trace IDs and metric values are sent as strings.
Use `before_send` to filter free-form feedback in `$ai_feedback_text`.

## Automatic screen tracking

Give the adapter a function that reads your app's current route. The
[desktop demo](examples/desktop/main.rs) does this with a boolean. Apps
with a router can return a string borrowed from state.

```rust
let options = PostHog::new(token)
    .track_screens(true)
    .screen_resolver(|s: &AppState| s.route.name());
App::new(spec).posthog(options).run();
```

A resolver enables tracking by itself. It binds the options to the state
type, so a function returning these options can use `PostHog<AppState>`.
The default `PostHog` type still works for options without a resolver.
Use `.track_screens(false)` last to disable the hooks.

Rune checks the route at the beginning and end of each window's turn,
including clicks, keyboard events, frames and queued updates. Keep the
resolver fast and free of side effects. A press that opens Settings belongs
to the screen where it started. Captures after the turn use Settings.
Intermediate changes inside a single handler collapse to its final route.
To change context immediately inside the handler, call
`s.analytics.screen("Settings")` after committing that route.

| Event | Properties |
| --- | --- |
| First `$screen` per window | `$screen_name`, `rune_window` |
| Subsequent `$screen` | Same fields plus `rune_previous_screen` and `rune_previous_screen_duration_ms` |
| `rune_screen_leave` on close or quit | `$screen_name`, `rune_window`, `rune_screen_duration_ms`, `rune_reason` (`close` or `quit`) |

Durations measure visible elapsed time using a monotonic clock. A hidden
window pauses its timer and resolves the latest route when shown. Losing
focus alone leaves the timer running. Reset and opt-out discard history
without sending a final event. An abrupt process exit can lose the final
duration.

Repeated names within a window produce one visit, including manual
`screen` calls and `track_screen` mounts. A repeated manual call returns
`CaptureOutcome::Dropped`. Going back to an earlier screen starts a new
visit. Blank resolver results keep the current screen. `initial_screen` is
the fallback for the first primary visit. With `track_screens(true)` alone,
the initial name defaults to the window key and you can navigate with
mounts or manual calls. With tracking off, the original SDK behavior
applies, including repeated manual events.

### Shared windows

Use `window_screen_resolver` to select the route by Rune window key. The
main app observes shared window turns automatically. Add `track_screens()`
on each shared spec to connect its own hide, show and close hooks. This
also releases its history so you can reuse the key after closing it.

```rust
use posthog_rune::PostHogSharedWindowExt;
use rune::SharedWindowSpec;

let options = PostHog::new(token)
    .window_screen_resolver(|s: &AppState, key| match key {
        "main" => s.route.name(),
        "inspector" => s.inspector.tab_name(),
        _ => key,
    });
let mut app = App::new(spec).posthog(options);
app.shared_window(
    SharedWindowSpec::new("inspector", "Inspector", (360., 480.), inspector_view)
        .track_screens(),
);
```

Choose stable screen names and window keys. Both are sent to PostHog.
Events including heatmap points and exceptions receive the active window's
context before your SDK `before_send` filters. Background threads and
captures outside a turn default to `main`. Set `rune_window` on an event to
target another known window. An explicit `$screen_name` takes precedence.
Automatic replay follows the main window and uses the screen at frame
acquisition, even if the SDK finishes encoding after a transition.
Windows with independent app state need their own installation.

## Reactive flags

On first ready the SDK listener schedules `AppHandle::update` for cached flags
and subsequent load completions, including failures. Read the latest cache in
the view. This avoids applying an old user's queued flag snapshot after a reset.

```rust
let enabled = s.analytics.flag("new-editor").is_some_and(|flag| flag.enabled);
```

`flag` returns the cached result, including variant and payload, or `None`
when unavailable. Rendering does not send exposure events. At the point of
actual use, `s.analytics.feature_flag("new-editor").is_enabled()` uses the
SDK's exposure policy. Call `reload_feature_flags()` to request a refresh.
Override `PostHogState::on_flags_changed` for additional UI changes or use
`configure` to register SDK diagnostic callbacks.

## Early Access Features

Enable the Cargo feature `early-access` and install
`PostHog::new(token).early_access(true)`. Mount the panel on the main root
and open it from a settings button, menu item or shortcut.

```rust
use posthog_rune::{Analytics, PostHogElExt};
use rune::{Cx, El, col, el, text};

fn view(analytics: &Analytics, cx: &mut Cx<Analytics>) -> El {
    let manage = el().key("previews").role("button").label("Manage previews")
        .focusable(true).press_on_return().padding(12.)
        .child(text("Manage previews"))
        .on_press(|s: &mut Analytics| { s.show_early_access_features(); });
    col().w_full().h_full().center()
        .child(manage).with_early_access_features(cx, analytics)
}
```

**Previews** lists alpha and beta features. **Coming soon** lets people
join or leave a concept's waitlist. Use `analytics.flag(key)` for access
decisions, including after enrollment. To build your own settings screen,
use [the catalog and enrollment API](docs/early-access.md#custom-ui).

## Native surveys

Enable the Cargo feature `surveys`, create an [API survey](https://posthog.com/docs/surveys/surfaces/api)
in PostHog, and use its ID in your app. The adapter renders native Rune
controls following the PostHog JS survey design. The app chooses when to ask.

```rust
use posthog_rune::{Analytics, PostHog, PostHogAppExt, PostHogElExt};
use rune::{App, AppSpec, Cx, El, col, el, text};

fn view(analytics: &Analytics, cx: &mut Cx<Analytics>) -> El {
    let feedback = el().key("feedback").role("button").label("Leave feedback")
        .focusable(true).press_on_return()
        .size(150., 44.).center().child(text("Leave feedback"))
        .on_press(|a: &mut Analytics| {
            a.show_survey("your-survey-id");
        });
    col().w_full().h_full().center()
        .child(feedback).with_surveys(cx, analytics)
}

fn main() {
    let token = std::env::var("POSTHOG_PROJECT_TOKEN").unwrap();
    let spec = AppSpec::new("Editor", (800., 600.), Analytics::default, view);
    let app = App::new(spec).posthog(PostHog::new(token).surveys(true));
    app.run();
}
```

Call `analytics.show_survey("your-survey-id")` from an action or completion
handler, for example after a successful export. With a custom `PostHogState`,
use `.with_surveys(cx, &s.analytics)` on the full-window root. The host uses no
global app hook. Enabling surveys includes `desktop_os` in flag evaluations.
[Survey setup and behavior](docs/surveys.md) covers OS targeting, shuffling,
HTML descriptions, image requests, privacy and the visual comparison.

## Click collection

Each collector is off by default and works independently. Enable the ones
you need and attach **one** passive observer to the full-window root.

```rust
let options = PostHog::new(token)
    .autocapture(true)
    .rage_clicks(true)
    .dead_clicks(true)
    .heatmaps(true);

// In your Rune view, after building the root element
root.observe_all_presses(&s.analytics)
```

The observer records primary pointer downs. These can include a press
that is later cancelled. Use `.track(...)` for completed activations,
including keyboard input. Interactive controls can be unkeyed. To limit
observation to specific keys, use
`root.observe_presses(&s.analytics, &["save", "reset"])` instead. An empty
list observes nothing. Rage clicks, dead clicks and heatmaps also recognize
a named passive group or image when there is no interactive target.

| Option | Event | When it fires |
| --- | --- | --- |
| `autocapture(true)` | `$autocapture` | Each matching interactive control |
| `rage_clicks(true)` | `$rageclick` | Once on the third consecutive press on the same target in the same window, each within one second and 30 logical points of the previous press (Manhattan distance) |
| `dead_clicks(true)` | `$dead_click` | The latest unmodified press in the main window has no observed UI response after three seconds |
| `heatmaps(true)` | `rune_heatmap` | One normalized point per matching press |

### Control text and labels

Like the [iOS SDK](https://posthog.com/docs/libraries/ios#posthogconfigcaptureautocaptureelementtext),
**control text is on by default** once you enable a collector. All four
events include the target role and available metadata in `$elements`.
Only `rune_heatmap` includes coordinates.

- `$el_text` contains the control's text, including ordinary input values,
  or the first visible direct text child, such as a button title. Rune
  samples the presented frame at press time. Whitespace is normalized and
  text longer than 255 characters is shortened with an ellipsis.
- `.posthog_label("Save draft")` assigns a developer label. The nearest
  such label wins, followed by the control's `.test_id(...)`. These supply
  both the identifier and `attr__aria-label`, following the
  [SwiftUI identifier convention](https://github.com/PostHog/posthog-ios/blob/42bb10d1e53548c399c23a610b7b867247bef33e/PostHog/Autocapture/SwiftUITapAutocapture.swift#L188-L207).
  A Rune key supplies a fallback identifier only. The adapter keeps
  accessibility descriptions and internal element paths out of the payload.
- Set `.capture_autocapture_element_text(false)` on `PostHog` to omit
  control text and values across all four collectors. Developer labels,
  test IDs and keys remain eligible. Use stable identifiers.

Secure text inputs, inert or exiting elements and subtrees marked with
`ph-no-capture` in their accessibility label or test ID are skipped.

Use `.ignore_presses()` on a subtree to exclude it from all four passive
collectors. Put it on the whole control to exclude its title as well.
For finer control, use `.ignore_rage_clicks()` on a stepper,
`.ignore_dead_clicks()` on a copy button or `.ignore_heatmaps()` on a control.
These exclusions leave explicit events and replay unchanged.

### Dead click detection

Rune's shared timer schedules a UI-thread check of the presented element
tree at the deadline. For delays of at least 500 ms, it also checks after
250 ms. The adapter compares a local fingerprint of the layout, structure,
focus, selection state, scrolling and displayed text. Hover and press styles
are ignored. Neither the tree nor its fingerprint is sent. A new press,
screen change, identification, reset or opt-out cancels the previous check.
Set `.dead_click_timeout(duration)` to adjust the delay (50 ms to 60 s).

This is a heuristic. A change elsewhere in the window can hide a dead click,
and a short-lived response can disappear before the check. Call
`s.analytics.acknowledge_click()` in the handler for successful actions
without lasting visual feedback. Use the `Analytics` methods for identity,
screen and consent changes so the adapter can clear its pending observations.

### Heatmap points

`rune_heatmap` is a custom event for the [local viewer](#heatmap-viewer) or
your own analysis. It does not populate PostHog's
[web heatmaps](https://posthog.com/docs/toolbar/heatmaps).

| Properties | Meaning |
| --- | --- |
| `rune_key`, `rune_role` | Developer identifier if available and accessibility role |
| `rune_x`, `rune_y` | Position in the observer root, from 0 to 1 |
| `rune_target_x`, `rune_target_y` | Position within the target, from 0 to 1 |
| `rune_width`, `rune_height`, `rune_scale` | Root size in logical points and device pixels per point |
| `rune_target_width`, `rune_target_height` | Drawn target size in logical points |
| `rune_scroll_x`, `rune_scroll_y` | Combined scroll offsets affecting the target, in logical points |

Coordinates start at the top left and are rounded to the nearest thousandth.
No mouse movement, keystrokes or screenshots are collected by this option.

## Heatmap viewer

Open [tools/heatmap/index.html](tools/heatmap/index.html) directly in a browser
from your checkout. The viewer starts with synthetic presses over a reference
image of the desktop demo. It runs offline with no installation or API keys.

![Sample heatmap over the Rune demo, with a ranked list of controls](docs/heatmap.png)

**Live demo.** Run `cargo run --locked --example desktop` and open the
loopback URL printed at startup. Press **Save draft** or **Reset** in Rune.
Open **Activity**, then press **Back to drafts**. Use the screen selector to
see the presses on each screen. A navigation press belongs to the screen it left.
The viewer refreshes once a second and shows the latest 10,000 heatmap
points received by the local demo server. **Pause** in the viewer freezes
the chart. **Pause** in Rune stops collection. The server and its in-memory
history exist only in the example.

**Your app.** Enable `.heatmaps(true)`, attach a [press observer](#click-collection)
and give each screen a stable name. In the viewer, click **Get PostHog data**.
Copy the query into the [PostHog SQL editor](https://posthog.com/docs/sql),
export the result as CSV and choose **Import data**. The query groups identical
points and weights them by count. It covers the last 30 days and returns up to
50,000 rows. Narrow the time range or screen if you reach the limit.
You can also drop a JSON event array, SDK batch, JSONL file or PostHog query
response with `columns` and `results` onto the viewer.

- Choose a screen, window, logical size and scroll offset. The viewer starts
  with the busiest group. It separates windows by `rune_window` when
  [screen tracking](#automatic-screen-tracking) is enabled. Older exports
  without window keys remain a separate group. A 2× display uses the same
  normalized coordinates as a 1× display.
- **Add screenshot** accepts a local PNG, JPEG or WebP of the selected
  view. Match its aspect ratio and exclude OS window decorations. The demo
  includes static Drafts and Activity references at 440 × 420. Imported data
  starts on a grid. No screenshots are taken automatically.
- Select a control in the ranking to isolate its presses. **Control** switches
  to target-relative coordinates for a named control at one size. The viewer
  crops the window image if the target has a consistent location. Otherwise,
  use the grid or add a screenshot of the control. Unnamed controls are grouped
  by role in **Window** view.
- **Density** uses a smoothed count relative to the busiest spot in the
  current view. **Points** shows the recorded locations. Hover to see the
  exact number of presses inside the circle.
- **Export PNG** saves the current chart, including the visible screenshot.
  **Save data** saves all loaded points and counts as JSON, without
  screenshots, control text or user IDs. Both exports can include sensitive
  information such as app-specific identifiers. Files stay local.

## Deep link attribution

Enable `.deep_link_attribution(true)` to capture `Deep Link Opened` on
Rune's `on_open_url` hook. Your app still registers its URL scheme with the
OS. Use `rune::url_schemes(["notes"])` at startup to restrict launch arguments
to your app's scheme on Windows and Linux.

The adapter forwards the original URL to `PostHogState::on_open_url` even
if parsing or collection is skipped. Validate the link before acting on it.
If your app owns the hook, install it **after** `.posthog(...)` and call
the helper once, after checking the link.

```rust
app.posthog(options.deep_link_attribution(true))
    .on_open_url(|s, url, tx| {
        if is_allowed_link(url) {
            s.analytics.capture_deep_link(url);
            route(s, url, tx);
        }
    })
    .run();
```

As in [PostHog for iOS](https://github.com/PostHog/posthog-ios/blob/42bb10d1e53548c399c23a610b7b867247bef33e/PostHog/AppLifeCycle/PostHogDeepLinkHelper.swift#L16-L28),
**the open event contains the full URL** in `url`, including the query
and fragment. This can include login codes and tokens. Use `before_send`
to redact `url` or drop sensitive opens. Automatic collection runs before
the state routing callback.

Rune supplies no referrer. When you have one, call
`analytics.capture_deep_link_with_referrer(url, source)` from your own hook
in place of `capture_deep_link`. The event includes `$referrer` and, for a
referring URL with a host, `$referring_domain`.

Only the five campaign fields carry forward to future events. Rune extracts
the first nonempty decoded value for each of `utm_source`, `utm_medium`,
`utm_campaign`, `utm_term` and `utm_content`. Other query parameters stay
inside `url`.

The first accepted campaign supplies `$initial_utm_*`. Each new campaign
replaces all current `utm_*` fields together. A link with no valid tags
leaves the saved campaign unchanged. SDK storage preserves the two sets
across restarts until `reset()`. Identification adds them to `$set_once`
and `$set` when person processing is enabled, preserving caller-supplied
properties. Disabling attribution suppresses the stored tags on new events.
If you filter campaign data in `before_send`, check both initial and current
fields, including their copies in the person properties. Dropping the link
event prevents it from updating the stored campaign.

## Push notifications

Enable the `push` Cargo feature. To count notification clicks, add
`.capture_push_notification_opened(true)` to the builder. This works with
local desktop notifications even without a push provider.

```rust
use posthog_rune::{Analytics, PostHog, PostHogAppExt, rune_notify};
use rune::App;

fn instrument(app: App<Analytics>, token: &str) -> App<Analytics> {
    app.posthog(PostHog::new(token).capture_push_notification_opened(true))
}

// For an app that already owns rune_notify::on_click, leave automatic
// opens off and call this from the existing handler.
fn opened(analytics: &Analytics, click: &rune_notify::Click) {
    analytics.capture_push_notification_opened(click);
}
```

For [PostHog Workflows](https://posthog.com/docs/workflows/push), add
`.push_subscriptions(app_id)` and supply the APNs or Firebase device token,
or use `.apns_subscriptions(bundle_id)` for automatic iOS registration.
Desktop notification permission alone supplies no remote delivery token.
See [push subscriptions and opens](docs/push.md) for permission changes,
account switching, click routing and delivery checks.

## Logs

| Destination | Cargo feature | Enable in the app |
| --- | --- | --- |
| Console messages next to replay frames | `session-replay` | `.session_replay(Replay::window().capture_console(true))` |
| Structured records in PostHog Logs | `logs` | `.logs(true).log_service_name("notes")` |

Both are opt-in. Send a typed record directly from an installed handle.

```rust
use posthog_rune::{Analytics, LogRecord, rune_log::Level};

fn saved(analytics: &Analytics, bytes: u64) {
    let _ = analytics.capture_log(
        LogRecord::new(Level::Info, "Draft saved")
            .target("editor")
            .attribute("bytes", bytes),
    );
}
```

For Rune macros, call `analytics.install_rune_logger()` once after setup.
If the app already has a logger, forward records to `analytics.rune_logger()`.
Use `.before_log(...)` to filter both paths. Structured logs default to
[500 records per 10 seconds per client](docs/logs.md#log-rate-limits).
Replay console messages are independent of that limit. Replay masks only
protect pixels and input data. See [logging setup, privacy and delivery](docs/logs.md)
for an example with both destinations and a filter.

## Error tracking

Pass these options to `App::posthog` to include messages and symbolicated
stacks. All three switches default to `false` and work independently.

```rust
use posthog_rune::PostHog;

let options = PostHog::new("phc_...")
    .track_panics(true)
    .capture_stack_traces(true)
    .capture_error_messages(true)
    .sanitize_exception(|report| {
        for error in &mut report.exceptions {
            if error.value.contains("token=") {
                error.value = "Private request failed".into();
            }
        }
        true
    });
```

**Recoverable errors.** Call `analytics.capture_exception(&error)` when
handling a failed operation. It returns the SDK's `CaptureOutcome`. The
outer error comes first, followed by its `Error::source()` chain. PostHog
normally groups occurrences automatically. To group different failures
under one issue, pass the same stable [fingerprint](https://posthog.com/docs/error-tracking/fingerprints).
Keep user IDs and other per-occurrence data out of fingerprints.

```rust
use posthog_rune::{Analytics, ExceptionOptions};

fn save_failed(analytics: &Analytics, error: &std::io::Error) {
    analytics.capture_exception_with(
        error,
        ExceptionOptions::new().fingerprint("editor:save-failed"),
    );
}
```

**Panics.** `track_panics(true)` enables Rune's recovery UI. Each panic
caught by Rune produces a handled `RunePanic` with `rune_phase`, `rune_count`
and `rune_repeat`. This requires unwinding. For fatal signals and aborts,
enable [native crash reporting](#native-crash-reporting) separately.
An ordinary unwind outside Rune recovery does not trigger either path.
With stack capture on,
the adapter chains the existing Rust panic hook once and saves unresolved
frames on the Rune thread before unwinding. Only Rune's recovery callback
reports the panic. If you install a process hook later, chain the previous
one to preserve the stack. For a custom Rune `on_panic`, leave tracking
enabled and call `analytics.report_panic(report)` from the combined handler.

**Source locations.** A panic stack points to the failing code. A manual
stack points to the call that reported the error. The adapter resolves
symbols locally, keeps source basenames and sends up to 64 frames, with
the innermost frame last. The call site includes a filename, line and column
even when symbols are stripped. To preserve function names and locations for
the rest of the stack, keep debug information with your app, for example
in the root workspace's `Cargo.toml`.

```toml
[profile.release]
debug = "limited"
strip = "none"
```

**Messages and filtering.** Without message capture the adapter uses the
error type or Rune phase and skips `Display`. Enabling it includes panic
payload strings and the `Display` value of each source. Rust erases source
types, so unrecognized sources are called `Error`. The chain is limited to
50 entries and each value to 2,048 UTF-8 bytes. Messages can contain user
data. The synchronous `sanitize_exception` callback can edit the entire
chain, remove frames, or set `report.fingerprint` for either kind of error.
Return `false` to discard a report. If the callback unwinds, the report
is also discarded. This filter affects analytics only. The local panic hook
and Rune recovery UI can still display the original payload.

**Context.** Both paths use the stateful client's `$exception` event,
consent, queue and `before_send` filters. Use `analytics.screen("Editor")`
or a tracked route to supply the current screen. When [replay](#session-replay)
is active, PostHog links the recording by the same session ID. Reporting
an error never starts a recording. [Try the synthetic check](#verify-a-recording)
to inspect both together.

### Release symbols

Use `.capture_stack_traces(true).server_side_symbolication(true)` to send
instruction addresses, module base addresses and build IDs for PostHog to
resolve. These options work for recoverable errors and Rune panics without a
helper. Each event includes only the images referenced by its remaining
frames. Clear `frame.native` in `sanitize_exception` to remove an address,
or clear `report.frames` to omit the entire stack.

Keep the unstripped build in CI. Use the release profile above at the
application workspace root. `limited` retains function records that can be
missing with `line-tables-only` even when a local tool can show the line.
On macOS, add `split-debuginfo = "packed"` to produce a dSYM. On Linux,
check for a GNU build ID with `readelf -n`. Build once, upload the symbols
and distribute a stripped copy of **that same build**.

```sh
# Build the actual application in its workspace.
cargo build --locked --release --bin notes
# From this checkout, first inspect the upload plan.
python3 scripts/symbols.py upload ../notes/target/release/notes
# For macOS use the path to notes.dSYM instead.
HOG_PROJECT_ID=12345 python3 scripts/symbols.py upload ../notes/target/release/notes --send
```

The [symbol script](scripts/symbols.py) uses `HOG_BIN`, an installed `hog`,
or a pinned CLI via `npx`. Use `hog auth login` locally. For CI, scope
`HOG_PERSONAL_API_KEY` with `error_tracking:write` to the upload step and
set the numeric `HOG_PROJECT_ID` and regional `HOG_HOST`. The script omits
source contents. Debug symbols can still disclose names and build paths.
Keep personal keys and symbol files out of the shipped app.
See [PostHog's Rust symbol guide](https://posthog.com/docs/error-tracking/upload-source-maps/rust).

Run `python3 scripts/symbols.py check` for a local dry run. It builds the
[synthetic example](examples/symbol_check.rs), strips a temporary copy
and matches the linker, uploader and two captured debug IDs. One panic is
intentional. Add `--system-only` to skip the CLI. For a hosted check,
set the upload credentials plus the matching public `POSTHOG_PROJECT_TOKEN`
and ingestion `POSTHOG_HOST`, then run `python3 scripts/symbols.py check --send`.
This uploads the example's symbols and sends one screen and two exceptions
tagged `rune_symbol_check`. Find the printed session in Error Tracking and
inspect the stack for `synthetic_save` and `synthetic_refresh` in
`symbol_check.rs`. Frames without local names use the main executable as
the app boundary, which can include statically linked dependencies.
The [CI workflow](.github/workflows/native.yml) keeps
pull requests local. A manual run on the default branch can upload the
example's symbols without sending events.

### Native crash reporting

Enable the Cargo feature `native-crashes`, build the matching helper from
this checkout and package it alongside your app executable. On Windows
include the `.exe` suffix. On macOS, sign the helper with the app and put it
in `Contents/MacOS`, or configure an explicit trusted helper path.

```sh
cargo build --locked --release --features native-crashes --bin posthog-rune-crash-handler
```

```rust
use posthog_rune::PostHog;

let options = PostHog::new("phc_...")
    .app_version(env!("CARGO_PKG_VERSION"))
    .track_panics(true)
    .capture_stack_traces(true)
    .server_side_symbolication(true)
    .native_crash_reporting(true);
```

Both the Cargo feature and the runtime option are required. The app looks
for `posthog-rune-crash-handler` next to its own executable. Override with
`.native_crash_handler(path)` when packaging it elsewhere. Check
`analytics.native_crash_status()` after installation. A missing helper or a
second registration leaves ordinary analytics available. Use one crash
handler per process and the `Analytics` methods for consent, reset and
shutdown.

| Platform | Capture mechanism | Release symbols |
| --- | --- | --- |
| Linux | Fatal signals including `SIGSEGV` and `SIGABRT`. The app authorizes its helper for ptrace during crash capture. | ELF with GNU build ID |
| macOS | Mach exceptions and `SIGABRT`. Check your signed app's sandbox and entitlements. | Mach-O UUID and dSYM |
| Windows | Best-effort unhandled exceptions and CRT aborts through private pipes to the helper. | Local symbols and available PE/PDB IDs. PostHog's Rust uploader does not accept PDBs. |

An aborting Rust panic can reach the native path when the OS delivers a
supported fault. On Windows, Rust's `std::process::abort()` uses
[fast-fail](https://learn.microsoft.com/en-us/cpp/intrinsics/fastfail),
which bypasses in-process handlers. The Windows fixture exercises
[C runtime abort](https://learn.microsoft.com/en-us/cpp/c-runtime-library/reference/abort)
and its `SIGABRT` handler. Forced termination, power loss, hangs, and every possible
out-of-memory or stack overflow failure cannot be reliably covered.
The [handler](https://docs.rs/crash-handler/) hands the crash to a separate
process. Linux and macOS use [minidumper](https://docs.rs/minidumper/).
Windows uses inherited pipes and the same [dump writer](https://docs.rs/minidump-writer/).
A failed dump or unwind
may yield only a generic `NativeCrash`. The helper uses a temporary file for
process memory and discards it after analysis. It has no PostHog client.
No minidump is uploaded. The OS may independently produce its own crash logs.

**Recovery and privacy.** The helper saves a compact JSON report under
`posthog-rune-crashes` in the SDK data root. `.native_crash_directory(path)`
selects another root. Use private application storage. A memory-only SDK
requires an explicit directory and a stable bootstrap identity across runs.
The report includes the reason, time, event UUID, hashed identity, original
session, last observed screen, window key when available and version.
Stack capture adds up to 64
module names and relative offsets. Server symbolication adds addresses
and image IDs. Use non-sensitive screen names and window keys. The exception sanitizer
runs on recovery, after the local report was written.

The next opted-in launch checks the project, host, instance and identity.
It keeps at most eight reports from the last seven days. Opt-out and reset
discard pending reports. A mismatched identity also discards a report.
Accepted reports go through the normal SDK queue as fatal, unhandled
`$exception` events with `rune_native_crash = true`. They use the original
time and session for replay correlation. `report.native_crash` identifies
them in the sanitizer. Returning `false` discards them. A retry uses the same
event UUID. A local flush is not a server receipt. Events already admitted
to the SDK follow its normal persistence and consent rules.

Run `cargo test --locked --features native-crashes --test native_crashes`
to exercise a deliberate child-process crash and restart against a loopback
endpoint. On Unix, run `ulimit -c 0` in the test shell first to limit core
files. To test the packaged helper and stripped release together, run
`python3 scripts/symbols.py check --native`. The [native example](examples/native_crash_check.rs)
aborts a disposable child and checks the recovered stack's build ID.
Adding `--send` also uploads its symbols and sends one synthetic screen and
one unhandled exception tagged `rune_native_check` to the configured test
project. Use `--both` in place of `--native` to include both examples.
Create a [Mac test bundle](docs/mac-testing.md) with
`python3 scripts/make-mac-bundle.py`.

## Session replay

Replay is experimental and off by default. Enable `features = ["session-replay"]`
on the `posthog-rune` dependency, allow session recording in your PostHog
project and choose a recording mode. The SDK checks local consent, project
settings, session eligibility, throttle and capacity before acquiring frames.
Its default interval is one second. The app must draw a frame for a sample
to be taken. If the user started opted out, call
`analytics.session_replay().start()` after opt-in. Call `.stop()` to stop.

### Whole window

```rust
use posthog_rune::{PostHog, PostHogElExt, Replay};
use rune::text;

let options = PostHog::new("phc_...").session_replay(
    Replay::window()
        .mask_all_text_inputs(true) // includes ordinary text, default true
        .mask_all_images(true)      // default true
        .capture_pointer(true)      // default false
        .capture_keyboard(true)     // default false
);

let heading = text("Settings").replay_unmask();
let balance = text("Account balance").replay_mask();
```

Pass `options` to `.posthog(options)` and use the elements in your view.
Window replay follows the main Rune window at its current device size,
including overlays, scrolling, resizing and zoom. It never captures the
desktop or other windows.

- Use `.replay_mask()` on a private subtree, including custom controls.
  Secure elements, including revealed password fields, and explicit masks
  take precedence over `.replay_unmask()`. A fixed `.mask([x, y, w, h])` uses
  Rune view points from the top left. Invalid masks drop the whole frame.
- Only unmask public content. Rune exposes the element tree and draw
  commands separately. With image masking on, an unmasked image must match
  the bounds of a public element without a conflicting box. Public labels
  and inline images can stay hidden where private text overflows its box.
  When Rune withholds the width of secure text, native replay blacks out
  that entire horizontal band to hide the length of any overflow.
  Both element helpers use Rune's inherited
  `trace_namespace` slot. Apply them after other trace settings on that element.
- Automatic masks cover Rune text, text inputs and raster image draws.
  Audit vector artwork, custom drawing, shadows and other effects extending
  beyond their elements. Use a larger enclosing mask or stop recording for
  sensitive screens. Replay settings leave analytics text, labels and URL
  collection unchanged.

The window hook asks Rune for the next rendered frame via `Tx::capture_frame`.
This includes GPU layers, rotations and blurs. The hook reads geometry from
that same draw, accounts for layer transforms and expands masks through
overlapping blur filters. Opaque caches, shaders and native surfaces can
be covered as a whole when their contents cannot be inspected.

Rune returns unmasked RGBA pixels in app memory. A worker converts them to
BGRA and blacks out private regions before submitting the buffer to the
SDK for JPEG encoding. Only one window readback is outstanding at a time.
Automatic sampling waits at least 100 ms between requests, even if the SDK
throttle is disabled. Resizes during readback, invalid geometry, a changed
recording context or more than 64 MiB of BGRA pixels can drop a frame.
There is no unmasked fallback.

To combine your own `on_frame_drawn` handler with replay, create
`let mut record = replay.frame_hook(analytics.clone(), app.handle());`
once and call `record(runtime)` on **every** drawn frame. For headless
tests without a GPU, `WindowReplay::capture_drawn(&analytics, runtime)`
is a synchronous CPU helper. It skips unsupported paint operations.

### Interaction metadata

The optional window hooks return control to Rune without consuming input.
Mouse movement, button down/up and completed primary clicks use rrweb
incremental records in device pixels. Clicks use Rune's default mouse
movement tolerance. They describe the gesture independently of whether
the app handled it. Keyboard activity uses custom `rune:keyboard` records
with three booleans, `pressed`, `repeat` and `focused`. This hook reads
neither key identities nor characters.

To include committed text, enable `.capture_keyboard(true)` and bind an
unmasked field with a **unique key** in the view. Only do this for values
that are safe to record.

```rust
use posthog_rune::PostHogElExt;
use rune::{TextStyle, text_input};

let search = text_input(&s.query, TextStyle::new(16., 500.))
    .key("search")
    .replay_unmask()
    .on_replay_edit(|s: &mut State| &mut s.query);
```

`on_replay_edit` binds Rune's `on_edit` and `on_input_change`. If your
app owns those hooks, call `s.analytics.replay_input_changed(&s.query, tx)`
from `on_input_change`. A `rune:input` record contains the **entire latest
committed value** of the edited field, including a paste or existing text.
Edits between samples are coalesced. The field must still match the edit,
have focus, fit its visible bounds and be clear of covering elements and
masks. Secure, concealed, substituted, composing and over-1024-byte values
are excluded from these records. The screenshot has its own masking policy.
Custom records do not create a virtual keyboard or a PostHog keypress
count. The visible characters appear in the screenshot itself.

The adapter coalesces consecutive movements and buffers up to 128 recent
records. It omits inputs more than five seconds older than the frame.
It checks pointer positions against explicit and secure masks in the
previous and next sampled frames.
It suppresses key records for focused private elements in those frames.
Screen, identity and consent changes clear pending input. Only records
matching the screenshot's session, identity, dimensions and acquisition
time are appended to `$snapshot_data` before application `before_send`
filters. They share the screenshot's delivery and are independent of
autocapture and heatmaps. Inputs with no subsequent eligible draw may be lost.

### Verify a recording

```sh
cargo run --locked --example replay_check --features session-replay
```

The [synthetic example](examples/replay_check.rs) renders a 640 × 360
trail search into a headless GPU target. It animates a blurred shape, enters
“Redwood”, clicks Search and keeps a private note masked. By default all
24 frames go to a loopback server, even if a token is set. No real desktop
or user input is sampled. A working Rune GPU adapter is required.

To check a **test project** with recording enabled, set
`POSTHOG_PROJECT_TOKEN` in the environment and optionally `POSTHOG_HOST`
(defaults to US Cloud), then append `-- --send` to the command. This writes
one synthetic session of about 24 seconds, including a screen event and snapshots
marked `rune_replay_check`. Look up the printed session ID in PostHog to
confirm delivery. An SDK drain alone cannot confirm hosted playback.

Add `--logs` to the example arguments for two info messages and one warning
in the replay console. Enable the `logs` Cargo feature as well to send the
same three records to [PostHog Logs](docs/logs.md#verify-delivery).

To test error tracking too, run the same example with `-- --errors` locally
or `-- --errors --send` against a test project. The example intentionally
triggers one panic, prints it through Rust's existing hook and recovers.
Look for five `$exception` events marked `rune_exception_check` on the
`Rune exception check` screen. With default grouping rules, two repeated
sync errors form one issue, two different offline errors share a custom
fingerprint, and the panic forms a third issue. Check the redacted cause,
the `refresh_trails` panic site and the matching recording in Error Tracking.

### Isolated public subtree

For a fixed 360 × 126 point summary element, hide its rightmost 112 points.

```rust
use posthog_rune::Replay;

let options = options.session_replay(
    Replay::new("summary", (360, 126)).mask([248, 0, 112, 126])
);
```

Rune renders the keyed subtree in isolation using `Tx::capture_subtree`.
**All descendants can be visible, including content normally hidden by a
covering overlay or ancestor clip.** Only use a dedicated, unique key with
audited public content. Keep sensitive inputs and dynamic private content
outside it. This mode supports only fixed masks. Automatic masks,
element overrides and input metadata apply to window replay. Fixed masks use
`[x, y, width, height]` in points from the subtree's top left. Leave space for
effects such as shadows. Missing targets, size mismatches and invalid masks
drop the frame.

The adapter composites RGBA over black, applies masks and submits BGRA to
the SDK's JPEG encoder. To own scheduling, start the recorder and use
`replay.capture_with_context(&s.analytics, tx)` from a transaction without
installing the automatic hook. The low-level `Replay::capture` takes a raw
SDK client and has no access to Rune navigation state.

## Hook ownership

Rune has one handler per slot. A later registration replaces the earlier
handler. Install the adapter once on the main app. For an existing slot,
disable its automatic option or register your combined handler afterward.

| Option | Rune slots | Behavior |
| --- | --- | --- |
| `reactive_flags(true)` by default | `on_ready` | Subscribe once via `watch_flags` |
| `initial_screen(name)` | `on_ready` unless automatic tracking is enabled | Send the named screen per native creation or supply the primary fallback |
| `track_screens(true)` or a screen resolver | `turn_scope_with_key`, `on_visibility`, `on_close`, `on_quit` | Resolve routes, pause timers and finish remaining visits |
| `SharedWindowSpec::track_screens()` | Shared window's `on_visibility`, `on_close` | Call `screen_visibility_changed(tx.window_key(), visible)` and `screen_window_closed(tx.window_key())` |
| `dead_clicks(true)` | `on_ready` | Connect the timer to the main window via `watch_dead_clicks` |
| `deep_link_attribution(true)` | `on_open_url` | Capture the campaign then call `PostHogState::on_open_url` |
| `capture_push_notification_opened(true)` | Process-wide `rune_notify::on_click`, plus `on_open_url` on Windows | Capture opens and forward the click to `PostHogState::on_notification_click` |
| `watch_push_permission(true)` with subscriptions | `on_focus`, plus process-wide `rune_notify::on_permission_change` on Linux | Check permission at startup and when focused. Shares the lifecycle hook when enabled |
| `apns_subscriptions(bundle_id)` | Permission hooks above and `on_remote_notification_token` | Register iOS device tokens and forward results to `PostHogState::on_remote_notification_token` |
| `track_lifecycle(true)` | `on_ready`, `on_focus`, `on_visibility`, `on_quit` | Install and update at setup, opened, focused or blurred, foregrounded or backgrounded, quit |
| `track_panics(true)` | `on_panic` | Enable Rune recovery and call `report_panic`. With `capture_stack_traces(true)`, also chain the process panic hook |
| `shutdown_timeout(duration)` | `on_quit_cleanup` | Two seconds by default, zero skips registration |
| `session_replay(replay)` | `on_frame_drawn` | Sample the configured window or public subtree |
| `Replay::window()` or subtree `capture_console(true)` | `on_visibility` | Pause window capture and clear pending console messages when hidden. A combined handler can call `visibility_changed` with lifecycle tracking, or `replay_visibility_changed` without it |
| `Replay::window().capture_pointer(true)` | `on_window_event` | Call `analytics.replay_pointer(event, tx)` and let Rune continue routing |
| `Replay::window().capture_keyboard(true)` | `on_window_key` | Forward the metadata with `analytics.replay_key(event)` |
| `on_replay_edit` | Element `on_edit` and `on_input_change` | Bind an opted-in public field or forward committed edits with `analytics.replay_input_changed(field, tx)` |
| `observe_all_presses` or `observe_presses`, and `track_screen` | Element `on_any_press` and `on_mount` | One observer per window and one mount handler per route |

For example, preserve an app's existing quit work by combining it explicitly.

```rust
app.posthog(options.track_lifecycle(true))
    .on_quit(|s, _| {
        s.save_preferences();
        s.analytics.quitting();
    })
    .run();
```

When combining a turn scope, call `Analytics::begin_screen_turn(s, key)`
after swapping in your per-window state. Call
`Analytics::end_screen_turn(s, key)` before swapping it out. With lifecycle
tracking disabled, forward main-window visibility to
`screen_visibility_changed(None, visible)` and quit to `finish_screens()`.
For a custom close hook, call `screen_window_closed(tx.window_key())`.

The lifecycle helpers `ready`, `focus_changed` and `visibility_changed` are
also available for combined hooks. A custom `on_ready` must arrange its own
flag subscription, dead click checks and initial screen if needed.
Visibility drives automatic session backgrounding. Rune may hide the app
during interactive cleanup.
Shutdown runs off the UI thread and can time out. Rune skips its cleanup
barrier at OS session end, so last-event delivery is best effort.

## Verify

The integration tests drive Rune runtimes, bind ephemeral loopback ports and
inspect the SDK's actual requests. Linux push tests use `dbus-run-session` to
isolate notifications. Replay tests decode the delivered JPEG.
The native readback tests need a Rune GPU adapter. A software adapter such as
Mesa llvmpipe works. On machines with no adapter, `RUNE_ALLOW_NO_GPU=1`
allows Rune to skip those tests.

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked
ulimit -c 0
cargo test --locked --workspace --all-features
node --test tools/heatmap/model.test.cjs
```
