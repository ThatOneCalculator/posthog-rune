//! Explicit, app-triggered API surveys. All form input lives on the Rune
//! thread. Workers fetch definitions and load images for the visible page.
mod definition;
mod form;
mod history;
mod images;
mod markup;
mod style;
mod view;

use self::definition::Survey;
use self::form::Form;
use self::history::History;
use crate::stateful::{Client, Config, PersonProfiles};
use crate::{Analytics, PostHog, PostHogState};
use chrono::Utc;
use rune::{AppHandle, Cx, El};
use std::io::Read;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;
use url::Url;
use uuid::Uuid;

/// Current state of the app's single survey host. No URLs, tokens or
/// answers are included in diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SurveyStatus {
    /// The integration is disabled, opted out, or shut down.
    Disabled,
    /// No active request.
    Idle,
    /// Fetching the definition off the UI thread.
    Loading,
    /// Eligible and waiting for the survey host to mount.
    Ready,
    /// A question or introduction has mounted.
    Visible,
    /// A completed submission is showing the thank-you screen.
    ThankYou,
    /// No running survey with this ID was returned.
    Unavailable,
    /// A flag, past interaction or wait period prevents display.
    Ineligible,
    /// A format, question or condition cannot be honored.
    Unsupported,
    /// The definition could not be fetched or decoded.
    Failed,
}

impl<S> PostHog<S> {
    /// Enable explicitly triggered native API surveys. No survey requests
    /// are made at startup. Adds `desktop_os` (e.g. `macos`, `windows` or
    /// `linux`) to flag evaluation. Mount [`crate::PostHogElExt::with_surveys`] on
    /// the main root and call [`Analytics::show_survey`] after an app action.
    pub fn surveys(mut self, enabled: bool) -> Self {
        self.options.surveys = enabled;
        self
    }
}

pub(crate) struct Surveys {
    service: Arc<Service>,
    // Rune's on_edit lens borrows from the app state. Do not copy drafts
    // into cloned analytics handles or send them to background workers.
    form: Option<Box<Form>>,
}

impl Clone for Surveys {
    fn clone(&self) -> Self {
        Self {
            service: self.service.clone(),
            form: None,
        }
    }
}

struct Service {
    endpoint: Option<Url>,
    timeout: Duration,
    profiles: PersonProfiles,
    preload_flags: bool,
    flags_changed: Condvar,
    deliver: Box<dyn Fn(Delivery) + Send + Sync>,
    deliver_image: Box<dyn Fn(images::Loaded) + Send + Sync>,
    state: Mutex<State>,
}

struct State {
    status: SurveyStatus,
    flags: Flags,
    ticket: Uuid,
    pending: Option<Box<Delivery>>,
    images: Option<(form::Key, usize)>,
    history: History,
}

enum Flags {
    Waiting,
    Resetting,
    Loaded { person: String, failed: bool },
}

fn target_desktop(client: &Client, reload: bool) {
    client.set_person_properties_for_flags(
        [("desktop_os".to_owned(), std::env::consts::OS.into())].into(),
        reload,
    );
}

struct Delivery {
    ticket: Uuid,
    person: String,
    result: Result<Survey, SurveyStatus>,
}

impl Delivery {
    fn clear(ticket: Uuid) -> Self {
        Self {
            ticket,
            person: String::new(),
            result: Err(SurveyStatus::Idle),
        }
    }
}

impl Service {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn fetch(&self, id: &str) -> Result<Survey, SurveyStatus> {
        use SurveyStatus::Failed;
        const MAX_BYTES: u64 = 4 * 1024 * 1024;
        let url = self.endpoint.clone().ok_or(Failed)?;
        let client = reqwest::blocking::Client::builder()
            .timeout(self.timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| Failed)?;
        let response = client.get(url).send().map_err(|_| Failed)?;
        if !response.status().is_success()
            || response.content_length().is_some_and(|len| len > MAX_BYTES)
        {
            return Err(Failed);
        }
        let mut bytes = Vec::new();
        response
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Failed)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(Failed);
        }
        Survey::parse(serde_json::from_slice(&bytes).map_err(|_| Failed)?, id)
    }

    // Never use an older identity's cache or a bootstrap value while
    // waiting for the first evaluation that includes the current OS.
    fn prepare(
        &self,
        ticket: Uuid,
        person: &str,
        survey: &Survey,
    ) -> Result<Duration, SurveyStatus> {
        if self.preload_flags && survey.needs_flags() {
            let (state, _) = self
                .flags_changed
                .wait_timeout_while(self.lock(), self.timeout, |state| {
                    state.ticket == ticket
                        && !matches!(&state.flags, Flags::Loaded { person: id, .. } if id == person)
                })
                .unwrap_or_else(|e| e.into_inner());
            if state.ticket != ticket {
                return Err(SurveyStatus::Idle);
            }
            if !matches!(&state.flags, Flags::Loaded { person: id, failed: false } if id == person)
            {
                return Err(SurveyStatus::Failed);
            }
        }
        let seconds = survey.appearance["surveyPopupDelaySeconds"]
            .as_f64()
            .unwrap_or_default();
        Duration::try_from_secs_f64(seconds).map_err(|_| SurveyStatus::Unsupported)
    }

    // Leave the definition here, not in the timer queue. Cancellation drops
    // it immediately. Neither timer keeps a thread, client or app alive.
    fn deliver_after(self: &Arc<Self>, delivery: Delivery, delay: Duration) {
        let ticket = delivery.ticket;
        let mut state = self.lock();
        if state.ticket != ticket {
            return;
        }
        if delay.is_zero() {
            drop(state);
            (self.deliver)(delivery);
            return;
        }
        state.pending = Some(Box::new(delivery));
        let service = Arc::downgrade(self);
        let timer = rune::task::spawn_after("posthog-rune-survey", delay, move || {
            let Some(service) = service.upgrade() else {
                return;
            };
            let mut state = service.lock();
            if state.ticket == ticket
                && let Some(delivery) = state.pending.take()
            {
                drop(state);
                (service.deliver)(*delivery);
            }
        });
        if timer.is_err()
            && let Some(mut delivery) = state.pending.take()
        {
            drop(state);
            if delivery.result.is_ok() {
                delivery.result = Err(SurveyStatus::Failed);
            }
            (self.deliver)(*delivery);
        }
    }

    fn cancel(&self, shutdown: bool) {
        let mut state = self.lock();
        if state.status == SurveyStatus::Disabled {
            return;
        }
        let ticket = Uuid::new_v4();
        state.ticket = ticket;
        state.pending = None;
        state.images = None;
        state.status = if shutdown {
            SurveyStatus::Disabled
        } else {
            SurveyStatus::Idle
        };
        drop(state);
        self.flags_changed.notify_all();
        (self.deliver)(Delivery::clear(ticket));
    }
}

fn web_url(url: &Url) -> bool {
    matches!(url.scheme(), "https" | "http")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
}

fn endpoint(config: &Config) -> Option<Url> {
    let host = posthog::EndpointManager::determine_server_host(config.host.trim());
    let mut url = Url::parse(&host).ok()?;
    if !web_url(&url) || url.query().is_some() || url.fragment().is_some() {
        return None;
    }
    url.path_segments_mut()
        .ok()?
        .pop_if_empty()
        .extend(["api", "surveys", ""]);
    url.query_pairs_mut()
        .append_pair("token", config.project_token.trim());
    Some(url)
}

impl Surveys {
    pub fn new<S: PostHogState>(config: &mut Config, handle: AppHandle<S>) -> Self {
        let image_handle = handle.clone();
        let service = Service {
            endpoint: endpoint(config),
            timeout: if config.request_timeout.is_zero() {
                Duration::from_secs(10)
            } else {
                config.request_timeout.min(Duration::from_secs(60))
            },
            profiles: config.person_profiles,
            // Install targeting before the first flag evaluation. The SDK
            // otherwise races us by starting the preload from init_blocking.
            preload_flags: std::mem::take(&mut config.preload_feature_flags),
            flags_changed: Condvar::new(),
            deliver: Box::new(move |delivery| {
                handle.update(move |s, _| s.analytics().receive_survey(delivery));
            }),
            deliver_image: Box::new(move |loaded| {
                image_handle.update(move |s, _| s.analytics().receive_survey_image(loaded));
            }),
            state: Mutex::new(State {
                status: SurveyStatus::Idle,
                flags: Flags::Waiting,
                ticket: Uuid::nil(),
                pending: None,
                images: None,
                history: History::open(config),
            }),
        };
        Self {
            service: Arc::new(service),
            form: None,
        }
    }

    pub fn connect(&self, client: &Arc<Client>) {
        let service = Arc::downgrade(&self.service);
        let weak = Arc::downgrade(client);
        client.on_feature_flags(move |update| {
            let (Some(service), Some(client)) = (service.upgrade(), weak.upgrade()) else {
                return;
            };
            let person = client.get_distinct_id();
            let mut state = service.lock();
            if matches!(state.flags, Flags::Resetting) {
                // Client::reset clears targeting and requests fresh flags.
                // Only admit surveys after the subsequent targeted load.
                state.flags = Flags::Waiting;
                drop(state);
                target_desktop(&client, true);
                return;
            }
            state.flags = Flags::Loaded {
                person,
                failed: update.errors_loading,
            };
            drop(state);
            service.flags_changed.notify_all();
        });
        // on_feature_flags can synchronously replay a restored snapshot.
        self.service.lock().flags = Flags::Waiting;
        target_desktop(client, self.service.preload_flags);
    }

    pub fn before_reset(&self) {
        self.service.cancel(false);
        self.service.lock().flags = Flags::Resetting;
    }
}

impl Analytics {
    /// Request a running API survey by ID. Returns true when the background
    /// request starts, not a guarantee of display. Repeated triggers during
    /// loading or presentation are ignored. Check [`Self::survey_status`] for
    /// the result. Targeting uses the SDK's cached flags without exposures.
    pub fn show_survey(&self, id: impl Into<String>) -> bool {
        let Some(host) = &self.surveys else {
            return false;
        };
        let id = id.into();
        if id.trim().is_empty() || self.is_opt_out() || self.is_disabled() {
            return false;
        }
        let service = &host.service;
        let person = self.get_distinct_id();
        let mut state = service.lock();
        if matches!(
            state.status,
            SurveyStatus::Loading
                | SurveyStatus::Ready
                | SurveyStatus::Visible
                | SurveyStatus::ThankYou
                | SurveyStatus::Disabled
        ) {
            return false;
        }
        let ticket = Uuid::new_v4();
        state.ticket = ticket;
        state.status = SurveyStatus::Loading;
        let weak = Arc::downgrade(service);
        let spawned = std::thread::Builder::new()
            .name("posthog-rune-surveys".into())
            .spawn(move || {
                let Some(service) = weak.upgrade() else {
                    return;
                };
                if service.lock().ticket != ticket {
                    return;
                }
                let mut delay = Duration::ZERO;
                let result = service.fetch(&id).and_then(|survey| {
                    if service.lock().ticket != ticket {
                        return Err(SurveyStatus::Idle);
                    }
                    delay = service.prepare(ticket, &person, &survey)?;
                    Ok(survey)
                });
                service.deliver_after(
                    Delivery {
                        ticket,
                        person,
                        result,
                    },
                    delay,
                );
            });
        if spawned.is_err() {
            state.status = SurveyStatus::Failed;
            return false;
        }
        true
    }

    /// Inspect the last request or current presentation without generating events.
    pub fn survey_status(&self) -> SurveyStatus {
        if self.is_disabled() || self.is_opt_out() {
            return SurveyStatus::Disabled;
        }
        self.surveys
            .as_ref()
            .map_or(SurveyStatus::Disabled, |s| s.service.lock().status)
    }

    /// Cancel a pending request or remove a survey without recording a
    /// respondent dismissal, for example when leaving the relevant route.
    pub fn cancel_survey(&self) {
        if let Some(host) = &self.surveys {
            host.service.cancel(false);
        }
    }

    pub(crate) fn stop_surveys(&self) {
        if let Some(host) = &self.surveys {
            host.service.cancel(true);
        }
    }

    fn receive_survey(&mut self, delivery: Delivery) {
        let Some(host) = &self.surveys else { return };
        let Delivery {
            ticket,
            person,
            result,
        } = delivery;
        if ticket != host.service.lock().ticket {
            return;
        }
        let current = !self.is_opt_out() && self.get_distinct_id() == person;
        let result = result.and_then(|survey| {
            if !current {
                return Err(SurveyStatus::Idle);
            }
            if !survey.matches_flags(self)
                || !host.service.lock().history.eligible(
                    &person,
                    &survey,
                    Utc::now().timestamp_millis(),
                )
            {
                return Err(SurveyStatus::Ineligible);
            }
            Ok(survey)
        });
        let host = self.surveys.as_mut().unwrap();
        let mut state = host.service.lock();
        if ticket != state.ticket {
            return;
        }
        host.form = None;
        state.images = None;
        if state.status == SurveyStatus::Disabled {
            return;
        }
        match result {
            Ok(survey) => {
                state.status = SurveyStatus::Ready;
                host.form = Some(Box::new(Form::new(ticket, person, survey)));
            }
            Err(status) => state.status = status,
        }
    }

    pub(crate) fn survey_view<S: PostHogState>(&self, cx: &Cx<S>) -> Option<El> {
        let host = self.surveys.as_ref()?;
        let form = host.form.as_ref()?;
        if !self.is_opt_out()
            && host.service.lock().ticket == form.ticket
            && self.get_distinct_id() == form.person
        {
            Some(view::render(cx, form))
        } else {
            None
        }
    }
}
