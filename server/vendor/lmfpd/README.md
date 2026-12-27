# lmfpd (offline Rust subset)

Pinned to `Ikaleio/dubias@567fb2bf8c381a30f5871a7311babc1530cb7492` (formerly `Ikaleio/lm-detector`), SDK 0.4.0, under the MIT license.

This subset retains upstream scoring, challenge generation, number parsing and paired-data validation. Sub2Ops owns networking, cancellation, request limits, verified downloads and resource activation; the SDK transport and remote loaders are omitted.

- `Detector::load_bytes(bank, detector)` loads verified data from byte slices.
- `Detector::analyze(outputs, strict)` scores one to three saved replies.
- `Detector::models()` and `Detector::built_at()` expose the reference metadata.
- `generate_challenges(count)` and `parse_numbers(text)` retain upstream behavior.

`src/lib.rs` and `src/data.rs` are the two files changed here, merged with upstream's changes; every other file under `src/` is upstream's byte for byte, which a server test holds against the git blob ids in `server/resources/lm-detector/manifest.json` (`algorithm`). `Cargo.toml` lists only what the offline subset uses.

The manifest pins the scoring, challenge, codec and tokenizer sources independently of SDK transport changes. A downloaded revision keeps the scoring files and SDK version upstream had at it; it is used when this SDK reads its data, and marked compatible rather than exact when those files are not the pinned ones or its SDK version is not the pinned one.

Of upstream's bank the repository keeps only the fields the scorer reads (`unified_bank.compact.json`); the detector and tokenizer data are unchanged. `scripts/sync_fingerprints.py` checks the full bank when it is downloaded and records the hashes of both, and the server build verifies the kept files against them. The conformance fixture (`tests/contracts/lm-detector/analyze.json`) compares the offline scorer with the original SDK on the paired data.

`scripts/sync_fingerprints.py` brings this directory, the manifest, the bundled data and that fixture to another upstream revision; see `docs/model-detection.md`.
