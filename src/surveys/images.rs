//! Only fetch images on the mounted page. Use a separate HTTP client so
//! links to a CDN never receive the survey endpoint's token or referrer.
use super::form::{Form, Key};
use super::{Service, State, web_url};
use crate::Analytics;
use data_url::DataUrl;
use reqwest::{blocking::Client, redirect};
use rune::image::{Image, ImageCache, ImageLimits};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::sync::Arc;
use url::Url;

const MAX_BYTES: u64 = 8 * 1024 * 1024;
const CACHE_BYTES: usize = 64 * 1024 * 1024;

pub(super) type Images = HashMap<Arc<str>, Option<Image>>;

pub(super) struct Loaded {
    key: Key,
    src: Arc<str>,
    image: Option<Image>,
}

fn bytes(client: &Client, base: &Url, src: &str) -> Option<Vec<u8>> {
    if src.is_empty() {
        return None;
    }
    let url = base.join(src).ok()?;
    if url.scheme() == "data" {
        // Embedded bytes are already bounded by the definition size limit.
        let data = DataUrl::process(src).ok()?;
        if data.mime_type().type_ != "image" {
            return None;
        }
        return Some(data.decode_to_vec().ok()?.0);
    }
    if !web_url(&url) {
        return None;
    }
    let response = client.get(url).send().ok()?;
    if !response.status().is_success() || response.content_length().is_some_and(|n| n > MAX_BYTES) {
        return None;
    }
    let mut data = Vec::new();
    response.take(MAX_BYTES + 1).read_to_end(&mut data).ok()?;
    (data.len() as u64 <= MAX_BYTES).then_some(data)
}

impl Service {
    pub(super) fn load_images(self: &Arc<Self>, form: &mut Form, state: &mut State) {
        state.images = None;
        let Some(mut base) = self.endpoint.clone() else {
            return;
        };
        base.set_query(None);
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
                let client = Client::builder()
                    .timeout(timeout)
                    .referer(false)
                    .redirect(redirect::Policy::custom(|attempt| {
                        if web_url(attempt.url()) && attempt.previous().len() < 10 {
                            attempt.follow()
                        } else {
                            attempt.stop()
                        }
                    }))
                    .build()
                    .ok();
                let cache = ImageCache::new(Arc::new(|| {}));
                let mut remaining = CACHE_BYTES.saturating_sub(used);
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
                    let image = client
                        .as_ref()
                        .filter(|_| remaining > 0)
                        .and_then(|client| {
                            let data = bytes(client, &base, &src)?;
                            let limits = ImageLimits::new()
                                .with_max_alloc(CACHE_BYTES as u64)
                                .with_max_pixels(16_777_216)
                                .with_stream_animations_over(8 * 1024 * 1024);
                            let image = cache.load_scaled_with_limits(data, 1024., 2., limits);
                            image.wait().ok()?;
                            remaining = remaining.checked_sub(image.decoded_bytes())?;
                            Some(image)
                        });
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
