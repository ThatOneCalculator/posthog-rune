//! Ingestion host and HTTP policy shared by public catalogs and the OTLP exporter.
use crate::stateful::Config;
use std::time::Duration;
use url::Url;

pub(crate) fn web_url(url: &Url) -> bool {
    matches!(url.scheme(), "https" | "http")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
}

pub(crate) fn ingestion(config: &Config) -> Option<Url> {
    let host = posthog::EndpointManager::determine_server_host(config.host.trim());
    let url = Url::parse(&host).ok()?;
    if !web_url(&url) || url.query().is_some() || url.fragment().is_some() {
        return None;
    }
    Some(url)
}

pub(crate) fn timeout(config: &Config) -> Duration {
    if config.request_timeout.is_zero() {
        Duration::from_secs(10)
    } else {
        config.request_timeout.min(Duration::from_secs(60))
    }
}
