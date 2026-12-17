# Test on macOS

Use a Mac with the Xcode Command Line Tools, Python 3 and current stable
Rust. Cargo downloads the locked dependencies on the first build. All test
traffic goes to local servers. No PostHog credentials are needed.

From the repository, `python3 scripts/make-mac-bundle.py` writes
`target/posthog-rune-mac-check.zip`. Unzip on the Mac and open Terminal in
the extracted folder.

## Push checks only

Run `cargo test --locked --features push --test push`. The tests exercise
notification responses and subscription requests with synthetic tokens.
They do not display a notification or contact APNs. Testing an actual macOS
click requires a bundled app and permission to post notifications.
See `docs/push.md` from the bundle root for setup.

## Full bundle

Run `bash scripts/run-mac-tests.command`. This also tests native crash
recovery, the packaged helper and release symbols. The crash test deliberately
aborts a child process and macOS may show a crash report.
The short report is in `mac-results.txt`. The full build log in
`target/mac-build.log` can contain local paths.
