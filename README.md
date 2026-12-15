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

## Optional instrumentation

**Autocapture** requires both `.autocapture(true)` and one observer on the
window's root element, for example `root.observe_presses(&s.analytics, &["save",
"reset"])`. It records primary pointer downs on interactive hits whose key
matches the list and whose role is button, checkbox, link, menuitem, radio,
switch or tab. Use only public, stable keys. The `$autocapture` event contains
the event type, key and role alongside SDK context. Labels, text, paths and
coordinates are omitted. A pointer down can precede a cancelled click. Use
explicit tracking for completed activations, including keyboard activation.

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
| `track_lifecycle(true)` | `on_ready`, `on_focus`, `on_visibility`, `on_quit` | Opened, focused or blurred, foregrounded or backgrounded, quit |
| `track_panics(true)` | `on_panic` | Enable Rune recovery and call `report_panic` |
| `shutdown_timeout(duration)` | `on_quit_cleanup` | Two seconds by default, zero skips registration |
| `session_replay(replay)` | `on_frame_drawn` | Sample the configured public subtree |
| `observe_presses` and `track_screen` | Element `on_any_press` and `on_mount` | One observer per window and one mount handler per route |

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
flag subscription and initial screen if needed. Visibility drives automatic
session backgrounding. Rune may hide the app during interactive cleanup.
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
```
