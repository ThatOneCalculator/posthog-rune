//! Only fetch images on the mounted page.
use super::form::{Form, Key};
use super::{Service, State};
use crate::Analytics;
use crate::remote::ImageLoader;
use rune::image::Image;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub(super) type Images = HashMap<Arc<str>, Option<Image>>;

pub(super) struct Loaded {
    key: Key,
    src: Arc<str>,
    image: Option<Image>,
}

impl Service {
    pub(super) fn load_images(self: &Arc<Self>, form: &mut Form, state: &mut State) {
        state.images = None;
        let Some(base) = self.endpoint.clone() else {
            return;
        };
        let mut seen = HashSet::new();
        let sources: Vec<_> = form
            .description()
            .images()
            .filter(|s| !form.images.contains_key(*s) && seen.insert(*s))
            .cloned()
            .collect();
        if sources.is_empty() {
            return;
        }
        let key = form.key();
        let count = sources.len();
        let service = Arc::downgrade(self);
        let timeout = self.timeout;
        let used = form
            .images
            .values()
            .flatten()
            .map(Image::decoded_bytes)
            .sum();
        let worker = std::thread::Builder::new()
            .name("posthog-rune-survey-images".into())
            .spawn(move || {
                let mut loader = ImageLoader::new(base, timeout, used);
                for src in sources {
                    let Some(active) = service.upgrade() else {
                        break;
                    };
                    if active
                        .lock()
                        .images
                        .is_none_or(|(current, _)| current != key)
                    {
                        break;
                    }
                    drop(active);
                    let image = loader.load(&src);
                    let Some(active) = service.upgrade() else {
                        break;
                    };
                    (active.deliver_image)(Loaded { key, src, image });
                }
            });
        // The caller holds state until the pending count has been installed.
        if worker.is_ok() {
            state.images = Some((key, count));
        } else {
            // Treat failure to start the loader like a failed request so
            // the same alt text is available on the very next render.
            for src in form.description().images().cloned().collect::<Vec<_>>() {
                form.images.entry(src).or_insert(None);
            }
        }
    }
}

impl Analytics {
    /// Whether the current page is waiting on survey images. The form
    /// remains interactive while an image is being downloaded or decoded.
    pub fn survey_images_loading(&self) -> bool {
        self.surveys
            .as_ref()
            .is_some_and(|host| host.service.lock().images.is_some())
    }

    pub(super) fn receive_survey_image(&mut self, loaded: Loaded) {
        let Some(host) = &mut self.surveys else {
            return;
        };
        let Some(form) = &mut host.form else { return };
        let mut state = host.service.lock();
        if let Some((key, count)) = state.images
            && key == loaded.key
            && key == form.key()
        {
            form.images.insert(loaded.src, loaded.image);
            state.images = (count > 1).then_some((key, count - 1));
        }
    }
}
