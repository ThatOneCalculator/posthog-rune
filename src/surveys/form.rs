use super::definition::{Kind, Question, Survey};
use super::style::Style;
use super::{Delivery, Service, SurveyStatus};
use crate::Analytics;
use crate::stateful::{Capture, Client, PersonProfiles};
use chrono::Utc;
use rune::{TextEdit, Tx};
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Page {
    Intro,
    Question(usize),
    Thanks,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Key(Uuid, u64);

#[derive(Clone, Copy)]
pub(super) enum Action {
    Mount,
    Close,
    Rate(u8),
    Choose(usize),
    ClearOther,
    Submit,
    Skip,
    Back,
}

#[derive(Default)]
pub(super) struct Draft {
    pub rating: Option<u8>,
    pub choices: Vec<usize>,
    pub edit: TextEdit,
}

impl Draft {
    pub fn can_submit(&self, q: &Question) -> bool {
        match &q.kind {
            Kind::Open { .. } => {
                // JS validates trimmed UTF-16 string length, including surrogate pairs.
                let n = self.edit.text.trim().encode_utf16().count();
                let (min, max) = q.lengths();
                n >= min && max.is_none_or(|m| n <= m)
            }
            Kind::Rating { .. } => self.rating.is_some(),
            Kind::Link { .. } => true,
            Kind::SingleChoice { .. } | Kind::MultipleChoice { .. } => {
                !self.choices.is_empty()
                    && (q.open_choice().is_none_or(|i| !self.choices.contains(&i))
                        || !self.edit.text.trim().is_empty())
            }
        }
    }

    fn answer(&self, q: &Question) -> Option<Value> {
        if !self.can_submit(q) {
            return None;
        }
        let text = self.edit.text.trim();
        match &q.kind {
            Kind::Open { .. } => Some(text.into()),
            Kind::Rating { .. } => self.rating.map(Value::from),
            Kind::Link { .. } => Some("link clicked".into()),
            Kind::SingleChoice { choices, .. } | Kind::MultipleChoice { choices, .. } => {
                let other = q.open_choice();
                // As in posthog-js, the open-ended choice follows the regular
                // selections even if the respondent typed it first.
                let mut values = self
                    .choices
                    .iter()
                    .filter(|&&i| Some(i) != other)
                    .map(|&i| Value::from(choices[i].as_str()))
                    .chain(
                        other
                            .filter(|i| self.choices.contains(i))
                            .map(|_| Value::from(text)),
                    );
                if matches!(q.kind, Kind::SingleChoice { .. }) {
                    values.next()
                } else {
                    Some(Value::Array(values.collect()))
                }
            }
        }
    }
}

struct Visit {
    index: usize,
    draft: Draft,
    answer: Value,
}

pub(super) struct Form {
    pub ticket: Uuid,
    pub person: String,
    pub survey: Survey,
    pub style: Style,
    pub page: Page,
    pub images: super::images::Images,
    pub draft: Draft,
    order: Option<Vec<usize>>,
    visits: Vec<Visit>,
    revision: u64,
    shown: bool,
    sent: bool,
}

impl Form {
    pub fn new(ticket: Uuid, person: String, survey: Survey) -> Self {
        let order = survey.question_order();
        let page = if survey.intro() {
            Page::Intro
        } else {
            Page::Question(order.as_ref().map_or(0, |order| order[0]))
        };
        Self {
            ticket,
            person,
            style: Style::new(&survey.appearance),
            survey,
            page,
            images: Default::default(),
            order,
            draft: Draft::default(),
            visits: Vec::new(),
            revision: 0,
            shown: false,
            sent: false,
        }
    }

    // Prevent a second click, timer or late IME callback acting on another page.
    pub fn key(&self) -> Key {
        Key(self.ticket, self.revision)
    }

    pub fn description(&self) -> &super::markup::Description {
        match self.page {
            Page::Intro => &self.survey.intro_description,
            Page::Question(i) => &self.survey.questions[i].description,
            Page::Thanks => &self.survey.thanks_description,
        }
    }

    pub fn can_back(&self) -> bool {
        self.survey.appearance["allowGoBack"] == true && !self.visits.is_empty()
    }

    fn event(&self, name: &str, set: Value, service: &Service) -> Capture {
        let survey = &self.survey;
        let mut event = Capture::new(name);
        let props = &mut event.properties;
        props.insert("$survey_id".into(), survey.id.clone().into());
        props.insert("$survey_name".into(), survey.name.clone().into());
        props.insert("$survey_iteration".into(), json!(survey.current_iteration));
        if let Some(date) = &survey.current_iteration_start_date {
            props.insert("$survey_iteration_start_date".into(), date.clone().into());
        }
        if service.profiles != PersonProfiles::Never {
            props.insert("$set".into(), set);
        }
        event
    }

    fn interaction(&self, kind: &str) -> Value {
        let mut key = format!("$survey_{kind}/{}", self.survey.id);
        if self.survey.iteration() > 0 {
            key.push_str(&format!("/{}", self.survey.iteration()));
        }
        json!({key: true})
    }

    fn send(&mut self, client: &Client, service: &Service, completed: bool) {
        let mut event = self.event("survey sent", self.interaction("responded"), service);
        let props = &mut event.properties;
        props.insert(
            "$survey_submission_id".into(),
            self.ticket.to_string().into(),
        );
        props.insert("$survey_completed".into(), completed.into());
        props.insert(
            "$survey_questions".into(),
            Value::Array(
                self.survey
                    .questions
                    .iter()
                    .map(|q| json!({"id": q.id, "question": q.question}))
                    .collect(),
            ),
        );
        for visit in &self.visits {
            if !visit.answer.is_null() {
                let id = &self.survey.questions[visit.index].id;
                props.insert(format!("$survey_response_{id}"), visit.answer.clone());
            }
        }
        client.capture(event);
        self.sent = true;
    }

    fn respond(&mut self, action: Action, client: &Client, service: &Service, tx: &mut Tx) -> bool {
        use Action::*;
        let close = matches!(action, Close);
        if let Page::Thanks = self.page {
            return !close;
        }
        if !self.shown {
            if !matches!(action, Mount) {
                return true;
            }
            let now = Utc::now();
            self.shown = true;
            service
                .lock()
                .history
                .record(&self.person, None, now.timestamp_millis());
            client.capture(self.event(
                "survey shown",
                json!({"$survey_last_seen_date":now.to_rfc3339()}),
                service,
            ));
            return true;
        }
        if close {
            if !self.sent {
                client.capture(self.event(
                    "survey dismissed",
                    self.interaction("dismissed"),
                    service,
                ));
            }
            self.record_interaction(service);
            return false;
        }
        if matches!(action, Mount) {
            return true;
        }
        let Page::Question(index) = self.page else {
            if matches!(action, Submit) {
                self.advance(Page::Question(
                    self.order.as_ref().map_or(0, |order| order[0]),
                ));
            }
            return true;
        };
        let q = &self.survey.questions[index];
        match action {
            Back if self.can_back() => {
                let visit = self.visits.pop().unwrap();
                self.draft = visit.draft;
                self.advance(Page::Question(visit.index));
                return true;
            }
            Rate(value) => {
                self.draft.rating = Some(value);
                if !q.instant() {
                    return true;
                }
            }
            Choose(i) => {
                let values = &mut self.draft.choices;
                let other = q.open_choice();
                if matches!(q.kind, Kind::SingleChoice { .. }) {
                    values.clear();
                    values.push(i);
                } else if values.contains(&i) {
                    values.retain(|&v| v != i);
                } else {
                    values.push(i);
                }
                if let Some(other) = other {
                    if !values.contains(&other) {
                        self.draft.edit = TextEdit::default();
                    } else if i == other {
                        tx.focus("ph-survey-input", false);
                    }
                }
                if !q.instant() {
                    return true;
                }
            }
            ClearOther => {
                if let Some(other) = q.open_choice() {
                    self.draft.choices.retain(|&i| i != other);
                    self.draft.edit = TextEdit::default();
                    tx.focus(format!("ph-survey-choice-{other}"), true);
                }
                return true;
            }
            Submit => {}
            Skip if q.optional => {}
            _ => return true,
        }
        let answer = if matches!(action, Skip) {
            Value::Null
        } else {
            let Some(value) = self.draft.answer(q) else {
                return true;
            };
            if let Kind::Link { link } = &q.kind {
                let _ = tx.open_url(link);
            }
            value
        };
        let next = match &self.order {
            Some(order) => order.get(self.visits.len() + 1).copied(),
            None => q.next(index, &answer, self.survey.questions.len()),
        };
        self.visits.push(Visit {
            index,
            answer,
            draft: std::mem::take(&mut self.draft),
        });
        if next.is_none()
            || (self.survey.enable_partial_responses
                && (self.sent || self.visits.iter().any(|v| !v.answer.is_null())))
        {
            self.send(client, service, next.is_none());
        }
        if let Some(index) = next {
            self.advance(Page::Question(index));
            true
        } else {
            self.record_interaction(service);
            self.visits.clear();
            self.advance(Page::Thanks);
            self.survey.appearance["displayThankYouMessage"] == true
        }
    }

    fn advance(&mut self, page: Page) {
        self.page = page;
        self.revision += 1;
    }

    fn record_interaction(&self, service: &Service) {
        service.lock().history.record(
            &self.person,
            Some(&self.survey),
            Utc::now().timestamp_millis(),
        );
    }
}

impl Analytics {
    pub(super) fn survey_edit(&mut self, key: Key) -> Option<&mut TextEdit> {
        let host = self.surveys.as_mut()?;
        let form = host.form.as_mut()?;
        if key != form.key()
            || host.service.lock().ticket != form.ticket
            || self.client.is_opt_out()
        {
            return None;
        }
        Some(&mut form.draft.edit)
    }

    pub(super) fn survey_action(&mut self, key: Key, action: Action, tx: &mut Tx) {
        let Some(host) = &mut self.surveys else {
            return;
        };
        let Some(form) = &mut host.form else { return };
        if key != form.key()
            || host.service.lock().ticket != form.ticket
            || self.client.is_opt_out()
            || self.client.get_distinct_id() != form.person
        {
            return;
        }
        let was_shown = form.shown;
        let visible = form.respond(action, &self.client, &host.service, tx);
        // Capture hooks can cancel the survey. They must run outside our lock.
        let mut state = host.service.lock();
        if state.ticket != form.ticket {
            return;
        }
        if !visible {
            host.form = None;
            state.pending = None;
            state.images = None;
            state.status = SurveyStatus::Idle;
            return;
        }
        if form.shown && (!was_shown || form.key() != key) {
            host.service.load_images(form, &mut state);
        }
        if form.page == Page::Thanks {
            let auto_close = state.status != SurveyStatus::ThankYou
                && form.survey.appearance["autoDisappear"] == true;
            state.status = SurveyStatus::ThankYou;
            if auto_close {
                drop(state);
                host.service.deliver_after(
                    Delivery::clear(form.ticket),
                    std::time::Duration::from_secs(5),
                );
            }
        } else if form.shown {
            state.status = SurveyStatus::Visible;
        }
    }

    pub(super) fn survey_input_changed(&mut self, key: Key) {
        let Some(form) = self.surveys.as_mut().and_then(|h| h.form.as_mut()) else {
            return;
        };
        if key != form.key() {
            return;
        }
        let Page::Question(index) = form.page else {
            return;
        };
        let q = &form.survey.questions[index];
        if let Some(other) = q.open_choice()
            && !form.draft.choices.contains(&other)
        {
            if matches!(q.kind, Kind::SingleChoice { .. }) {
                form.draft.choices.clear();
            }
            form.draft.choices.push(other);
        }
    }
}
