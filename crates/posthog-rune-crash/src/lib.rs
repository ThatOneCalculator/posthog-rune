//! Transport and analysis for a single opted-in desktop process.
#![deny(unsafe_op_in_unsafe_fn)]

mod dump;
mod monitor;
mod server;
#[cfg(windows)]
mod windows;

pub use monitor::Monitor;
use serde::{Deserialize, Serialize};
pub use server::{serve, wait_for_writer};
use std::path::PathBuf;

/// The latest SDK context, passed over the private connection to the helper.
/// Never contains a token, a raw distinct ID, a panic payload or app state.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Context {
    pub identity_hash: String,
    pub session: Option<String>,
    pub screen: Option<String>,
    /// Filtered Rune window key, absent in reports from earlier builds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<String>,
    pub version: Option<String>,
    pub stacks: bool,
    pub symbols: bool,
}

/// The only part of the minidump that may be saved for later ingestion.
#[derive(Debug, Serialize, Deserialize)]
pub struct Report {
    pub schema: u8,
    pub id: String,
    pub timestamp_ms: i64,
    pub context: Context,
    pub reason: String,
    pub frames: Vec<Frame>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Frame {
    pub file: String,
    pub in_app: bool,
    pub offset: u64,
    pub image: Option<Image>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Image {
    pub base: u64,
    pub size: u64,
    pub debug_id: String,
    pub code_id: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Launch {
    directory: PathBuf,
    context: Context,
    pid: u32,
    #[serde(default)]
    main_image: Option<Image>,
}

const CONTEXT: u32 = 1;
const HELPER_ARG: &str = "--posthog-rune-monitor-v1";
pub const MAX_FRAMES: usize = 64;
