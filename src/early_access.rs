//! The public catalog is project-wide. Enrollment is per person, and is
//! independent from the effective value of the linked flag.
mod catalog;
mod view;

pub use catalog::{EarlyAccessCatalog, EarlyAccessFeature, EarlyAccessStage};

use crate::local_state::{LocalState, digest};
use crate::remote;
use crate::stateful::{Capture, CaptureOutcome, Config, PersonProfiles};
use crate::{Analytics, PostHog, PostHogState};
use rune::AppHandle;
use serde_json::json;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use url::Url;
use view::Panel;

impl<S> PostHog<S> {
    /// Enable the Early Access catalog and enrollment API. The first request
    /// happens when you call [`Analytics::get_early_access_features`] or
    /// [`Analytics::show_early_access_features`].
    pub fn early_access(mut self, enabled: bool) -> Self {
        self.options.early_access = enabled;
        self
    }
}

pub(crate) struct Host {
    endpoint: Option<Url>,
    timeout: Duration,
    can_enroll: bool,
    storage: LocalState,
    state: Mutex<State>,
    notify: Box<dyn Fn(bool) + Send + Sync>,
}

#[derive(Default)]
struct State {
    generation: u64,
    closed: bool,
    // At most 15 nonempty stage combinations. Keep request order so a
    // newer name or stage wins even if an older request finishes later.
    catalogs: Vec<(Vec<EarlyAccessStage>, EarlyAccessCatalog)>,
    selections: Vec<(String, bool)>,
    panel: Option<Panel>,
}

impl State {
    fn cached(&self, stages: &[EarlyAccessStage]) -> Option<&EarlyAccessCatalog> {
        self.catalogs
            .iter()
            .find(|(filter, _)| filter == stages)
            .map(|(_, catalog)| catalog)
    }

    fn remember(&mut self, person: &str, key: &str, enrolled: bool) {
        // Keep the file below LocalState's read limit even on shared devices.
        // Store only hashed (person, flag key) pairs, most recent first.
        let hash = digest(&[person, key]);
        self.selections.retain(|(id, _)| id != &hash);
        self.selections.insert(0, (hash, enrolled));
        self.selections.truncate(4096);
    }
}

impl Host {
    pub fn new<S: PostHogState>(config: &Config, handle: AppHandle<S>) -> Arc<Self> {
        let storage = LocalState::open(config, "posthog-rune-early-access");
        Arc::new(Self {
            endpoint: remote::endpoint(config, "early_access_features"),
            timeout: remote::timeout(config),
            can_enroll: config.person_profiles != PersonProfiles::Never,
            state: Mutex::new(State {
                selections: storage.load(),
                ..State::default()
            }),
            storage,
            notify: Box::new(move |changed| {
                handle.update(move |s, tx| {
                    if changed {
                        s.on_early_access_changed(tx);
                    }
                });
            }),
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn fetch(&self, stages: &[EarlyAccessStage]) -> EarlyAccessCatalog {
        let Some(mut url) = self.endpoint.clone() else {
            return EarlyAccessCatalog::Failed;
        };
        for stage in stages {
            url.query_pairs_mut().append_pair("stage", stage.as_str());
        }
        match remote::fetch(url, self.timeout) {
            Some(body) => EarlyAccessCatalog::parse(body, stages),
            None => EarlyAccessCatalog::Failed,
        }
    }

    fn request(
        self: &Arc<Self>,
        stages: Vec<EarlyAccessStage>,
        reload: bool,
    ) -> EarlyAccessCatalog {
        use EarlyAccessCatalog::*;
        let mut state = self.lock();
        if state.closed {
            return Disabled;
        }
        if stages.is_empty() {
            return Ready(Arc::from([]));
        }
        if let Some(previous) = state.cached(&stages)
            && (!reload || matches!(previous, Loading))
        {
            return previous.clone();
        }
        let generation = state.generation;
        let weak = Arc::downgrade(self);
        let filter = stages.clone();
        let worker = std::thread::Builder::new()
            .name("posthog-rune-early-access".into())
            .spawn(move || {
                let Some(host) = weak.upgrade() else { return };
                if host.lock().generation != generation {
                    return;
                }
                let catalog = host.fetch(&filter);
                let mut state = host.lock();
                if state.generation != generation {
                    return;
                }
                let Some((_, result)) = state.catalogs.iter_mut().find(|(f, _)| f == &filter)
                else {
                    return;
                };
                *result = catalog;
                if filter == EarlyAccessStage::PANEL {
                    host.load_images(&mut state);
                }
                drop(state);
                (host.notify)(true);
            });
        let status = if worker.is_ok() { Loading } else { Failed };
        state.catalogs.retain(|(f, _)| f != &stages);
        state.catalogs.push((stages, status.clone()));
        status
    }
}

impl Analytics {
    /// Request alpha, beta and concept entries, returning the current snapshot.
    /// Repeated calls reuse the same in-flight request or cached result. On
    /// completion Rune redraws and calls [`PostHogState::on_early_access_changed`].
    pub fn get_early_access_features(&self) -> EarlyAccessCatalog {
        self.load_early_access_features(&EarlyAccessStage::PANEL, false)
    }

    /// Reload the default catalog, e.g. to retry a failed request.
    pub fn reload_early_access_features(&self) -> EarlyAccessCatalog {
        self.load_early_access_features(&EarlyAccessStage::PANEL, true)
    }

    /// Request a custom set of stages. Order and duplicates do not affect
    /// caching. An empty set returns an empty result without a network call.
    pub fn load_early_access_features(
        &self,
        stages: &[EarlyAccessStage],
        force_reload: bool,
    ) -> EarlyAccessCatalog {
        match &self.early_access {
            Some(host) if !self.is_opt_out() => {
                host.request(EarlyAccessStage::normalize(stages), force_reload)
            }
            _ => EarlyAccessCatalog::Disabled,
        }
    }

    /// The last locally accepted choice for this person and flag key. This
    /// includes interest in concepts. Use [`Self::flag`] to gate the actual
    /// feature. `None` means no local choice is available.
    pub fn early_access_feature_enrollment(&self, key: &str) -> Option<bool> {
        let host = self.early_access.as_ref()?;
        if self.is_opt_out() || !host.can_enroll {
            return None;
        }
        let person = self.get_distinct_id();
        let state = host.lock();
        if state.closed {
            return None;
        }
        let hash = digest(&[&person, key]);
        state
            .selections
            .iter()
            .find(|(id, _)| id == &hash)
            .map(|(_, value)| *value)
    }

    /// Send PostHog's `$feature_enrollment_update` with a person-property
    /// update. Loading the catalog first also supplies the name and stage.
    /// An accepted event updates the local choice and requests fresh flag
    /// evaluation. It is neither a server acknowledgment nor a grant of access.
    /// Requires person profiles, including for anonymous opt-ins.
    pub fn update_early_access_feature_enrollment(
        &self,
        key: &str,
        enrolled: bool,
    ) -> CaptureOutcome {
        let Some(host) = &self.early_access else {
            return CaptureOutcome::Disabled;
        };
        let state = host.lock();
        if state.closed {
            return CaptureOutcome::Closed;
        }
        if self.is_opt_out() {
            return CaptureOutcome::OptedOut;
        }
        if !host.can_enroll {
            return CaptureOutcome::Disabled;
        }
        if key.trim().is_empty() {
            return CaptureOutcome::Invalid;
        }
        let person = self.get_distinct_id();
        let property = format!("$feature_enrollment/{key}");
        let mut event = Capture::new("$feature_enrollment_update");
        event
            .options
            .insert("process_person_profile".into(), true.into());
        event
            .properties
            .insert("$set".into(), json!({ (&property): enrolled }));
        event.properties.insert("$feature_flag".into(), key.into());
        event
            .properties
            .insert("$feature_enrollment".into(), enrolled.into());
        let generation = state.generation;
        if let Some(feature) = state.catalogs.iter().rev().find_map(|(_, catalog)| {
            let EarlyAccessCatalog::Ready(items) = catalog else {
                return None;
            };
            items.iter().find(|f| f.flag_key.as_deref() == Some(key))
        }) {
            if feature.stage == EarlyAccessStage::GeneralAvailability {
                return CaptureOutcome::Invalid;
            }
            event.properties.insert(
                "$early_access_feature_name".into(),
                feature.name.clone().into(),
            );
            event.properties.insert(
                "$feature_enrollment_stage".into(),
                feature.stage.as_str().into(),
            );
        }
        // Never hold a host lock while running user-defined SDK hooks.
        drop(state);
        let result = self.client.capture(event);
        if matches!(result, CaptureOutcome::Accepted { .. })
            && !self.is_opt_out()
            && self.get_distinct_id() == person
        {
            let mut state = host.lock();
            if state.generation == generation {
                state.remember(&person, key, enrolled);
                let _ = host.storage.save(&state.selections);
                drop(state);
                self.client
                    .set_person_properties_for_flags([(property, enrolled.into())].into(), true);
                (host.notify)(true);
            }
        }
        result
    }

    pub(crate) fn clear_early_access(&self, close: bool) {
        let Some(host) = &self.early_access else {
            return;
        };
        let mut state = host.lock();
        state.generation = state.generation.wrapping_add(1);
        state.closed |= close;
        state.catalogs.clear();
        let redraw = state.panel.take().is_some();
        drop(state);
        if redraw && !close {
            (host.notify)(false);
        }
    }
}
