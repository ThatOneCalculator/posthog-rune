# PostHog for Rune, JavaScript and iOS

Rune covers custom events, identity, sessions, consent and feature flags. The
largest differences are in automatic interaction tracking, replay, crash
reporting and in-app UI.

This compares [posthog-rune 0.1.0](../Cargo.toml) with the documented
[JavaScript web SDK](https://posthog.com/docs/libraries/js) and
[iOS SDK](https://posthog.com/docs/libraries/ios) as of December 16, 2026.
It describes available features. Some require enabling a project setting,
SDK option or extension. **—** means no built-in equivalent was found in
this crate or the linked SDK documentation.

In the Rune column, **SDK** means the [stateful Rust client](https://github.com/PostHog/posthog-rs)
resolved to version 1.21.1 in [Cargo.lock](../Cargo.lock). The
[`Analytics` handle](../src/lib.rs) exposes that client directly.
**Rune** marks behavior added by the adapter.

Installing `.posthog(...)` enables reactive flag updates and bounded quit
cleanup by default. Lifecycle events, screen names, interaction tracking,
link attribution, panic reports, native crashes, replay, logs, surveys and Early
Access Features each require explicit setup in the app.

## Events, identity and delivery

| Feature | posthog-rune | [JavaScript web](https://posthog.com/docs/libraries/js/usage) | [iOS](https://posthog.com/docs/libraries/ios) |
| --- | --- | --- | --- |
| Custom events with properties | SDK · `capture` | `capture` | `capture` |
| Anonymous identity, identify, alias and reset | SDK · Yes | Yes | Yes |
| Person properties and profile controls | SDK · Yes | Yes | Yes |
| Group analytics | SDK · `group`, `group_identify` | `group` | `group` |
| Properties shared across events | SDK · `register`, `unregister` | Also supports session-only properties | `register`, `unregister` |
| Session management | SDK · Automatic or manual, optional continuity after restart | Automatic, shared across subdomains with default storage | Automatic, also explicit start and end |
| Consent | SDK · Saved opt-in or opt-out, configurable default | Opt-in, opt-out and [cookieless mode](https://posthog.com/docs/libraries/js/1.x.x) | Saved opt-in or opt-out, configurable default |
| Edit or drop events before sending | SDK · `before_send` | `before_send` | `setBeforeSend` |
| Analytics state | SDK · App data directory, custom directory or memory | [Browser storage](https://posthog.com/docs/libraries/js/persistence) or memory | Device storage, optional shared app group |
| Batching and offline events | SDK · Disk queue survives restarts by default | In-memory [batches](https://github.com/PostHog/posthog-js/blob/main/packages/browser/src/request-queue.ts) and [retries](https://github.com/PostHog/posthog-js/blob/main/packages/browser/src/retry-queue.ts) | Disk queue survives restarts |
| Delivery on exit | Rune · Interactive quit waits up to 2 seconds by default | Beacon transport for page unload | `close()` initiates delivery and returns immediately |
| Custom ingestion host | SDK · `host` | `api_host` | `host` |

**Consent in Rune.** Opting out stops new events. Previously queued events
can still be sent, and the SDK can still request flags and project settings.
Defer initialization if the app must stay offline until consent. `reset()`
clears the saved choice and restores the configured default.
[See the setup guide](../README.md#events-identity-and-consent).

## Screens and interactions

| Feature | posthog-rune | [JavaScript web](https://posthog.com/docs/libraries/js/1.x.x) | [iOS](https://posthog.com/docs/libraries/ios) |
| --- | --- | --- | --- |
| Lifecycle | Rune · Opt-in open, focus, blur, foreground, background and quit | Page views and page leaves | Install, update, open and foreground/background by default |
| Screen or page navigation | Rune · [Automatic per-window routes](../README.md#automatic-screen-tracking), previous screen and visible duration, keyed mounts or manual `screen` | Automatic page views, optional history changes, manual events | Automatic UIKit screens, SwiftUI view modifier or manual `screen` |
| Named action events | Rune · `.track(...).on_press(...)` after a handler returns | Call `capture` in a handler | Call `capture` in a handler |
| Interaction autocapture | Rune · Opt-in primary pointer downs, optional key filter | DOM clicks and form interactions | Opt-in UIKit controls and SwiftUI taps |
| Control text | Rune · [On by default for enabled collectors](../README.md#control-text-and-labels), disable with `capture_autocapture_element_text(false)` | [`mask_all_text`](https://posthog.com/docs/libraries/js/1.x.x) defaults to false | [`captureAutocaptureElementText`](https://posthog.com/docs/libraries/ios#posthogconfigcaptureautocaptureelementtext) defaults to true |
| Developer labels | Rune · `posthog_label`, test ID or key | DOM attributes including `aria-label` unless masked or excluded | `postHogLabel` and SwiftUI accessibility identifiers |
| Rage clicks or repeated taps | Rune · Three nearby presses on the same target | Yes | Yes |
| Dead clicks | Rune · [Delayed UI response check](../README.md#dead-click-detection) on the main window | [Page response detection](https://posthog.com/docs/product-analytics/autocapture) | — |
| Heatmaps | Rune · [Local viewer](../README.md#heatmap-viewer) for live demo presses and exported events, with window and control overlays | [Collection and web visualization](https://posthog.com/docs/toolbar/heatmaps) | — |
| Entry attribution | Rune · [Full link URL, optional referrer and first and latest UTM campaigns](../README.md#deep-link-attribution) | Page URL, referrer and campaign parameters | [Full link URL and optional referrer](https://github.com/PostHog/posthog-ios/blob/42bb10d1e53548c399c23a610b7b867247bef33e/PostHog/AppLifeCycle/PostHogDeepLinkHelper.swift#L16-L28) |
| Push subscriptions and opens | — | — | [APNs token registration and notification opens](https://posthog.com/docs/workflows/push) |

**Choosing a Rune event.** Use [`observe_all_presses`](../src/element.rs)
for pointer activity or `observe_presses` to specify keys.
Only the optional heatmap collector includes coordinates.
A user can still cancel the click. Use `.track(...)` for activations, including
keyboard input. If saving a file is asynchronous, capture the success event
when the save finishes.

## Flags and experiments

| Feature | posthog-rune | [JavaScript web](https://posthog.com/docs/libraries/js/usage) | [iOS](https://posthog.com/docs/feature-flags/installation/ios) |
| --- | --- | --- | --- |
| Boolean flags, variants and JSON payloads | SDK · Yes | Yes | Yes |
| Bootstrap values and refresh | SDK · Bootstrap, persisted cache and reload | Bootstrap and reload | Bootstrap and reload |
| Update UI when flags load | Rune · `AppHandle::update` and optional `on_flags_changed` | `onFeatureFlags` callback | [Main-thread callback](https://posthog.com/docs/libraries/ios) |
| Person and group targeting properties | SDK · Yes | Yes | Yes |
| Read without recording exposure | Rune · `analytics.flag(key)` | `send_event: false` | `sendFeatureFlagEvent: false` |
| [A/B experiments](https://posthog.com/docs/experiments/installation) | SDK · Flag variants, exposure events and custom goals | Flag variants and web experiments | Flag variants and events |
| [Early Access Features](https://posthog.com/docs/feature-flags/early-access-feature-management) · catalog and enrollment | Rune · [Cached catalog by stage, opt-in, opt-out and waitlists](early-access.md#custom-ui) | [`getEarlyAccessFeatures` and `updateEarlyAccessFeatureEnrollment`](https://posthog.com/docs/libraries/js/1.x.x) | — |
| Early Access Features · preview panel | Rune · [Native Previews and Coming soon tabs](early-access.md) with images and documentation links | [Previews and Coming soon](https://posthog.com/docs/feature-flags/early-access-feature-management) | — |
| Early Access Features · check access after enrollment | Rune · Requests a flag refresh and reads the linked flag with `flag` | `isFeatureEnabled` | [`isFeatureEnabled`](https://posthog.com/docs/feature-flags/installation/ios) |

**Counting exposures in Rune.** Read `flag(key)` while rendering. When a
user actually encounters a feature, use `feature_flag(key).get()` to apply
the SDK's exposure policy. Rebuilding a view with the silent helper alone
will never record an experiment exposure. [See reactive flags](../README.md#reactive-flags).

## Replay, diagnostics and in-app UI

| Feature | posthog-rune | [JavaScript web](https://posthog.com/docs/libraries/js) | [iOS](https://posthog.com/docs/libraries/ios) |
| --- | --- | --- | --- |
| Session replay | Rune · Experimental [whole-window replay](../README.md#session-replay) or isolated public subtree | [DOM recording](https://posthog.com/docs/session-replay/installation/web) | [Native screenshots](https://posthog.com/docs/session-replay/installation/ios) |
| Replay privacy | Rune · Window masks text, inputs and raster images by default, with element overrides. Both modes support fixed masks | [Input masking and selector-based controls](https://posthog.com/docs/session-replay/privacy) | Masks text, inputs and images by default |
| Replay interactions | Rune · Optional movement, button transitions, clicks, keyboard metadata and [opt-in committed values for public fields](../README.md#interaction-metadata) | Pointer and keyboard activity | Touches |
| Replay console logs | Rune · [Opt-in Rune messages](logs.md#replay-console) on window or subtree recordings | Optional console messages | Optional console messages |
| Replay network recording | — | Optional network data | Optional network telemetry |
| Recording controls | SDK · Start, stop and active state | Start and stop | Start and stop |
| Error tracking | Rune · [Manual Rust source chains and recovered Rune panics](../README.md#error-tracking), optional messages and symbolicated stacks, sanitization, custom fingerprints, screen and replay context | [Manual exceptions and automatic browser errors](https://posthog.com/docs/libraries/js/usage) | Manual exceptions and crash autocapture |
| Native crashes | Rune · [Opt-in helper and next-launch recovery](../README.md#native-crash-reporting) for Linux and macOS, best-effort Windows | — | Native crash autocapture |
| Release symbols | Rune · [ELF and Mach-O/dSYM checks and upload](../README.md#release-symbols) | JavaScript source maps | dSYM upload |
| Structured log ingestion | Rune · [`rune-log` and typed `capture_log` records](logs.md#structured-logs) with session, person and screen context | Logger and `captureLog` | Logger and `captureLog` |
| Automatic tracing headers | — | [Configured request hosts](https://posthog.com/docs/libraries/js/config) | Configured `URLSession` hosts |
| Web Vitals | — | Yes | — |
| Surveys | Rune · [App-triggered native API surveys](surveys.md) with [rich descriptions and images](surveys.md#rich-descriptions-and-images), shuffling and linked flags | Popovers and custom UI | Standard mobile UI or custom delegate |
| Product tours | — | [Web tours](https://posthog.com/docs/libraries/js/1.x.x) | — |
| [Support](https://posthog.com/docs/support) · conversations and tickets | —<br>**Proposed** · Authenticate each user, send and receive messages, and reopen their threads | [`posthog.conversations`](https://posthog.com/docs/support/javascript-api) sends messages, reads threads and lists tickets | — |
| Support · chat widget | —<br>**Proposed** · Add a native launcher, ticket history and unread indicators | [Launcher, chat panel and theming](https://posthog.com/docs/support/widget) | — |
| Toolbar | — | [Web toolbar](https://posthog.com/docs/toolbar) | — |
| Dedicated AI event queue | — | — | `captureAi` |

**Replay in Rune.** The [recorder](../src/replay.rs) requires the
`session-replay` Cargo feature, an explicit target, consent and project
permission. It reads the drawn Rune window, including GPU layers, and
applies masks before JPEG encoding. The [synthetic example](../examples/replay_check.rs)
exercises the window recorder without capturing a real desktop. Isolated
subtree mode uses manual masks only and can reveal descendants usually
covered by an overlay.
The [Rust recorder](https://github.com/PostHog/posthog-rs#screenshot-replay)
keeps frames in memory, separate from the durable analytics event queue.
