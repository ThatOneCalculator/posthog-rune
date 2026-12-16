//! Only timestamps indexed by opaque hashes. Survey drafts never go here.
use super::definition::Survey;
use crate::stateful::{Config, Persistence};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::PathBuf;
use uuid::Uuid;

const MAX_ENTRIES: usize = 4096;

pub(super) struct History {
    file: Option<PathBuf>,
    stamps: HashMap<String, i64>,
}

fn digest(parts: &[&str]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part.as_bytes());
    }
    format!("{:x}", hash.finalize())
}

fn directory(config: &Config) -> Option<PathBuf> {
    match &config.persistence {
        Persistence::Automatic => Some(
            directories_next::BaseDirs::new()?
                .data_local_dir()
                .join("posthog"),
        ),
        Persistence::Directory(path) => std::path::absolute(path).ok(),
        _ => None,
    }
}

impl History {
    pub fn open(config: &Config) -> Self {
        let file = directory(config).map(|dir| {
            let key = digest(&[
                config.project_token.trim(),
                config.host.trim().trim_end_matches('/'),
                &config.instance_name,
            ]);
            dir.join("posthog-rune-surveys").join(format!("{key}.json"))
        });
        let stamps = file
            .as_ref()
            .and_then(|path| {
                let f = File::open(path).ok()?;
                serde_json::from_reader(f.take(512 * 1024)).ok()
            })
            .unwrap_or_default();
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
        let _ = self.persist();
    }

    fn persist(&self) -> io::Result<()> {
        let Some(path) = &self.file else {
            return Ok(());
        };
        let dir = path.parent().unwrap();
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(dir)?;
        let temp = path.with_extension(Uuid::new_v4().to_string());
        let mut options = File::options();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let bytes = serde_json::to_vec(&self.stamps)?;
        let mut f = options.open(&temp)?;
        let result = std::io::Write::write_all(&mut f, &bytes);
        drop(f);
        let result = result.and_then(|_| fs::rename(&temp, path));
        if result.is_err() {
            let _ = fs::remove_file(temp);
        }
        result
    }
}
