//! Per-project private JSON files for hashed, per-person UI state.
use crate::stateful::{Config, Persistence};
use serde::{Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::PathBuf;
use uuid::Uuid;

pub(crate) fn digest(parts: &[&str]) -> String {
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

pub(crate) struct LocalState(Option<PathBuf>);

impl LocalState {
    pub fn open(config: &Config, folder: &str) -> Self {
        let file = directory(config).map(|dir| {
            let key = digest(&[
                config.project_token.trim(),
                config.host.trim().trim_end_matches('/'),
                &config.instance_name,
            ]);
            dir.join(folder).join(format!("{key}.json"))
        });

        Self(file)
    }

    pub fn load<T: DeserializeOwned + Default>(&self) -> T {
        self.0
            .as_ref()
            .and_then(|path| {
                let f = File::open(path).ok()?;
                serde_json::from_reader(f.take(512 * 1024)).ok()
            })
            .unwrap_or_default()
    }

    pub fn save(&self, value: &impl Serialize) -> io::Result<()> {
        let Some(path) = &self.0 else {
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
        let bytes = serde_json::to_vec(value)?;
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
