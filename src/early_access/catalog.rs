use crate::remote;
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;
use url::Url;

/// Public stages supported by PostHog's Early Access API. Drafts and
/// archived features are deliberately absent from the public catalog.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EarlyAccessStage {
    /// Register interest without turning on a feature.
    Concept,
    /// An early test with access controlled by the linked flag.
    Alpha,
    /// A wider preview with access controlled by the linked flag.
    Beta,
    /// Released features, available on explicit catalog queries only.
    GeneralAvailability,
}

impl EarlyAccessStage {
    /// The stage values used in catalog requests and enrollment events.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Concept => "concept",
            Self::Alpha => "alpha",
            Self::Beta => "beta",
            Self::GeneralAvailability => "general-availability",
        }
    }

    pub(super) const PANEL: [Self; 3] = [Self::Alpha, Self::Beta, Self::Concept];

    pub(super) fn normalize(stages: &[Self]) -> Vec<Self> {
        [
            Self::Alpha,
            Self::Beta,
            Self::Concept,
            Self::GeneralAvailability,
        ]
        .into_iter()
        .filter(|s| stages.contains(s))
        .collect()
    }
}

/// One public catalog entry. A listing alone never grants access.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EarlyAccessFeature {
    /// PostHog's feature ID, when returned by the server.
    pub id: Option<String>,
    /// The display name configured in PostHog.
    pub name: String,
    /// Plain text displayed under the name.
    #[serde(default)]
    pub description: String,
    /// The feature's current public stage.
    pub stage: EarlyAccessStage,
    /// Key used for enrollment and access checks. Some entries have no flag.
    pub flag_key: Option<String>,
    /// HTTP(S) documentation link, when configured.
    pub documentation_url: Option<String>,
    /// HTTP(S) preview image, loaded only by the native panel.
    pub image_url: Option<String>,
    /// Catalog metadata. The linked flag's runtime payload is separate.
    #[serde(default)]
    pub payload: Value,
    /// Public assignee metadata, when returned by the server.
    #[serde(default)]
    pub assignee: Option<Value>,
}

/// Snapshot of a nonblocking catalog request.
#[derive(Clone, Debug, PartialEq)]
pub enum EarlyAccessCatalog {
    /// The integration is disabled, opted out or shut down.
    Disabled,
    /// A background request is pending. Rune will redraw when it finishes.
    Loading,
    /// A successful request. An empty list is a valid result.
    Ready(Arc<[EarlyAccessFeature]>),
    /// The request or response failed. Use an explicit reload to retry.
    Failed,
}

impl EarlyAccessCatalog {
    pub(super) fn parse(value: Value, stages: &[EarlyAccessStage]) -> Self {
        #[derive(Deserialize)]
        struct Response {
            #[serde(rename = "earlyAccessFeatures")]
            entries: Vec<Value>,
        }
        let Ok(response) = serde_json::from_value::<Response>(value) else {
            return Self::Failed;
        };
        let mut items = Vec::new();
        for entry in response.entries {
            // Ignore unrequested or future stages even if a proxy returns them.
            let Some(stage) = entry["stage"].as_str() else {
                return Self::Failed;
            };
            if !stages.iter().any(|s| s.as_str() == stage) {
                continue;
            }
            let Ok(mut feature) = serde_json::from_value::<EarlyAccessFeature>(entry) else {
                return Self::Failed;
            };
            feature.flag_key = feature.flag_key.filter(|key| !key.trim().is_empty());
            for url in [&mut feature.documentation_url, &mut feature.image_url] {
                *url = url
                    .take()
                    .filter(|s| Url::parse(s).is_ok_and(|u| remote::web_url(&u)));
            }
            items.push(feature);
        }
        Self::Ready(items.into())
    }
}
