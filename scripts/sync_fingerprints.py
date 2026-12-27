#!/usr/bin/env python3
"""Bring the vendored LM Detector SDK and the bank built into the server to an
upstream revision.

usage: sync_fingerprints.py [--rev <sha>] [--clone <dir>] [--merged] [--tokenizer-ported]

--rev               the upstream commit to pin, all 40 digits; upstream's main by default
--clone             a clone of upstream to read from, in place of one fetched for the run
--merged            lib.rs and data.rs are taken as they are (after resolving a conflict)
--tokenizer-ported  tokenizer.rs was brought to upstream's changed sources by hand

Needs git and cargo, and nothing beyond the standard library. It changes
files in this repository and commits nothing; see docs/model-detection.md.
"""
import argparse
import hashlib
import json
import os
import pathlib
import re
import subprocess
import sys
import tempfile

REPOSITORY = "Ikaleio/dubias"
UPSTREAM = f"https://github.com/{REPOSITORY}"
ROOT = pathlib.Path(__file__).resolve().parent.parent
VENDOR = ROOT / "server/vendor/lmfpd"
RESOURCES = ROOT / "server/resources/lm-detector"
CONTRACTS = ROOT / "tests/contracts/lm-detector"
FIXTURE = CONTRACTS / "analyze.json"
LICENSES = [VENDOR / "LICENSE", RESOURCES / "LICENSE.txt"]
SDK = "sdk/rust/src/"
# The SDK's files this build has its own of, merged from upstream's by this
# script or by hand, and the transport it leaves out.
GLUE = ("data.rs", "lib.rs")
TRANSPORT = ("request.rs", "sample.rs")
# Upstream's data files and what the loader in lm_detector.rs reads of each at most.
DATA = {
    "unified_bank.json": 64 * 1024 * 1024,
    "shared_detector.bin": 32 * 1024 * 1024,
    "tokenizer_bank.json": 2 * 1024 * 1024,
}

# What of upstream's bank the SDK reads, in the order of `CompactBank` in
# lm_detector.rs, whose bytes these are: a server test holds them to it.
COMPACT_BANK = "unified_bank.compact.json"
COMPACT_MODEL = ("id", "display_name", "family", "family_name", "response_count")


def compact(bank):
    """What is kept of upstream's bank in place of the file, which is far larger."""
    models = [{field: model[field] for field in COMPACT_MODEL} for model in bank["models"]]
    return json.dumps(
        {"built_at": bank["built_at"], "models": models}, ensure_ascii=False, separators=(",", ":")
    ).encode()


def scored(path):
    """Whether a file of upstream's decides how a reply is scored: `scored`
    in lm_detector.rs, which compares what this pins with what upstream has."""
    if path.startswith(SDK):
        return path[len(SDK):] not in GLUE + TRANSPORT + ("error.rs",)
    return path.startswith("shared/tokenizer-") and path.endswith(".ts")


def run(*command, cwd=None, expect=(0,)):
    done = subprocess.run(
        command,
        cwd=cwd,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        env={**os.environ, "GIT_TERMINAL_PROMPT": "0"},
    )
    if done.returncode not in expect:
        sys.exit(f"{' '.join(map(str, command))}: {done.stderr.decode(errors='replace').strip()}")
    return done


def package_version(manifest):
    package = manifest.split("[package]", 1)[1].split("\n[", 1)[0]
    return re.search(r'^version = "([0-9A-Za-z.+-]+)"$', package, re.M).group(1)


def dependencies(manifest):
    table = manifest.split("[dependencies]", 1)[1].split("\n[", 1)[0]
    return {line.split("=", 1)[0].strip(): line.strip() for line in table.splitlines() if "=" in line}


def identity(raw):
    """What the manifest records of a file of upstream's."""
    return {
        "sha256": hashlib.sha256(raw).hexdigest(),
        "git_blob": hashlib.sha1(b"blob %d\0" % len(raw) + raw).hexdigest(),
        "bytes": len(raw),
    }


parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
parser.add_argument("--rev")
parser.add_argument("--clone", type=pathlib.Path)
parser.add_argument("--merged", action="store_true")
parser.add_argument("--tokenizer-ported", action="store_true")
args = parser.parse_args()

manifest = json.loads((RESOURCES / "manifest.json").read_text(encoding="utf-8"))
old = manifest["revision"]
old_sdk = package_version((VENDOR / "Cargo.toml").read_text(encoding="utf-8"))
new = args.rev or run("git", "ls-remote", UPSTREAM, "refs/heads/main").stdout.decode().split("\t")[0]
if not re.fullmatch(r"[0-9a-f]{40}", new):
    sys.exit(f"not a full commit id: {new!r}")

temporary = None if args.clone else tempfile.TemporaryDirectory()
clone = args.clone or pathlib.Path(temporary.name)
if not args.clone:
    # Two commits and their trees; a file is fetched when it is read.
    run("git", "init", "--quiet", cwd=clone)
    run("git", "remote", "add", "origin", UPSTREAM, cwd=clone)
    run("git", "fetch", "--quiet", "--depth", "1", "--filter=blob:none", "origin", *{new, old}, cwd=clone)
for commit in {new, old}:
    if run("git", "cat-file", "-e", commit + "^{commit}", cwd=clone, expect=(0, 1, 128)).returncode:
        run("git", "fetch", "--quiet", UPSTREAM, commit, cwd=clone)


def read(revision, path):
    return run("git", "cat-file", "blob", f"{revision}:{path}", cwd=clone).stdout


def listing(revision):
    """Upstream's SDK and shared sources at a revision: path to git blob id."""
    tree = run("git", "ls-tree", "-r", revision, "--", SDK.rstrip("/"), "shared", cwd=clone).stdout.decode()
    return {path: entry.split()[2] for entry, path in (line.split("\t", 1) for line in tree.splitlines())}


def vendored(path):
    """Where a file of upstream's SDK is kept here as it is, if it is."""
    name = path[len(SDK):]
    return VENDOR / "src" / name if path.startswith(SDK) and name not in GLUE + TRANSPORT else None


files, previous = listing(new), listing(old)
algorithm = {path: sha for path, sha in sorted(files.items()) if scored(path)}

# The tokenizer is a port, not a copy: a change upstream has to be carried
# to tokenizer.rs by hand before its sources can be pinned.
ported = [
    path
    for path in sorted(set(algorithm) | set(manifest["algorithm"]))
    if path.startswith("shared/") and algorithm.get(path) != manifest["algorithm"].get(path)
]
if ported and not args.tokenizer_ported:
    sys.exit(
        f"upstream's tokenizer sources changed since {old[:7]}:\n  " + "\n  ".join(ported)
        + "\nport the change to server/src/tokenizer.rs and its fixture"
        + " (tests/contracts/lm-detector/tokenizer.json), then run again with --tokenizer-ported"
    )

# Every file to be written, by its path: nothing is until all of it is known.
output = {}

# The two files this build changed are merged over what upstream changed
# since the revision they were last merged from.
conflicts = []
for name in GLUE:
    ours = VENDOR / "src" / name
    if args.merged:
        if b"<<<<<<<" in ours.read_bytes():
            sys.exit(f"{ours.relative_to(ROOT)} still has conflict markers")
        continue
    with tempfile.TemporaryDirectory() as scratch:
        base, theirs = pathlib.Path(scratch, "base"), pathlib.Path(scratch, "theirs")
        base.write_bytes(read(old, SDK + name))
        theirs.write_bytes(read(new, SDK + name))
        merge = run(
            "git", "merge-file", "-p", "-L", "sub2ops", "-L", old[:7], "-L", new[:7], ours, base, theirs,
            expect=range(128),
        )
    output[ours] = merge.stdout
    if merge.returncode:
        conflicts.append(ours)
if conflicts:
    # Both are written as merged, so that --merged finds upstream's changes
    # in the one that had no conflict too.
    for path, content in output.items():
        path.write_bytes(content)
    sys.exit(
        "conflicts in:\n  "
        + "\n  ".join(str(path.relative_to(ROOT)) for path in conflicts)
        + "\nresolve the markers, then run again with --merged; of this repository only "
        + " and ".join(GLUE) + " were changed"
    )

# Everything else of the SDK is upstream's, byte for byte. What upstream had
# at the last pin and has no more is deleted; a file here that upstream has
# at neither revision is not this script's to delete, and is said to be kept.
for path in files:
    if vendored(path):
        output[vendored(path)] = read(new, path)
gone = [vendored(path) for path in sorted(set(previous) - set(files)) if vendored(path) and vendored(path).is_file()]
kept = [
    path
    for path in sorted((VENDOR / "src").rglob("*"))
    if path.is_file() and SDK + path.relative_to(VENDOR / "src").as_posix() not in {**previous, **files}
]

# The data as upstream has it, but for the bank, of which only what the SDK
# reads is kept: the manifest records both, and the build checks the files
# against it. This is the last check of upstream's own bank.
data = {name: read(new, f"data/{name}") for name in DATA}
identities = {f"data/{name}": identity(raw) for name, raw in data.items()}
for name, limit in DATA.items():
    if len(data[name]) > limit:
        sys.exit(f"upstream's {name} is {len(data[name])} bytes, over the loader's {limit}")
    listed = run("git", "rev-parse", f"{new}:data/{name}", cwd=clone).stdout.decode().strip()
    if identities[f"data/{name}"]["git_blob"] != listed:
        sys.exit(f"{name} is not the file upstream's tree lists")
bank = json.loads(data["unified_bank.json"])
compact_bank = compact(bank)
output[RESOURCES / COMPACT_BANK] = compact_bank
for name in ("shared_detector.bin", "tokenizer_bank.json"):
    output[RESOURCES / name] = data[name]
models = bank["models"]
if not 0 < len(models) <= 256:
    sys.exit(f"upstream's bank lists {len(models)} models, which the loader refuses")
upstream_cargo = read(new, "sdk/rust/Cargo.toml").decode()
sdk = package_version(upstream_cargo)
license = read(new, "LICENSE")
identities["data/unified_bank.json"]["compact_sha256"] = hashlib.sha256(compact_bank).hexdigest()
output[RESOURCES / "manifest.json"] = (
    json.dumps(
        {
            "repository": REPOSITORY,
            "revision": new,
            "sdk": sdk,
            "analyzer_version": f"lmfpd-{sdk}",
            "algorithm": algorithm,
            "built_at": bank["built_at"],
            "models": [{"id": model["id"], "name": model["display_name"]} for model in models],
            "files": {"LICENSE": identity(license), **identities},
        },
        ensure_ascii=False,
        indent=2,
    )
    + "\n"
).encode()

# Upstream's own expectations of its SDK on this very data, as it has them.
fixture = read(new, "sdk/conformance/analyze.json")
if json.loads(fixture)["data"]["built_at"] != bank["built_at"]:
    sys.exit("upstream's conformance cases are for another build of its data")
output[FIXTURE] = fixture

# What names the pin: the package and the notes beside it and the fixture.
cargo = (VENDOR / "Cargo.toml").read_text(encoding="utf-8")
output[VENDOR / "Cargo.toml"] = re.sub(r'^version = ".*"$', f'version = "{sdk}"', cargo, count=1, flags=re.M).encode()
for path in (VENDOR / "UPSTREAM", VENDOR / "README.md", CONTRACTS / "README.md"):
    text = path.read_text(encoding="utf-8")
    output[path] = text.replace(old, new).replace(f"SDK {old_sdk}", f"SDK {sdk}").encode()
for path in LICENSES:
    output[path] = license

for path, content in output.items():
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(content)
for path in gone:
    path.unlink()
# Cargo works the package's new version into the lock file.
run("cargo", "metadata", "--format-version", "1", "--manifest-path", ROOT / "server/Cargo.toml")

before, after = dependencies(read(old, "sdk/rust/Cargo.toml").decode()), dependencies(upstream_cargo)
changed = run(
    "git", "status", "--porcelain", "--untracked-files=all", "--",
    VENDOR, RESOURCES, CONTRACTS, ROOT / "server/Cargo.lock",
    cwd=ROOT,
).stdout.decode()
print(f"revision  {old} -> {new}")
print(f"SDK       {old_sdk} -> {sdk}")
print(f"models    {len(manifest['models'])} -> {len(models)}, built {bank['built_at']}")
print("data      " + ", ".join(f"{name} {len(raw)} bytes" for name, raw in data.items()))
merged = [model["display_name"] for model in models if "/" in model["display_name"]]
print("merged classes: " + (", ".join(merged) or "none"))
for name in sorted(set(before) | set(after)):
    if before.get(name) != after.get(name):
        # The vendored package keeps its own list, without the transport's.
        print(f"upstream dependency: {before.get(name, '(none)')} -> {after.get(name, '(none)')}")
print("changed files:\n" + (changed.rstrip("\n") or "  (none)"))
if kept:
    print("kept, upstream's at neither revision:\n" + "\n".join(f"  {path.relative_to(ROOT)}" for path in kept))
if new != old:
    print(f"next: add {old} to PREVIOUS_BUNDLED_REVISIONS in server/src/lm_detector.rs")
print("next: python scripts/server_test.py --lib --filter lm_detector")
