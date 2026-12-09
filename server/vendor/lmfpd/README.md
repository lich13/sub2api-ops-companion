# lmfpd (offline Rust subset)

Pinned to `Ikaleio/dubias@c111a9137e411293d4e1e34f75f2a73fb5c61896` (formerly `Ikaleio/lm-detector`), SDK 0.2.2, under the MIT license. Source checksums are recorded in the server resource manifest.

This vendored subset retains upstream scoring, challenge generation, number parsing and paired-data validation. At `c111a9137e411293d4e1e34f75f2a73fb5c61896`, `features.rs` and `analysis.rs` truncate parsed sequences to `requested_numbers` inside `score_parsed` before sequence gating and ranking (matching enrollment truncation in both strict and relaxed modes), while packed `$f32` reference rows are stored contiguously as `f32` and promoted to `f64` per multiply for bit-identical scoring with lower resident memory. Local formatting is applied after recording the upstream raw blob checksum in the resource manifest.

Sub2Ops owns all networking, cancellation, request limits, verified downloads and resource activation. The SDK's network loaders and live sampling modules are deliberately omitted.

- `Detector::load_bytes(bank, detector)` loads verified data from byte slices.
- `Detector::load_dir(path)` loads a local paired bank and detector.
- `Detector::analyze(outputs, strict)` scores one to three saved replies.
- `Detector::models()` and `Detector::built_at()` expose the reference metadata.
- `generate_challenges(count)` and `parse_numbers(text)` retain upstream behavior.

The server build verifies the full source resources and embeds only the bank fields used by the scorer, together with the unchanged detector and tokenizer data. Full-bank and compact-bank scoring are tested against the pinned official TypeScript implementation with the upstream relative tolerance of 1e-9. Reports retain the full upstream files' identity and hashes.

Maintenance: the resource manifest's `analyzer_version` (`lmfpd-<SDK version>`) is stamped into every downloaded revision, and at startup a cached revision stamped differently is replaced by the bundled one. If upstream changes SDK source files without raising the SDK version, change `analyzer_version` in `server/resources/lm-detector/manifest.json` by hand when syncing the bundled bank (for example by appending the short revision), so caches verified against the previous sources are not kept.
