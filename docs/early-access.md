# Early Access Features

Let people try an alpha or beta feature, or register interest in a concept.
In PostHog, [create an Early Access Feature](https://posthog.com/docs/feature-flags/early-access-feature-management)
and link it to a feature flag. For a preview available only by opt-in, keep
the flag's ordinary rollout at 0% and enable enrollment. Independent flag
rules can grant access to other people.

Run the [local demo](../examples/early_access/main.rs) without credentials.

```sh
cargo run --locked --features early-access --example early_access
```

| Previews | Coming soon |
| --- | --- |
| ![Rune preview switches and a heatmap thumbnail](early-access-previews.png) | ![Draft history waitlist after joining](early-access-waitlist.png) |

## Native panel

1. Enable the Cargo feature `early-access`. Follow the [workspace setup](../README.md#add-to-an-existing-app) for Rune.
2. Install `.posthog(PostHog::new(token).early_access(true))` using your public project token.
3. Mount `.with_early_access_features(cx, &s.analytics)` on the full-window root. The [minimal example](../README.md#early-access-features) uses `Analytics` as app state.
4. Call `s.analytics.show_early_access_features()` from a user action. It opens a focus-trapping dialog and refreshes the catalog. Repeated calls while open return `false`. Escape, the close button or `hide_early_access_features()` closes it.

The native layout and switches follow [PostHog's Early Access site app](https://github.com/PostHog/posthog/blob/91bf421c3992a75773e7b2a5194978f76b57fa22/products/cdp/backend/templates/_siteapps/template_early_access_features.py).
Rune adds the two tabs described in [PostHog's guide](https://posthog.com/docs/feature-flags/early-access-feature-management).
The host app controls the launcher.

| Stage | Panel | What the choice means |
| --- | --- | --- |
| Alpha or beta | **Previews** | Request or withdraw access. Gate the actual feature on its linked flag. |
| Concept | **Coming soon** | Join or leave a waitlist. Interest alone grants no access. |
| General availability | Custom queries only | Read-only catalog entry. |
| Draft or archived | Hidden | Excluded from public previews. |

Entries without a linked flag are informational. Names and descriptions
display as text. HTTP(S) documentation links open through Rune on a click.
The panel scrolls on small windows. It excludes its controls from the passive
press collectors and masks the card in window replay.

## Custom UI

The same opt-in enables a headless API. Mounting the panel is optional.
Read a snapshot from a Rune view or action.

```rust
use posthog_rune::{Analytics, EarlyAccessCatalog};

fn previews(analytics: &Analytics) {
    match analytics.get_early_access_features() {
        EarlyAccessCatalog::Disabled => {}
        EarlyAccessCatalog::Loading => println!("Loading…"),
        EarlyAccessCatalog::Failed => println!("Offer a retry"),
        EarlyAccessCatalog::Ready(items) => {
            for feature in items.iter() {
                let Some(key) = feature.flag_key.as_deref() else { continue };
                let choice = analytics.early_access_feature_enrollment(key);
                let enabled = analytics.flag(key).is_some_and(|flag| flag.enabled);
                println!("{} · choice {choice:?} · access {enabled}", feature.name);
            }
        }
    }
}
```

The first request runs in the background. The default set includes alpha,
beta and concept. A successful empty list is `Ready`. Use
`reload_early_access_features()` on retry or to fetch changes.
`load_early_access_features(&[EarlyAccessStage::Beta], false)` requests
only betas. Pass `true` for a fresh request. The in-memory cache is keyed
by stage set. Identical in-flight requests share one fetch.

`PostHogState::on_early_access_changed` runs on the Rune thread when a
request finishes or the local choice changes. Read the current snapshot
there or in the next render. The catalog's `payload` comes from the Early
Access entry. A flag's runtime payload comes from `analytics.flag(key)`.

When the person chooses, call the following from the button handler.

```rust
let outcome = analytics.update_early_access_feature_enrollment("new-editor", true);
```

Pass `false` to leave. The adapter follows the [JavaScript event format](https://github.com/PostHog/posthog-js/blob/89ae47773a5a9e0ab8ae1c0f15c2bbdb5a3b38f3/packages/browser-common/src/feature-flags.ts).
It submits one `$feature_enrollment_update` with `$feature_flag`,
`$feature_enrollment` and `$set` for the boolean person property
`$feature_enrollment/<key>`. Load the catalog first to include
`$early_access_feature_name` and `$feature_enrollment_stage`. A direct call
with only the flag key also works.

**Keep selection and access separate.** `CaptureOutcome::Accepted` means
the SDK accepted the event for asynchronous delivery. The adapter then
remembers the choice and requests a flag refresh with the same property.
The SDK's [reactive flags](../README.md#reactive-flags) redraw the app on
completion. The old flag can remain visible while offline or during a refresh.
Use `analytics.flag(key)` when rendering, then `feature_flag(key).get()` at
the point of use to follow the SDK's exposure policy.

## Data and consent

- The catalog uses `GET /api/early_access_features/` on the configured SDK host, with the public token and repeated `stage` parameters. It sends no person ID. Enabling the integration alone starts no catalog request.
- Only the panel downloads preview images. It fetches images for the current tab with a separate client, without attaching project credentials or a referrer. Image hosts see normal network metadata. A failed image leaves the text and controls usable.
- Enrollment explicitly requests person processing for that event, including for an anonymous person. `PersonProfiles::Never` makes the catalog read-only. An SDK filter dropping the event prevents a local selection change and flag reload.
- Local choices are scoped to the project, SDK instance, host, distinct ID and flag key. `Persistence::Memory` keeps them in memory. Disk persistence stores up to 4,096 recent hashed person/key pairs and boolean choices in `posthog-rune-early-access` under the SDK data directory. This file does not hold the catalog, images or raw IDs.
- A local choice only records actions on this installation. Without a choice, the preview switch falls back to the cached flag. The public catalog cannot retrieve a person's waitlist memberships from other devices.
- Use `Analytics::identify`, `reset` and `opt_out` to dismiss the panel and invalidate pending results when the identity or consent changes. While opted out, the adapter suppresses catalog requests and enrollment.

## Verification

`cargo test --locked --features early-access --test early_access` exercises
the native controls, event schema, flags, caching, identity, persistence
and consent against a loopback server.

The ignored hosted check **writes four events for a new synthetic person**.
Use a test project with a dedicated beta and concept, each with a linked
flag and a 0% ordinary rollout. Set `POSTHOG_PROJECT_TOKEN`, `POSTHOG_HOST`
(the ingestion host), `POSTHOG_EARLY_ACCESS_BETA` and
`POSTHOG_EARLY_ACCESS_CONCEPT` (both flag keys), then run

```sh
cargo test --locked --features early-access --test early_access hosted_early_access -- --ignored --exact --nocapture
```

The test uses the native controls to join and leave both entries. It checks
the flag responses and prints the synthetic ID. To verify ingestion, filter
PostHog events by that ID and `$feature_enrollment_update`. Check both
stages and both choices. The test leaves the catalog entries unchanged.
