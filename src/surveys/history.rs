//! Only timestamps indexed by opaque hashes. Survey drafts never go here.
use super::definition::Survey;
use crate::local_state::{LocalState, digest};
use crate::stateful::Config;
use std::collections::HashMap;

const MAX_ENTRIES: usize = 4096;

pub(super) struct History {
    file: LocalState,
    stamps: HashMap<String, i64>,
}

impl History {
    pub fn open(config: &Config) -> Self {
        let file = LocalState::open(config, "posthog-rune-surveys");
        let stamps = file.load();
        Self { file, stamps }
    }

    fn interaction(person: &str, survey: &Survey) -> String {
        digest(&[person, &survey.id, &survey.iteration().to_string()])
    }

    pub fn eligible(&self, person: &str, survey: &Survey, now: i64) -> bool {
        if !survey.repeatable() && self.stamps.contains_key(&Self::interaction(person, survey)) {
            return false;
        }
        let days = survey.conditions["seenSurveyWaitPeriodInDays"]
            .as_f64()
            .unwrap_or(0.);
        days == 0.
            || self
                .stamps
                .get(&digest(&[person]))
                .is_none_or(|last| now.saturating_sub(*last) as f64 >= days * 86_400_000.)
    }

    pub fn record(&mut self, person: &str, survey: Option<&Survey>, now: i64) {
        let key = match survey {
            Some(survey) => Self::interaction(person, survey),
            None => digest(&[person]),
        };
        self.stamps.insert(key, now);
        if self.stamps.len() > MAX_ENTRIES {
            let mut oldest: Vec<_> = self.stamps.iter().map(|(k, v)| (*v, k.clone())).collect();
            oldest.sort_unstable();
            for (_, key) in oldest.into_iter().take(self.stamps.len() - MAX_ENTRIES) {
                self.stamps.remove(&key);
            }
        }
        // As with the client, keep this process's suppression if disk is unavailable.
        let _ = self.file.save(&self.stamps);
    }
}
