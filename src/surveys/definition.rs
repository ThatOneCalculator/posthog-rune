//! Decode only the selected definition. A new question type in some other
//! survey must not prevent this app from displaying a supported one.
use super::SurveyStatus;
use super::markup::Description;
use crate::Analytics;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashSet;

#[derive(Deserialize)]
pub(super) struct Survey {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    pub current_iteration: Option<u64>,
    pub current_iteration_start_date: Option<String>,
    pub schedule: Option<String>,
    #[serde(default)]
    pub enable_partial_responses: bool,
    #[serde(default)]
    pub appearance: Value,
    #[serde(default)]
    pub conditions: Value,
    pub questions: Vec<Question>,
    #[serde(skip)]
    pub intro_description: Description,
    #[serde(skip)]
    pub thanks_description: Description,
    linked_flag_key: Option<String>,
    targeting_flag_key: Option<String>,
    internal_targeting_flag_key: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Question {
    pub id: String,
    pub question: String,
    #[serde(rename = "description")]
    raw_description: Option<String>,
    description_content_type: Option<String>,
    #[serde(skip)]
    pub description: Description,
    #[serde(default)]
    shuffle_options: bool,
    #[serde(skip)]
    pub choice_order: Vec<usize>,
    pub button_text: Option<String>,
    #[serde(default)]
    pub optional: bool,
    #[serde(default)]
    pub skip_submit_button: bool,
    #[serde(default)]
    branching: Value,
    validation: Option<Vec<LengthRule>>,
    #[serde(flatten)]
    pub kind: Kind,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum LengthRule {
    MinLength { value: usize },
    MaxLength { value: usize },
}

#[derive(Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub(super) enum Kind {
    Rating {
        scale: u8,
        display: String,
        lower_bound_label: Option<String>,
        upper_bound_label: Option<String>,
    },
    Open {
        placeholder: Option<String>,
    },
    SingleChoice {
        choices: Vec<String>,
        #[serde(default)]
        has_open_choice: bool,
    },
    MultipleChoice {
        choices: Vec<String>,
        #[serde(default)]
        has_open_choice: bool,
    },
    Link {
        link: String,
    },
}

impl Survey {
    pub fn parse(mut response: Value, id: &str) -> Result<Self, SurveyStatus> {
        use SurveyStatus::{Failed, Unavailable, Unsupported};
        let raw = response["surveys"]
            .as_array_mut()
            .ok_or(Failed)?
            .iter_mut()
            .find(|s| s["id"] == id)
            .ok_or(Unavailable)?
            .take();
        if raw["archived"] == true
            || raw["end_date"].is_string()
            || raw.get("start_date").is_some_and(|start| {
                start
                    .as_str()
                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                    .is_none_or(|date| date > Utc::now())
            })
        {
            return Err(Unavailable);
        }
        let mut survey: Self = serde_json::from_value(raw).map_err(|_| Unsupported)?;
        let mut ids = HashSet::new();
        if survey.kind != "api"
            || !(1..=100).contains(&survey.questions.len())
            || !survey.questions.iter().enumerate().all(|(i, q)| {
                !q.id.trim().is_empty()
                    && ids.insert(&q.id)
                    && q.supported(i, survey.questions.len())
            })
            || !survey.supported_conditions()
        {
            return Err(Unsupported);
        }
        let a = &survey.appearance;
        survey.intro_description = Description::parse(
            a["introScreenDescription"].as_str(),
            a["introScreenDescriptionContentType"].as_str(),
        );
        survey.thanks_description = Description::parse(
            a["thankYouMessageDescription"].as_str(),
            a["thankYouMessageDescriptionContentType"].as_str(),
        );
        for q in &mut survey.questions {
            q.description = Description::parse(
                q.raw_description.take().as_deref(),
                q.description_content_type.as_deref(),
            );
            if let Kind::SingleChoice { choices, .. } | Kind::MultipleChoice { choices, .. } =
                &q.kind
            {
                q.choice_order = (0..choices.len()).collect();
                if q.shuffle_options {
                    let end = q.open_choice().unwrap_or(choices.len());
                    shuffle(&mut q.choice_order[..end]);
                }
            }
        }
        Ok(survey)
    }

    // Keep the original indices for response properties, branch targets and
    // Back. Like posthog-js, only permute a fresh, unbranched, complete form.
    pub fn question_order(&self) -> Option<Vec<usize>> {
        if self.appearance["shuffleQuestions"] != true
            || self.enable_partial_responses
            || self
                .questions
                .iter()
                .any(|q| q.branching["type"].is_string())
        {
            return None;
        }
        let mut order = (0..self.questions.len()).collect::<Vec<_>>();
        shuffle(&mut order);
        Some(order)
    }

    fn supported_conditions(&self) -> bool {
        let c = &self.conditions;
        // These describe a web page or a separate event trigger. An explicit
        // call to show_survey is not evidence that any of them matched.
        ![
            "url",
            "selector",
            "deviceTypes",
            "events",
            "cancelEvents",
            "actions",
        ]
        .iter()
        .any(|key| populated(&c[*key]))
            && c["seenSurveyWaitPeriodInDays"].as_f64().unwrap_or(0.) >= 0.
            && (c["seenSurveyWaitPeriodInDays"].is_null()
                || c["seenSurveyWaitPeriodInDays"].is_number())
    }

    pub fn needs_flags(&self) -> bool {
        self.linked_flag_key.is_some()
            || self.targeting_flag_key.is_some()
            || (!self.repeatable() && self.internal_targeting_flag_key.is_some())
    }

    pub fn matches_flags(&self, analytics: &Analytics) -> bool {
        let enabled = |key: &Option<String>, variant: Option<&str>| {
            key.as_ref().is_none_or(|key| {
                analytics.flag(key).is_some_and(|flag| {
                    flag.enabled
                        && variant.is_none_or(|v| {
                            v == "any" || v.is_empty() || flag.variant.as_deref() == Some(v)
                        })
                })
            })
        };
        enabled(
            &self.linked_flag_key,
            self.conditions["linkedFlagVariant"].as_str(),
        ) && enabled(&self.targeting_flag_key, None)
            && (self.repeatable() || enabled(&self.internal_targeting_flag_key, None))
    }

    pub fn repeatable(&self) -> bool {
        self.schedule.as_deref() == Some("always")
    }

    pub fn iteration(&self) -> u64 {
        self.current_iteration.unwrap_or(0)
    }

    pub fn intro(&self) -> bool {
        self.appearance["displayIntroScreen"] == true
            && (populated(&self.appearance["introScreenHeader"])
                || populated(&self.appearance["introScreenDescription"]))
    }
}

fn shuffle(order: &mut [usize]) {
    fastrand::shuffle(order);
    if order.iter().copied().eq(0..order.len()) {
        order.reverse();
    }
}

fn populated(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => o.values().any(populated),
        Value::Bool(b) => *b,
        Value::Number(_) => true,
    }
}

impl Question {
    pub fn open_choice(&self) -> Option<usize> {
        match &self.kind {
            Kind::SingleChoice {
                choices,
                has_open_choice: true,
            }
            | Kind::MultipleChoice {
                choices,
                has_open_choice: true,
            } => choices.len().checked_sub(1),
            _ => None,
        }
    }

    pub fn lengths(&self) -> (usize, Option<usize>) {
        let (mut min, mut max) = (1, None);
        for rule in self.validation.iter().flatten() {
            match *rule {
                LengthRule::MinLength { value } => min = min.max(value),
                LengthRule::MaxLength { value } => max = Some(value.min(max.unwrap_or(value))),
            }
        }
        (min, max)
    }

    fn supported(&self, index: usize, count: usize) -> bool {
        let (min, max) = self.lengths();
        if self.question.trim().is_empty()
            || max.is_some_and(|m| m < min)
            || (self.validation.as_ref().is_some_and(|v| !v.is_empty())
                && !matches!(self.kind, Kind::Open { .. }))
        {
            return false;
        }
        let valid_target = |v: &Value| {
            v == "end"
                || v.as_u64()
                    .is_some_and(|i| i > index as u64 && i < count as u64)
        };
        let branch = &self.branching;
        let valid_branch = match branch["type"].as_str() {
            None | Some("next_question" | "end") => true,
            Some("specific_question") => valid_target(&branch["index"]),
            Some("response_based") => {
                matches!(self.kind, Kind::Rating { .. } | Kind::SingleChoice { .. })
                    && branch["responseValues"]
                        .as_object()
                        .is_some_and(|map| map.values().all(valid_target))
            }
            _ => false,
        };
        valid_branch
            && match &self.kind {
                Kind::Rating { scale, display, .. } => matches!(
                    (display.as_str(), scale),
                    ("number", 5 | 7 | 10) | ("emoji", 2 | 3 | 5)
                ),
                Kind::SingleChoice { choices, .. } | Kind::MultipleChoice { choices, .. } => {
                    (1..=100).contains(&choices.len())
                        && choices.iter().all(|s| !s.trim().is_empty())
                }
                Kind::Open { .. } => true,
                Kind::Link { link } => url::Url::parse(link).is_ok_and(|u| super::web_url(&u)),
            }
    }

    pub fn instant(&self) -> bool {
        self.skip_submit_button
            && matches!(
                self.kind,
                Kind::Rating { .. }
                    | Kind::SingleChoice {
                        has_open_choice: false,
                        ..
                    }
            )
    }

    /// Branches are validated up front. Going back uses the visited path.
    pub fn next(&self, index: usize, answer: &Value, count: usize) -> Option<usize> {
        let b = &self.branching;
        let target = match b["type"].as_str() {
            Some("end") => return None,
            Some("specific_question") => &b["index"],
            Some("response_based") if !answer.is_null() => {
                let key = match &self.kind {
                    Kind::Rating { scale, .. } => bucket(*scale, answer.as_u64()?).to_owned(),
                    Kind::SingleChoice { choices, .. } => choices
                        .iter()
                        .position(|s| s == answer)
                        .unwrap_or(choices.len() - 1)
                        .to_string(),
                    _ => return None,
                };
                &b["responseValues"][key]
            }
            _ => &Value::Null,
        };
        if target == "end" {
            return None;
        }
        let next = target.as_u64().map_or(index + 1, |v| v as usize);
        (next < count).then_some(next)
    }
}

fn bucket(scale: u8, value: u64) -> &'static str {
    match (scale, value) {
        (10, 0..=6) => "detractors",
        (10, 7..=8) => "passives",
        (10, _) => "promoters",
        (2, 1) => "positive",
        (2, _) => "negative",
        (_, n) => match n.cmp(&(u64::from(scale) / 2 + 1)) {
            std::cmp::Ordering::Less => "negative",
            std::cmp::Ordering::Equal => "neutral",
            std::cmp::Ordering::Greater => "positive",
        },
    }
}
