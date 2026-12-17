# PostHog for Rune, JavaScript and iOS

[posthog-rune 0.1.0](../Cargo.toml) compared with the [JavaScript web SDK 1.x][js]
and [iOS SDK 4.x][ios]. Reviewed December 17, 2026 (UTC).

**✅ Supported** · **🟡 Partial or experimental** · **❌ Missing** · **📱 Platform-specific**

A check means the SDK offers the feature, even if it requires an opt-in,
an extension or a project setting. A cross means there is no built-in
implementation in the compared version. In the Rune column, **SDK** means
the [stateful Rust client][rust] pinned to 1.21.3 in [Cargo.lock](../Cargo.lock)
and exposed through [`Analytics`](../src/lib.rs). **Rune** marks behavior
added by this adapter.

`.posthog(...)` enables reactive flag updates and bounded quit cleanup by
default. Lifecycle events, screen tracking, interaction collectors, deep links,
push notifications, panic reports, native crashes, replay, logs, surveys and
Early Access each require explicit setup.
[See the setup guide](../README.md#add-to-an-existing-app).

## Events, identity and delivery

| Feature | posthog-rune | [JavaScript web][js] | [iOS][ios] |
| --- | --- | --- | --- |
| Custom events with properties | ✅ SDK · `capture` with an event name or `Capture` | ✅ `capture` with properties | ✅ `capture` with properties |
| Anonymous identity, identify, alias and reset | ✅ SDK · Persistent anonymous ID, `identify`, `alias` and `reset` | ✅ Anonymous ID, `identify`, `alias` and `reset` | ✅ Anonymous ID, `identify`, `alias` and `reset` |
| Person properties and profile controls | ✅ SDK · `set_person_properties` and `PersonProfiles` | ✅ `setPersonProperties` and `person_profiles` | ✅ `setPersonProperties` and `personProfiles` |
| Group analytics | ✅ SDK · `group` and `group_identify` | ✅ `group` | ✅ `group` |
| Properties shared across events | ✅ SDK · `register` and `unregister` | ✅ `register`, `register_once` and `unregister` | ✅ `register` and `unregister` |
| Session-only properties | ✅ Rune · [`register_for_session` and `unregister_for_session`](../README.md#session-only-properties) on installed handles | ✅ [`register_for_session`][js-session] and `unregister_for_session` | ❌ No session-scoped registration API |
| Session management | ✅ SDK · Automatic or manual, optional continuity after restart | ✅ Automatic, shared across subdomains with default storage | ✅ Automatic, also explicit start and end |
| Consent | ✅ SDK · Saved opt-in or opt-out, configurable default | ✅ Opt-in, opt-out and [cookieless mode][js-config] | ✅ Saved opt-in or opt-out, configurable default |
| Edit or drop analytics events | ✅ SDK · `before_send` | ✅ `before_send` | ✅ `setBeforeSend` |
| Analytics state | ✅ SDK · App data directory, custom directory or memory | ✅ [Browser storage](https://posthog.com/docs/libraries/js/persistence) or memory | ✅ Device storage, optional shared App Group |
| Batching and offline events | ✅ SDK · Disk queue survives restarts by default | 🟡 In-memory [batches][js-batches] and [retries][js-retries] | ✅ Disk queue survives restarts |
| Delivery on exit | ✅ Rune · Interactive quit waits up to 2 seconds by default | ✅ Beacon transport on page unload | ✅ `close()` starts delivery and returns immediately |
| Custom ingestion host | ✅ SDK · `host` | ✅ `api_host` | ✅ `host` |

**Consent in Rune.** Opting out blocks new events. The SDK can still send
previously queued events and request flags and project settings. Defer
initialization if the app must stay offline until consent. `reset()` clears
the saved choice and restores the configured default.
[See identity and consent](../README.md#events-identity-and-consent).

## Screens and interactions

| Feature | posthog-rune | [JavaScript web][js] | [iOS][ios] |
| --- | --- | --- | --- |
| Lifecycle | ✅ Rune · Opt-in open, focus, blur, foreground, background and quit | ✅ Page views and page leaves | ✅ Open and foreground/background transitions by default |
| Automatic install and update events | ✅ Rune · [Lifecycle tracking with disk storage](../README.md#install-and-update-events), version and optional build number | 📱 Browser pages have no app install lifecycle | ✅ [Install and update events][ios-lifecycle] by default |
| Screen or page navigation | ✅ Rune · [Automatic per-window routes](../README.md#automatic-screen-tracking), previous screen, visible duration, keyed mounts or manual `screen` | ✅ Automatic page views, optional history changes and manual events | ✅ Automatic UIKit screens, SwiftUI view modifier or manual `screen` |
| Named action events | ✅ Rune · `.track(...).on_press(...)` after a handler returns | ✅ Call `capture` in a handler | ✅ Call `capture` in a handler |
| Interaction autocapture | 🟡 Rune · Opt-in primary pointer downs with an optional key filter. Keyboard activation needs explicit tracking | ✅ DOM clicks and form interactions | ✅ Opt-in UIKit controls and SwiftUI taps |
| Control text | ✅ Rune · [On by default for enabled collectors](../README.md#control-text-and-labels). Disable with `capture_autocapture_element_text(false)` | ✅ [`mask_all_text`][js-config] defaults to false | ✅ [`captureAutocaptureElementText`][ios-text] defaults to true |
| Developer labels | ✅ Rune · `posthog_label`, test ID or key | ✅ DOM attributes including `aria-label` unless masked or excluded | ✅ `postHogLabel` and SwiftUI accessibility identifiers |
| Rage clicks or repeated taps | ✅ Rune · Three [rapid, nearby presses](../README.md#click-collection) on the same target | ✅ Repeated nearby clicks | ✅ Configurable tap count, distance and time |
| Dead clicks | 🟡 Rune · [Delayed UI response check](../README.md#dead-click-detection) on the main window only | ✅ [Page response detection](https://posthog.com/docs/product-analytics/autocapture) | ❌ No built-in dead-tap detector |
| Heatmaps | 🟡 Rune · `rune_heatmap` points and a [local viewer](../README.md#heatmap-viewer) for live demo presses or imports, with window and control overlays | ✅ [Collection and web visualization](https://posthog.com/docs/toolbar/heatmaps) | ❌ No built-in heatmap collector |
| Entry attribution | ✅ Rune · [Full link URL, optional referrer and first and latest UTM campaigns](../README.md#deep-link-attribution) | ✅ Page URL, referrer and campaign parameters | ✅ [Full link URL and optional referrer][ios-link] |
| Push subscriptions | 🟡 Rune · [Automatic iOS APNs or app-supplied APNs and FCM tokens](push.md#register-a-device). Desktop notification permission alone provides no token | ❌ No built-in web push registration | ✅ [Automatic APNs or manual FCM registration](https://posthog.com/docs/workflows/push/ios) |
| Notification opens | ✅ Rune · [`rune-notify` clicks](push.md#track-opens), action buttons, workflow attribution and duplicate detection | ❌ No built-in push open tracking | ✅ [Automatic remote taps and manual opens](https://posthog.com/docs/workflows/push/ios) |

**Choosing a Rune event.** Use [`observe_all_presses`](../src/element.rs)
for pointer activity or `observe_presses` to specify keys. Only the heatmap
collector includes coordinates. The [Rune viewer](../README.md#heatmap-viewer)
reads these events locally. PostHog’s web viewer expects a web page.
A press can be cancelled. Use `.track(...)` for completed activations,
including keyboard input. For asynchronous work, capture success when the
operation finishes.

## Flags and experiments

| Feature | posthog-rune | [JavaScript web][js] | [iOS][ios-flags] |
| --- | --- | --- | --- |
| Boolean flags, variants and JSON payloads | ✅ SDK · `FeatureFlagResult` includes the enabled state, variant and payload | ✅ `getFeatureFlagResult` | ✅ `getFeatureFlagResult` |
| Bootstrap values and refresh | ✅ SDK · Bootstrap, persisted cache and `reload_feature_flags` | ✅ Bootstrap and `reloadFeatureFlags` | ✅ Bootstrap and `reloadFeatureFlags` |
| Update UI when flags load | ✅ Rune · `AppHandle::update` and optional `on_flags_changed` | ✅ `onFeatureFlags` callback | ✅ [`onFeatureFlags`][ios] on the main thread |
| Person and group targeting | ✅ SDK · Set or reset properties used for flag evaluation | ✅ Person and group property overrides | ✅ Person and group property overrides |
| Read without recording exposure | ✅ Rune · `analytics.flag(key)` | ✅ `send_event: false` | ✅ `sendFeatureFlagEvent: false` |
| [A/B experiments](https://posthog.com/docs/experiments/installation) | ✅ SDK · Flag variants, exposure events and custom goals | ✅ Flag variants and web experiments | ✅ Flag variants and events |
| [Early Access][early] catalog and enrollment | ✅ Rune · [Cached catalog by stage, opt-in, opt-out and waitlists](early-access.md#custom-ui) | ✅ `getEarlyAccessFeatures` and `updateEarlyAccessFeatureEnrollment` | ❌ No catalog or enrollment API |
| Early Access preview panel | ✅ Rune · [Native Previews and Coming soon tabs](early-access.md#native-panel) with images and documentation links | ✅ [Prebuilt widget with both tabs][early] | ❌ No built-in panel |
| Access after enrollment | ✅ Rune · Requests a flag refresh. Read the linked flag with `analytics.flag(key)` | ✅ Read the linked flag with `isFeatureEnabled` | 🟡 Can [read a linked flag][ios-flags] after enrollment elsewhere |

**Counting exposures in Rune.** An enrollment request can be accepted before
the flag changes. Read `analytics.flag(key)` while rendering. When someone
actually uses the feature, call `analytics.feature_flag(key).get()` to apply
the SDK’s exposure policy. [See reactive flags](../README.md#reactive-flags).

## Replay, diagnostics and in-app UI

### Session replay

| Feature | posthog-rune | [JavaScript web][js] | [iOS][ios] |
| --- | --- | --- | --- |
| Session replay | 🟡 Rune · Experimental [main-window screenshots](../README.md#session-replay) or an [isolated public subtree](../README.md#isolated-public-subtree) | ✅ [DOM recording](https://posthog.com/docs/session-replay/installation/web) | ✅ [Native screenshots](https://posthog.com/docs/session-replay/installation/ios) |
| Replay privacy | ✅ Rune · Window mode masks text, inputs and raster images by default, with element overrides. Both modes support fixed masks | ✅ [Input masking and selector rules](https://posthog.com/docs/session-replay/privacy) | ✅ Masks text, inputs and images by default |
| Replay interactions | ✅ Rune · Optional window pointer movement, button transitions, clicks, keyboard metadata and [opt-in committed text](../README.md#interaction-metadata) | ✅ Pointer and keyboard activity | ✅ Touch coordinates |
| Replay console logs | ✅ Rune · [Opt-in messages](logs.md#replay-console) on the next eligible window or subtree frame | ✅ Optional console messages | ✅ Optional console messages |
| [Replay network recording](https://posthog.com/docs/session-replay) | ❌ No request timeline | ✅ Request URLs and timings, optional headers and bodies | ✅ [Network telemetry][ios-network] |
| Manual recording controls | ✅ SDK · `start`, `stop` and `is_active` | ✅ Start and stop | ✅ Start and stop |
| [Sampling][recording-rules] | ❌ SDK · An unrestricted rate of 100% is required | ✅ Sample by session | ✅ Project and local sample rates |
| [Event and feature flag triggers][recording-rules] | ❌ SDK · Configuring either prevents recording | ✅ Events and linked flags | ✅ Events and linked flags |
| [URL or screen triggers][recording-rules] | ❌ SDK · Ignores browser URL rules. Screen changes do not trigger recording | ✅ Match page URLs | ✅ Match screen names |
| [Minimum duration][recording-rules] | ❌ SDK · A positive minimum prevents recording | ✅ Filter short sessions | ✅ Filter short sessions |
| [Trigger groups][recording-rules] | ❌ SDK · Nonempty groups prevent recording | ✅ Since 1.369.0 | ✅ Since 4.1.0 |
| Replay delivery after restart | ❌ SDK · Frames stay in memory | ❌ In-memory recording buffer | ✅ [Unsent snapshots persist on disk][ios-close] |

**Check the project’s recording rules before enabling Rune replay.** The
[pinned Rust SDK][rust-replay] requires consent, a valid session, a recording
request and an unrestricted project configuration. For example, a 10% sample
rate produces **no Rune recordings**. Even a 100% trigger group prevents
recording. [Trigger groups apply across platforms][recording-rules].

The [Rune recorder](../src/replay.rs) masks the drawn window, including GPU
layers, before JPEG encoding. Isolated subtree mode relies on manual masks
and can reveal content usually covered by an overlay.
[Verify a synthetic recording](../README.md#verify-a-recording) without
capturing a real desktop.

### Errors, logs and tracing

| Feature | posthog-rune | [JavaScript web][js] | [iOS][ios] |
| --- | --- | --- | --- |
| Error tracking | ✅ Rune · [Rust error chains and recovered Rune panics](../README.md#error-tracking), optional messages and symbolicated stacks, sanitization, custom fingerprints, screen and replay context | ✅ [Manual exceptions and automatic browser errors](https://posthog.com/docs/libraries/js/usage) | ✅ Manual exceptions and crash autocapture |
| Native crashes | 🟡 Rune · [Opt-in helper and next-launch recovery](../README.md#native-crash-reporting) on Linux and macOS. Windows is best effort | 📱 Browser runtime | ✅ Native crash autocapture |
| Release symbols | 🟡 Rune · [ELF and Mach-O/dSYM checks and upload](../README.md#release-symbols). No PDB upload | ✅ JavaScript source maps | ✅ dSYM upload |
| Structured log ingestion | ✅ Rune · [`rune-log` and typed `capture_log` records](logs.md#structured-logs) with person, session and screen context | ✅ Logger and `captureLog` | ✅ Logger and `captureLog` |
| Log filtering | ✅ Rune · [`before_log`](logs.md#privacy-and-delivery) edits or drops records for both log destinations | ✅ `logs.beforeSend` | ✅ `logs.setBeforeSend` |
| Log rate limits | ✅ Rune · [`log_rate_limit`](logs.md#log-rate-limits) defaults to 500 structured logs per 10 seconds per client | ✅ `maxLogsPerInterval` | ✅ `rateCapMaxLogs` and `rateCapWindowSeconds` |
| Log delivery after restart | ❌ Rune · [Bounded in-memory queue and retries](logs.md#privacy-and-delivery) | ❌ [In-memory buffer][js-log-config] | ✅ [Disk queue][ios-log-queue] |
| Trace and span IDs on logs | ✅ Rune · [OTLP trace ID, span ID and flags](logs.md#trace-context) on `LogRecord` | ✅ [`trace_id`, `span_id` and `trace_flags`][js-log-fields] | ✅ [`traceId`, `spanId` and `traceFlags`][ios] |
| Automatic tracing headers | ❌ No outgoing HTTP header injection | ✅ [Configured hosts](https://posthog.com/docs/libraries/js/config) receive person, session and window IDs | ✅ [Matching `URLSession` hosts][ios-headers] receive person and session IDs |
| Dedicated AI event queue | ❌ No separate queue for AI events | ❌ No dedicated AI queue | ✅ [`captureAi`][ios] uses a separate disk queue |
| LLM trace feedback and metrics | ✅ Rune · [`capture_trace_feedback` and `capture_trace_metric`](../README.md#ai-trace-feedback-and-metrics) | ✅ [`captureTraceFeedback` and `captureTraceMetric`][js-trace] | ❌ No dedicated helper methods |

**Logs in Rune.** The `logs` and `session-replay` features are independent.
`.logs(true)` sends structured records to PostHog Logs. `.capture_console(true)`
adds severity and message text to replay. Screen masks do not redact logs.
[See configuration and filtering](logs.md).

### Surveys, Support and browser tools

| Feature | posthog-rune | [JavaScript web][js] | [iOS][ios] |
| --- | --- | --- | --- |
| Surveys | ✅ Rune · [Native API surveys](surveys.md) with [rich descriptions and images](surveys.md#rich-descriptions-and-images), branching and partial responses | ✅ Popovers and custom UI | ✅ Native UI or custom delegate |
| [Survey targeting and triggers][survey-features] | 🟡 Rune · Call `show_survey` explicitly. [Flags, variants, wait periods and OS targeting via `desktop_os`](surveys.md#questions-and-targeting) | ✅ Flags, events, property filters, actions, URLs and device types | ✅ Flags, events, property filters and device types |
| [Shuffle survey questions and choices][survey-features] | ✅ Rune · Both. Branching or partial responses preserve question order | ✅ Questions and choices | 🟡 Choices only |
| [Feedback button surveys][survey-features] | ❌ No built-in feedback tab | ✅ Persistent feedback tab | ❌ No built-in feedback tab |
| [Survey font selection][survey-features] | ✅ Rune · [Dashboard font or CSS family list](surveys.md#survey-fonts) with app fallback | ✅ Configurable font | ✅ Configurable since 4.0.6 |
| [Support](https://posthog.com/docs/support) conversations and tickets | ❌ No built-in messaging or ticket history | ✅ [`posthog.conversations`](https://posthog.com/docs/support/javascript-api) sends messages, reads threads and lists tickets | ❌ No native conversations API |
| Support chat widget | ❌ No native chat panel or unread indicator | ✅ [Launcher, chat panel and theming](https://posthog.com/docs/support/widget) | ❌ No native widget |
| Web Vitals | 📱 Browser metrics | ✅ [`capture_performance.web_vitals`][js-config] | 📱 Browser metrics |
| Toolbar | 📱 Browser tool | ✅ [Web toolbar](https://posthog.com/docs/toolbar) | 📱 Browser tool |

[js]: https://posthog.com/docs/libraries/js/1.x.x
[js-config]: https://posthog.com/docs/libraries/js/1.x.x#posthogconfig
[js-session]: https://posthog.com/docs/libraries/js/1.x.x#posthogregister_for_session
[js-batches]: https://github.com/PostHog/posthog-js/blob/main/packages/browser/src/request-queue.ts
[js-retries]: https://github.com/PostHog/posthog-js/blob/main/packages/browser/src/retry-queue.ts
[js-log-config]: https://posthog.com/docs/libraries/js/1.x.x#logcaptureoptions
[js-log-fields]: https://posthog.com/docs/libraries/js/1.x.x#capturelogoptions
[js-trace]: https://posthog.com/docs/libraries/js/1.x.x#posthogcapturetracefeedback
[ios]: https://posthog.com/docs/libraries/ios
[ios-lifecycle]: https://posthog.com/docs/libraries/ios#posthogconfigcaptureapplicationlifecycleevents
[ios-text]: https://posthog.com/docs/libraries/ios#posthogconfigcaptureautocaptureelementtext
[ios-link]: https://github.com/PostHog/posthog-ios/blob/42bb10d1e53548c399c23a610b7b867247bef33e/PostHog/AppLifeCycle/PostHogDeepLinkHelper.swift#L16-L28
[ios-flags]: https://posthog.com/docs/feature-flags/installation/ios
[ios-network]: https://posthog.com/docs/libraries/ios#posthogsessionreplayconfigcapturenetworktelemetry
[ios-close]: https://posthog.com/docs/libraries/ios#posthogsdkclose
[ios-log-queue]: https://posthog.com/docs/libraries/ios#posthoglogsconfigmaxbuffersize
[ios-headers]: https://posthog.com/docs/libraries/ios#posthogconfigtracingheaders
[early]: https://posthog.com/docs/feature-flags/early-access-feature-management
[recording-rules]: https://posthog.com/docs/session-replay/how-to-control-which-sessions-you-record
[rust]: https://github.com/PostHog/posthog-rs/blob/e90bfe917916d9ed9459e6d875926bc4db86fbde/README.md
[rust-replay]: https://github.com/PostHog/posthog-rs/blob/e90bfe917916d9ed9459e6d875926bc4db86fbde/docs/session-replay.md#L78-L99
[survey-features]: https://posthog.com/docs/surveys/sdk-feature-support
