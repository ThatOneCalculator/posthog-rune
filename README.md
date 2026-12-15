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

To try the click collectors, press **Reset** three times quickly while the
count is zero, then wait three seconds. The server should receive one
`$rageclick`, a `$dead_click` and three `rune_heatmap` points. Open the
**Live heatmap** URL printed in the terminal to [see the presses](#heatmap-viewer).
On Linux and Windows, pass a sample launch link to exercise attribution as well.

```sh
cargo run --locked --example desktop -- 'notes://draft?utm_source=demo&utm_campaign=launch'
```

To try masked replay on the demo's synthetic counter, run
`cargo run --locked --example desktop --features session-replay`. Only event
names are printed. No screenshots are written to disk by the demo.

## Add to an existing app

For a sibling checkout, add these dependencies to the app's manifest.

```toml
[dependencies]
posthog-rune = { path = "../posthog-rune" }
rune = { git = "https://github.com/anomalyco/rune", rev = "bcb26bc50e446a44666663c313ee8c097cc52dca" }
```

**Copy the entire `[patch.crates-io]` table from [Cargo.toml](Cargo.toml) into
the consuming workspace root.** Cargo ignores patches in dependencies. Use
the same URL and revision for every Rune crate and patch. This checkout pins
one [Rune revision](https://github.com/anomalyco/rune/tree/bcb26bc50e446a44666663c313ee8c097cc52dca)
with nine patches. Recheck that revision's manifest when updating. The
adapter leaves Rune's optional features to the app.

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

- Choose a screen, logical window size and scroll offset. The viewer starts
  with the busiest group and keeps different layouts separate. A 2× display
  uses the same normalized coordinates as a 1× display.
- **Add screenshot** accepts a local PNG, JPEG or WebP of the selected
  view. Match its aspect ratio and exclude OS window decorations. The demo
  reference is static and only applies at 440 × 420. Imported data starts
  on a grid. No screenshots are taken automatically.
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

## Optional instrumentation

**Panic reporting** requires `.track_panics(true)`. It enables Rune's recovery
UI and sends a handled `$exception` with phase, occurrence count and repeat
status. It omits the panic payload and stack. It covers panics caught by Rune.

**Experimental replay** requires the `session-replay` Cargo feature, an explicit
public subtree, SDK consent and project permission. For example, given a
fixed-size 360 × 126 point summary element, hide its rightmost 112 points.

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
outside it. There is no automatic detection of secrets. Fixed masks use
`[x, y, width, height]` in points from the subtree's top left. Leave space for
effects such as shadows. Missing targets, size mismatches and invalid masks
drop the frame.

The adapter reserves capacity before readback, composites RGBA over black,
applies masks and submits BGRA to the SDK's JPEG encoder. Sampling follows
redraws and SDK throttling. If the user was initially opted out, call
`analytics.session_replay().start()` after opt-in. Call `.stop()` on that
recorder to stop. To own scheduling, start the recorder yourself and use
`Replay::capture` from a transaction without installing the automatic hook.

## Hook ownership

Rune has one handler per slot. A later registration replaces the earlier
handler. Install the adapter once on the main app. For an existing slot,
disable its automatic option or register your combined handler afterward.

| Option | Rune slots | Behavior |
| --- | --- | --- |
| `reactive_flags(true)` by default | `on_ready` | Subscribe once via `watch_flags` |
| `initial_screen(name)` | `on_ready` | Send the named screen per native creation |
| `dead_clicks(true)` | `on_ready` | Connect the timer to the main window via `watch_dead_clicks` |
| `deep_link_attribution(true)` | `on_open_url` | Capture the campaign then call `PostHogState::on_open_url` |
| `track_lifecycle(true)` | `on_ready`, `on_focus`, `on_visibility`, `on_quit` | Opened, focused or blurred, foregrounded or backgrounded, quit |
| `track_panics(true)` | `on_panic` | Enable Rune recovery and call `report_panic` |
| `shutdown_timeout(duration)` | `on_quit_cleanup` | Two seconds by default, zero skips registration |
| `session_replay(replay)` | `on_frame_drawn` | Sample the configured public subtree |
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

The lifecycle helpers `ready`, `focus_changed` and `visibility_changed` are
also available for combined hooks. A custom `on_ready` must arrange its own
flag subscription, dead click checks and initial screen if needed.
Visibility drives automatic session backgrounding. Rune may hide the app
during interactive cleanup.
Shutdown runs off the UI thread and can time out. Rune skips its cleanup
barrier at OS session end, so last-event delivery is best effort.

## Verify

The integration tests drive Rune runtimes, bind ephemeral loopback ports and
inspect the SDK's actual requests. Replay tests decode the delivered JPEG.

```sh
cargo fmt --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked
cargo test --locked --all-features
node --test tools/heatmap/model.test.cjs
```
