//! Common transport for PostHog's public, project-token endpoints.
//! All blocking I/O and image decoding runs on background workers.
use crate::stateful::Config;
use data_url::DataUrl;
use reqwest::{blocking::Client, redirect};
use rune::image::{Image, ImageCache, ImageLimits};
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;
use url::Url;

pub(crate) use crate::endpoint::{timeout, web_url};

pub(crate) fn endpoint(config: &Config, resource: &str) -> Option<Url> {
    let mut url = crate::endpoint::ingestion(config)?;
    url.path_segments_mut()
        .ok()?
        .pop_if_empty()
        .extend(["api", resource, ""]);
    url.query_pairs_mut()
        .append_pair("token", config.project_token.trim());
    Some(url)
}

pub(crate) fn fetch(url: Url, timeout: Duration) -> Option<serde_json::Value> {
    let client = Client::builder()
        .timeout(timeout)
        .redirect(redirect::Policy::none())
        .build()
        .ok()?;
    let data = read(client.get(url).send().ok()?, 4 * 1024 * 1024)?;
    serde_json::from_slice(&data).ok()
}

fn read(response: reqwest::blocking::Response, max: u64) -> Option<Vec<u8>> {
    if !response.status().is_success() || response.content_length().is_some_and(|n| n > max) {
        return None;
    }
    let mut data = Vec::new();
    response.take(max + 1).read_to_end(&mut data).ok()?;
    (data.len() as u64 <= max).then_some(data)
}

const MAX_BYTES: u64 = 8 * 1024 * 1024;
const CACHE_BYTES: usize = 64 * 1024 * 1024;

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
    read(client.get(url).send().ok()?, MAX_BYTES)
}

// A separate client keeps project credentials and referrers out of image requests.
pub(crate) struct ImageLoader {
    client: Option<Client>,
    cache: ImageCache,
    base: Url,
    remaining: usize,
}

impl ImageLoader {
    pub fn new(mut base: Url, timeout: Duration, used: usize) -> Self {
        base.set_query(None);
        base.set_fragment(None);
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
        let remaining = CACHE_BYTES.saturating_sub(used);
        Self {
            client,
            cache,
            base,
            remaining,
        }
    }

    pub fn load(&mut self, src: &str) -> Option<Image> {
        if self.remaining == 0 {
            return None;
        }
        let data = bytes(self.client.as_ref()?, &self.base, src)?;
        let limits = ImageLimits::new()
            .with_max_alloc(CACHE_BYTES as u64)
            .with_max_pixels(16_777_216)
            .with_stream_animations_over(8 * 1024 * 1024);
        let image = self.cache.load_scaled_with_limits(data, 1024., 2., limits);
        image.wait().ok()?;
        self.remaining = self.remaining.checked_sub(image.decoded_bytes())?;
        Some(image)
    }
}
