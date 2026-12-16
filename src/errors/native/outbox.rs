//! Private, bounded handoff from the previous helper. Only process files
//! named for the event UUID in this exact app and project namespace.
use super::{Config, Persistence, Report, Uuid, digest};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

const MAX_BYTES: u64 = 256 * 1024;
const MAX_REPORTS: usize = 8;
const MAX_AGE_MS: i64 = 7 * 24 * 60 * 60 * 1000;

pub(super) fn directory(config: &Config, explicit: Option<PathBuf>) -> io::Result<PathBuf> {
    let root = match explicit {
        Some(path) => path,
        None => match &config.persistence {
            Persistence::Directory(path) => path.clone(),
            Persistence::Automatic => directories_next::BaseDirs::new()
                .ok_or_else(|| io::Error::other("no local application data directory"))?
                .data_local_dir()
                .join("posthog"),
            _ => {
                return Err(io::Error::other(
                    "memory-only clients require a native crash directory",
                ));
            }
        },
    };
    let name = digest(&[
        config.project_token.trim(),
        config.host.trim().trim_end_matches('/'),
        &config.instance_name,
    ]);
    Ok(std::path::absolute(root)?
        .join("posthog-rune-crashes")
        .join(name))
}

pub(super) fn acquire(directory: &Path) -> io::Result<File> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(directory)?;
    for path in directory.ancestors().take(2) {
        let meta = path.symlink_metadata()?;
        if !meta.is_dir() {
            return Err(io::Error::other("expected private crash directory"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o077 != 0 {
                return Err(io::Error::other("crash directory must be private"));
            }
        }
    }
    let path = directory.join(".owner");
    if path.is_symlink() {
        return Err(io::Error::other("invalid crash lock"));
    }
    let file = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    file.try_lock().map_err(io::Error::other)?;
    posthog_rune_crash::wait_for_writer(directory)?;
    Ok(file)
}

fn files(directory: &Path) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(directory)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension().is_some_and(|e| e == "json")
                && path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .is_some_and(|id| Uuid::try_parse(id).is_ok())
        })
}

pub(super) fn purge(directory: &Path) {
    for path in files(directory) {
        let _ = fs::remove_file(path);
    }
}

pub(super) fn pending(directory: &Path, identity: &str) -> Vec<(PathBuf, Report)> {
    let mut pending = Vec::new();
    for path in files(directory) {
        let report = match read(&path, identity) {
            Ok(report) => report,
            // Leave transient filesystem errors for a subsequent launch.
            Err(err)
                if !matches!(
                    err.kind(),
                    io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
                ) =>
            {
                continue;
            }
            Err(_) => None,
        };
        if let Some(report) = report {
            pending.push((path, report));
            pending.sort_unstable_by_key(|(_, r)| std::cmp::Reverse(r.timestamp_ms));
            if pending.len() > MAX_REPORTS
                && let Some((oldest, _)) = pending.pop()
            {
                let _ = fs::remove_file(oldest);
            }
        } else {
            let _ = fs::remove_file(path);
        }
    }
    pending
}

fn read(path: &Path, identity: &str) -> io::Result<Option<Report>> {
    let meta = path.symlink_metadata()?;
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return Ok(None);
    }
    let report: Report = serde_json::from_reader(File::open(path)?.take(MAX_BYTES))?;
    let age = chrono::Utc::now()
        .timestamp_millis()
        .saturating_sub(report.timestamp_ms);
    let context = &report.context;
    if report.schema != 1
        || !(-60_000..=MAX_AGE_MS).contains(&age)
        || path.file_stem().and_then(|s| s.to_str()) != Some(&report.id)
        || context.identity_hash != identity
        || context
            .session
            .as_deref()
            .is_some_and(|s| Uuid::try_parse(s).is_err())
        || context
            .screen
            .iter()
            .chain(&context.version)
            .any(|s| s.len() > 512)
        || report.reason.is_empty()
        || report.reason.len() > 80
        || !report
            .reason
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        || report.frames.len() > posthog_rune_crash::MAX_FRAMES
        || report.frames.iter().any(|frame| {
            frame.file.contains(['/', '\\'])
                || frame.file.len() > 512
                || frame.image.as_ref().is_some_and(|image| {
                    image.debug_id.len() > 64
                        || !image
                            .debug_id
                            .bytes()
                            .all(|b| b.is_ascii_hexdigit() || b == b'-')
                        || image.code_id.as_ref().is_some_and(|id| {
                            id.len() > 256 || !id.bytes().all(|b| b.is_ascii_hexdigit())
                        })
                })
        })
    {
        return Ok(None);
    }
    Ok(Some(report))
}

#[cfg(test)]
mod tests {
    use super::*;
    use posthog_rune_crash::Context;

    fn write(dir: &Path, age: i64, identity: &str) -> PathBuf {
        let report = Report {
            schema: 1,
            id: Uuid::new_v4().to_string(),
            timestamp_ms: chrono::Utc::now().timestamp_millis() - age,
            reason: "SIGABRT".into(),
            context: Context {
                identity_hash: identity.into(),
                ..Context::default()
            },
            frames: vec![],
        };
        let path = dir.join(format!("{}.json", report.id));
        fs::write(&path, serde_json::to_vec(&report).unwrap()).unwrap();
        path
    }

    #[test]
    fn deletes_malformed_stale_misattributed_and_excess_reports_only() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let unrelated = dir.join("metadata.json");
        fs::write(&unrelated, b"unchanged").unwrap();
        let wrong = write(dir, 0, "other");
        let stale = write(dir, MAX_AGE_MS + 1, "current");
        let future = write(dir, -120_000, "current");
        let broken = write(dir, 0, "current");
        fs::write(&broken, b"{").unwrap();
        let huge = write(dir, 0, "current");
        File::create(&huge).unwrap().set_len(MAX_BYTES + 1).unwrap();
        let excess = write(dir, 120_000, "current");
        for i in 0..MAX_REPORTS {
            write(dir, 1000 * i as i64, "current");
        }
        let reports = pending(dir, "current");
        assert_eq!(reports.len(), MAX_REPORTS);
        assert_eq!(files(dir).count(), MAX_REPORTS);
        for path in [wrong, stale, future, broken, huge, excess] {
            assert!(!path.exists());
        }
        purge(dir);
        assert_eq!(files(dir).count(), 0);
        assert_eq!(fs::read(unrelated).unwrap(), b"unchanged");
    }

    #[test]
    fn storage_is_scoped_locked_and_contains_no_raw_keys() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = Config::new("phc_synthetic");
        config.persistence = Persistence::Directory(tmp.path().into());
        let dir = directory(&config, None).unwrap();
        assert!(!dir.to_string_lossy().contains("phc_synthetic"));
        let lease = acquire(&dir).unwrap();
        assert!(acquire(&dir).is_err());
        drop(lease);
        assert!(acquire(&dir).is_ok());
        config.instance_name = "another".into();
        assert_ne!(dir, directory(&config, None).unwrap());
        config.persistence = Persistence::Memory;
        assert!(directory(&config, None).is_err());
    }

    #[test]
    #[cfg(unix)]
    fn never_follows_a_report_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("reports");
        fs::create_dir(&dir).unwrap();
        let other = write(tmp.path(), 0, "current");
        let link = dir.join(other.file_name().unwrap());
        std::os::unix::fs::symlink(&other, &link).unwrap();
        assert!(pending(&dir, "current").is_empty());
        assert!(!link.exists() && other.exists());
    }
}
