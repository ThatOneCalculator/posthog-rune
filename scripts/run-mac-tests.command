#!/bin/bash
# Run from Terminal or Finder. The only remote reads are build dependencies.
set -euo pipefail
umask 077
cd "$(dirname "$0")"
if [[ ! -f Cargo.toml ]]; then cd ..; fi
if [[ "$(uname -s)" != Darwin ]]; then
    echo "Run this bundle on the Mac. For Linux, see the README verification commands." >&2
    exit 2
fi

export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"
export CARGO_TARGET_DIR="$PWD/target"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
unset POSTHOG_PROJECT_TOKEN POSTHOG_HOST HOG_PERSONAL_API_KEY HOG_PROJECT_ID HOG_HOST RUST_BACKTRACE
ulimit -c 0
mkdir -p "$CARGO_TARGET_DIR"
summary="$PWD/mac-results.txt"
log="$CARGO_TARGET_DIR/mac-build.log"
: > "$log"
printf 'posthog-rune local Mac check\n' > "$summary"
stage="prerequisites"

result() {
    printf '%s\n' "$*" | tee -a "$summary"
}

finish() {
    code=$?
    if (( code != 0 )); then
        result "FAIL $stage (exit $code)"
        echo "The detailed build log is local. Check it for private paths before sharing any excerpts."
        echo "$log"
    fi
    echo "Share the short report at $summary"
}
trap finish EXIT

run_check() {
    stage="$1"
    shift
    echo "Running $stage"
    "$@" 2>&1 | tee -a "$log"
    result "PASS $stage"
}

echo "This compiles locally, triggers a deliberate abort in a child process, and checks recovery."
echo "A macOS crash notification or a synthetic panic in the log is expected."
echo "No PostHog credentials are needed. Test events go to a temporary loopback server."
for tool in rustc cargo python3 xcrun codesign; do
    if ! command -v "$tool" >/dev/null; then
        echo "Missing $tool. Install the Xcode Command Line Tools and a current stable Rust toolchain."
        exit 2
    fi
done
xcrun --find clang >/dev/null
xcrun --find dwarfdump >/dev/null
xcrun --find otool >/dev/null
result "macOS $(sw_vers -productVersion) $(uname -m)"
result "$(rustc --version)"
run_check "push subscriptions and opens" cargo test --locked --features push --test push
run_check "helper tests" cargo test --locked -p posthog-rune-crash
run_check "Rune errors and panic hook" cargo test --locked --features native-crashes --lib --test errors --test panic_hook
run_check "native crash and restart" cargo test --locked --features native-crashes --test native_crashes -- --test-threads=1
run_check "stripped releases, packaged helper and dSYMs" python3 scripts/symbols.py check --both --system-only
grep '^PASS stripped dsym ' "$log" >> "$summary"
result "PASS all local checks"
