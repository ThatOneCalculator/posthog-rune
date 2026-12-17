#!/usr/bin/env python3
"""Build a portable source bundle from the current tree, including uncommitted code."""
from hashlib import sha256
from pathlib import Path
import re
from zipfile import ZIP_DEFLATED, ZipFile

root = Path(__file__).resolve().parents[1]
name = "posthog-rune-mac-check"
output = root / "target" / (name + ".zip")
output.parent.mkdir(exist_ok=True)

files = {
    "Cargo.toml", "Cargo.lock", "README.md", "docs/feature-comparison.md",
    "crates/posthog-rune-crash/Cargo.toml", "scripts/symbols.py",
    "scripts/run-mac-tests.command", "scripts/make-mac-bundle.py", "docs/mac-testing.md",
    "docs/push.md", "docs/heatmap.png", "examples/survey/surveys.json",
    ".github/workflows/native.yml",
}
# The notification tests use the desktop demo's loopback server, including
# the assets it embeds at compile time.
for directory, extensions in [
    ("tools/heatmap", {".html", ".css", ".js"}),
    ("src/surveys/assets", {".svg"}),
]:
    for path in (root / directory).iterdir():
        if path.suffix in extensions:
            files.add(path.relative_to(root).as_posix())
for directory in ["src", "examples", "tests", "crates/posthog-rune-crash/src"]:
    for path in (root / directory).rglob("*.rs"):
        files.add(path.relative_to(root).as_posix())

with ZipFile(output, "w", ZIP_DEFLATED, compresslevel=9) as archive:
    for relative in sorted(files):
        path = root / relative
        if path.is_symlink() or not path.resolve().is_relative_to(root):
            raise SystemExit(f"Refusing symlink {relative}")
        if re.search(rb"ph[cpx]_[A-Za-z0-9_-]{20,}", path.read_bytes()):
            raise SystemExit(f"Possible PostHog credential in {relative}")
        archive.write(path, f"{name}/{relative}")
    archive.write(root / "scripts/run-mac-tests.command", f"{name}/run-mac-tests.command")
    archive.write(root / "docs/mac-testing.md", f"{name}/START-HERE.md")

with ZipFile(output) as archive:
    assert archive.testzip() is None
    assert archive.getinfo(name + "/run-mac-tests.command").external_attr >> 16 & 0o111
checksum = sha256(output.read_bytes()).hexdigest()
output.with_suffix(".zip.sha256").write_text(f"{checksum}  {output.name}\n")
print(f"{checksum}  {output}")
