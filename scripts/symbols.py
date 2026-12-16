#!/usr/bin/env python3
"""Check or upload symbols from one exact, unstripped Rune desktop build."""

import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import uuid

ROOT = Path(__file__).resolve().parents[1]
HELPER = "posthog-rune-crash-handler"
NATIVE = "native_crash_check"


def clean_env():
    # No upload or ingestion credentials in cargo, strip, or local checks.
    env = {k: v for k, v in os.environ.items()
           if not k.startswith(("HOG_", "POSTHOG_"))}
    env["LC_ALL"] = "C"
    return env


def run(command, env=None):
    return subprocess.run([str(c) for c in command], check=True, stdout=subprocess.PIPE,
                          env=clean_env() if env is None else env, text=True).stdout


def hog():
    if os.environ.get("HOG_BIN"):
        return [os.environ["HOG_BIN"]]
    if shutil.which("hog"):
        return ["hog"]
    if shutil.which("npx"):
        return ["npx", "--yes", "hog@1.3.2"]
    raise SystemExit("Install the PostHog CLI (hog) or Node.js with npx.")


def cli_symbols(artifact, kind, upload, release=None):
    command = hog() + ["error-tracking", "upload", "--kind", kind]
    if release:
        command.extend(["--release-name", release[0], "--release-version", release[1]])
    env = clean_env()
    if upload:
        if not os.environ.get("HOG_PROJECT_ID", "").isdigit():
            raise SystemExit("Set HOG_PROJECT_ID to the numeric target project before uploading.")
        env.update({k: v for k, v in os.environ.items() if k.startswith("HOG_")})
    else:
        command.append("--dry-run")
    data = json.loads(run(command + [artifact.resolve()], env))
    sets = data.get("symbolSets", [])
    if not sets or data.get("dryRun") != (not upload):
        raise SystemExit("No usable symbols. Keep line tables and a build ID in the upload artifact.")
    for item in sets:
        print(f"{item['kind']} {item['status']} {item['chunkId']}", flush=True)
    return {item["chunkId"].lower() for item in sets}


def native_id(artifact, kind):
    if kind == "elf":
        notes = run(["readelf", "-n", artifact])
        match = re.search(r"Build ID:\s*([a-fA-F0-9]+)", notes)
        if not match:
            raise SystemExit("ELF build ID missing. Link with -Wl,--build-id.")
        raw = bytes.fromhex(match[1])[:16].ljust(16, b"\0")
        return {str(uuid.UUID(bytes_le=raw) if sys.byteorder == "little" else uuid.UUID(bytes=raw))}
    ids = re.findall(r"UUID:\s*([a-fA-F0-9-]+)", run(["xcrun", "dwarfdump", "--uuid", artifact]))
    if not ids:
        raise SystemExit("Mach-O UUID missing.")
    return {i.lower() for i in ids}


def check_dwarf(artifact, kind):
    # A build ID survives stripping. The ID alone doesn't prove there is
    # anything to upload when the Mac check is running without the CLI.
    if kind == "elf":
        sections = run(["readelf", "-SW", artifact])
        required = [".debug_info", ".debug_line"]
    else:
        dwarf = artifact / "Contents" / "Resources" / "DWARF"
        sections = "\n".join(run(["xcrun", "otool", "-l", path])
                             for path in dwarf.glob("*") if path.is_file())
        required = ["__debug_info", "__debug_line"]
    if any(section not in sections for section in required):
        raise SystemExit(f"Missing DWARF data in {artifact.name}. Retain limited debug info.")


def check(args, kind):
    os.chdir(ROOT)
    env = clean_env()
    target = Path(env.get("CARGO_TARGET_DIR", "target")).resolve()
    if kind == "dsym":
        env["CARGO_PROFILE_RELEASE_SPLIT_DEBUGINFO"] = "packed"
    if args.send and not os.environ.get("POSTHOG_PROJECT_TOKEN", "").startswith("phc_"):
        raise SystemExit("Set POSTHOG_PROJECT_TOKEN for the matching test project.")
    examples = [] if args.native else ["symbol_check"]
    build = ["cargo", "build", "--release", "--locked", "--target-dir", str(target)]
    if args.native or args.both:
        import resource
        resource.setrlimit(resource.RLIMIT_CORE, (0, resource.getrlimit(resource.RLIMIT_CORE)[1]))
        examples.append(NATIVE)
        build.extend(["--features", "native-crashes", "--bin", HELPER])
    for example in examples:
        build.extend(["--example", example])
    subprocess.run(build, env=env, check=True)
    if env.get("CARGO_BUILD_TARGET"):
        target /= env["CARGO_BUILD_TARGET"]
    for example in examples:
        verify_build(target, example, kind, args)


def verify_build(target, example, kind, args):
    original = target / "release" / "examples" / example
    artifact = original if kind == "elf" else original.with_suffix(".dSYM")
    check_dwarf(artifact, kind)
    ids = native_id(artifact, kind)
    if not args.system_only and ids != cli_symbols(artifact, kind, False):
        raise SystemExit("The CLI planned a different build ID.")
    with tempfile.TemporaryDirectory(prefix="symbol-check-", dir=target) as directory:
        stripped = Path(directory) / original.name
        if example == NATIVE:
            shutil.copy2(target / "release" / HELPER, stripped.parent / HELPER)
        if kind == "elf":
            run(["strip", "--strip-all", "-o", stripped, original])
        else:
            run(["xcrun", "strip", "-S", "-x", "-o", stripped, original])
            # Restore the required ad-hoc signature on the throwaway arm64 copy.
            run(["codesign", "--force", "--sign", "-", stripped])
        if ids != native_id(stripped, kind):
            raise SystemExit("The stripped copy no longer matches the symbol artifact.")
        output = run([stripped])
        results = re.findall(r'Debug ID "([a-fA-F0-9-]+)", (\d+) addressed', output)
        expected = 1 if example == NATIVE else 2
        if (len(results) != expected or any(i.lower() not in ids or int(n) == 0 for i, n in results)
                or output.count('Local server received "$exception"') != expected):
            raise SystemExit(f"Expected {expected} local exceptions matching the release symbols.")
        counts = " and ".join(n for _, n in results)
        print(f"PASS stripped {kind} {example} {results[0][0]} with {counts} addressed frames")
        if args.send:
            release = ("posthog-rune-" + example.replace("_", "-"), "synthetic-" + results[0][0][:8])
            if ids != cli_symbols(artifact, kind, True, release):
                raise SystemExit("Uploaded IDs differ from the local build.")
            env = clean_env()
            env["POSTHOG_PROJECT_TOKEN"] = os.environ["POSTHOG_PROJECT_TOKEN"]
            if os.environ.get("POSTHOG_HOST"):
                env["POSTHOG_HOST"] = os.environ["POSTHOG_HOST"]
            subprocess.run([str(stripped), "--send"], env=env, check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    verify = sub.add_parser("check", help="build and run the synthetic stripped release")
    cases = verify.add_mutually_exclusive_group()
    cases.add_argument("--native", action="store_true", help="exercise only a fatal child abort and recovery")
    cases.add_argument("--both", action="store_true", help="check manual errors, recovered panics and a fatal child abort")
    mode = verify.add_mutually_exclusive_group()
    mode.add_argument("--system-only", action="store_true", help="use system tools without hog")
    mode.add_argument("--send", action="store_true", help="also upload symbols and send test events")
    upload = sub.add_parser("upload", help="plan a symbol upload for an existing release")
    upload.add_argument("artifact", type=Path, help="unstripped ELF, Mach-O file or .dSYM bundle")
    upload.add_argument("--kind", choices=["elf", "dsym"])
    upload.add_argument("--send", action="store_true", help="perform the upload after the dry run")
    args = parser.parse_args()
    kind = getattr(args, "kind", None) or {"linux": "elf", "darwin": "dsym"}.get(sys.platform)
    if not kind:
        raise SystemExit("PostHog supports ELF and Mach-O/dSYM uploads. Windows PDB uploads are unavailable.")
    if args.command == "upload":
        if not args.artifact.is_file() and not (args.artifact.is_dir() and args.artifact.suffix == ".dSYM"):
            raise SystemExit("Pass one symbol file or .dSYM bundle.")
        planned = cli_symbols(args.artifact, kind, False)
        if args.send and planned != cli_symbols(args.artifact, kind, True):
            raise SystemExit("Uploaded IDs differ from the planned upload.")
    else:
        check(args, kind)


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as error:
        raise SystemExit(f"{error.cmd[0]} failed (exit {error.returncode})") from None
