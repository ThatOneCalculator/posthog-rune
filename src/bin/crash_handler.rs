//! Separate, local-only process packaged alongside an opted-in desktop app.
#![forbid(unsafe_code)]

fn main() -> std::io::Result<()> {
    posthog_rune_crash::serve()
}
