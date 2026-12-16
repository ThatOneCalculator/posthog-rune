# Native surveys

Use a [PostHog API survey](https://posthog.com/docs/surveys/surfaces/api) to ask
a question after an action in your app. PostHog supplies the questions, targeting
and appearance. Rune draws and handles the controls. There is no WebView or
JavaScript dependency in the app.

Try the [gallery](../examples/survey/main.rs) with
`cargo run --locked --features surveys --example survey`. It serves nine
[sample definitions](../examples/survey/surveys.json) on loopback and prints
event names. The link question and the PostHog branding open a browser only
when activated.

## Install and trigger

1. Follow the [Rune dependency setup](../README.md#add-to-an-existing-app) and
   enable `features = ["surveys"]` on `posthog-rune`.
2. In PostHog, create and launch a survey with the **API** surface. Copy the
   survey ID. Use the project's public token and configured ingestion host.
3. Enable `PostHog::new(token).surveys(true)`. Add the host once to the
   full-window root, after the main content. Keep that root mounted while the
   survey is active.

```rust
use posthog_rune::{Analytics, PostHogElExt};
use rune::{Cx, El, col};

fn view(analytics: &Analytics, cx: &mut Cx<Analytics>) -> El {
    col().w_full().h_full()
        // Add your app content here.
        .with_surveys(cx, analytics)
}

fn export_succeeded(analytics: &Analytics) {
    analytics.show_survey("your-survey-id");
}
```

With a custom `PostHogState`, pass `&s.analytics` to `with_surveys`. Trigger from
the completion handler, outside the view function. An `Analytics` clone can
request or cancel a survey. The original in app state owns the draft.
`cancel_survey()` clears a pending or visible survey without counting a dismissal.

`show_survey` returns `true` when it starts a request. Only one survey can load
or display at a time. Use `survey_status()` to inspect the result.

| Status | Meaning |
| --- | --- |
| `Disabled` | Surveys are off, consent is withdrawn, or the client has shut down. |
| `Idle` | No current survey. |
| `Loading` | Fetching, waiting for preloaded flags or observing the configured delay. |
| `Ready` | Eligible and waiting for the root to render. Check `with_surveys` if it stays here. |
| `Visible`, `ThankYou` | A question or introduction is visible, or a response is complete. |
| `Unavailable` | The project did not return a running survey with this ID. |
| `Ineligible` | A flag, wait period or prior interaction prevented display. |
| `Unsupported` | The definition contains an unsupported question, condition or flow. |
| `Failed` | The request or response decoding failed. A later trigger can retry. |

The adapter fetches `GET /api/surveys/?token=…` on demand from the SDK's host.
Forward this path when using a proxy. Definitions are not cached for offline
use. The SDK handles queuing and retries for captured events.

## Questions and targeting

| Question | Controls and response |
| --- | --- |
| Rating | 1–5, 1–7, 0–10 NPS, two thumbs, three or five faces. Sends a number, including zero. |
| Single or multiple choice | Radio buttons or checkboxes, with an optional editable last choice. Sends a string or an array of strings. |
| Open text | Multiline input, placeholder, minimum and maximum lengths in UTF-16 units. Sends trimmed text. |
| Link | The action opens an HTTP(S) link without embedded credentials and records `link clicked`. |

The card supports introductions, required answers, optional skips, instant
ratings and single choices, forward jumps, rating and single-choice branches,
Back, and an optional thank-you page. Arrow keys move focus. Enter or Space
activates a focused button. Use Ctrl+Enter or Cmd+Enter to submit multiline
text. Escape clears a focused **Other** input or dismisses a closable card.
Set `disableAutofocus` to keep open questions from taking keyboard focus.

The adapter checks linked flags and variants, targeting flags and internal
targeting flags against the SDK cache without recording experiment exposures.
Leave flag preloading enabled or populate the cache before triggering. Missing
required flags prevent display. A dismissal or completed survey suppresses
another prompt for that person and iteration. An `always` schedule bypasses
that suppression and the internal flag. A configured wait period applies
across surveys.

Use the API surface for explicit app triggers. Web popovers, feedback tabs,
URL, DOM, device and event conditions, and shuffled questions are unsupported.
The host honors card position, pixel padding and width, corner radius,
colors, action labels, branding, popup delay and automatic thank-you dismissal.
It uses the app's sans-serif font and the survey's base language. Descriptions
render as plain text. The host does not interpret arbitrary CSS or HTML.

## Data and privacy

- `survey shown` fires once when the card mounts. `survey dismissed` records
  a close before a submission. Closing the thank-you page adds no event.
- `survey sent` includes `$survey_id`, `$survey_iteration`, a stable
  `$survey_submission_id`, `$survey_completed`, `$survey_questions` and
  `$survey_response_<question-id>` for each answer on the current path.
  Skipped answers are omitted. With `enable_partial_responses`, advancing can
  send answers before completion. Going back cannot retract earlier events.
- The normal SDK consent, session, screen and `before_send` behavior applies.
  `PersonProfiles::Never` omits survey person updates. Opting out, resetting
  or changing the distinct ID cancels the current survey.
- The card opts out of press collection and is masked by `Replay::window`,
  including its interaction metadata. Apps providing their own frames must
  mask them. Submitted answers still travel in analytics events.
- Local suppression history contains hashed keys and timestamps, with up to
  4,096 entries per project, host and instance. `Persistence::Memory` keeps
  this history in memory. On disk it lives in `posthog-rune-surveys` under
  the configured data directory. It never stores drafts or answer values.

## Visual comparison

The reference is the [PostHog JS renderer](https://github.com/PostHog/posthog-js/tree/89ae47773a5a9e0ab8ae1c0f15c2bbdb5a3b38f3/packages/browser-common/src/surveys)
and its [stylesheet](https://github.com/PostHog/posthog-js/blob/89ae47773a5a9e0ab8ae1c0f15c2bbdb5a3b38f3/packages/browser-common/src/surveys/survey.css).
These are actual captures of the browser preview on the left and the
Rune gallery on the right. Fonts, antialiasing, shadows and native text
editing can differ by engine and OS.

![PostHog JS and Rune side by side for a rating, faces, radio choices and a thank-you message](surveys.png)

To reproduce the comparison on Linux or macOS with Node and Chromium, run
these commands from the repository root. The JS tools stay under `target`.

```sh
cargo build --locked --features surveys --example survey
npm install --prefix target/survey-js --ignore-scripts posthog-js@1.462.0 playwright@1.62.1
target/survey-js/node_modules/.bin/playwright install chromium
NODE_PATH="$PWD/target/survey-js/node_modules" node scripts/compare-surveys.cjs target/survey-js/node_modules/posthog-js
```

The [script](../scripts/compare-surveys.cjs) loads the official preview bundle
locally and blocks outbound browser requests. It drives native controls with
Rune's headless runner. Open `target/survey-comparison/index.html` to review
all 16 pairs. The check compares the rightmost 360 × 520 pixels, including
the background. It counts pixels with a difference greater than 32 on any
RGB channel. A difference across 5% or more of the region fails the check.
Review the images for small differences that this threshold can miss.

## Test delivery

`cargo test --locked --features surveys --test surveys` runs against loopback.
The separate ignored check below **writes a real response**. Use a disposable,
running API survey with one numeric 1–5 question and a visible submit button.
Set `POSTHOG_HOST`, `POSTHOG_PROJECT_TOKEN` and `POSTHOG_SURVEY_ID` first.

```sh
cargo test --locked --features surveys --test surveys hosted_api_survey -- --ignored --exact --nocapture
```

The check chooses **4** and prints the submission ID. Confirm the answer in
PostHog's survey results, then stop and archive the temporary survey.
