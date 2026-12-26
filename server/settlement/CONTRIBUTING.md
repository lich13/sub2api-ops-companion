# Contributing

Discuss changes that affect accounting rules before implementation. Keep fixes focused and include a regression test for the affected behavior. Use synthetic users, accounts and request data only.

## Development

Use the current stable Rust, the current Node.js LTS and the current pnpm (`rust-toolchain.toml` selects `stable`; no `packageManager` field or Corepack is used), and preserve both lockfiles. The `settlement-tools demo` command in the README provides a loopback-only environment. No production access is needed for development or tests.

```sh
cargo fmt --all -- --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
pnpm --dir frontend test
pnpm --dir frontend build
cargo build --locked -p settlement-tools
pnpm --dir frontend exec playwright install chromium
pnpm --dir frontend test:e2e
docker build -t settlement-local .
```

The PostgreSQL integration test additionally uses `TEST_POSTGRES_URL`, pointing only to a disposable test database. CI provisions this service. Test fixtures must never contain production ledgers, credentials, sessions, request bodies, email addresses or infrastructure addresses.

Playwright starts a separate Rust demo service and temporary ledger for each scenario. It uses only loopback addresses and synthetic identities, and stops each process after the test. The demo-only `--fail-delete-once` switch exercises an upstream deletion failure without making any external request. Property tests cover allocation invariants and ambiguous CSV matches; retain the generated failure seed when reporting a failure.

## Accounting invariants

- Preserve integer cents, arbitrary-precision source values and largest-remainder allocation, with user ID ascending as the tie-breaker.
- Preserve idempotency signatures, concurrency/version checks, `[start,end)` windows and pairwise netting.
- Keep `tests/golden/` byte-for-byte unchanged. Legacy SQL ledgers and synthetic session vectors in `tests/fixtures/` are immutable references; new behavior needs explicit tests rather than silent fixture replacement.
- Schema migrations may only add compatible columns, auxiliary tables or indexes. Never recalculate frozen historical amounts.

## Dependency maintenance

Dependabot checks Cargo, frontend packages, Docker images and GitHub Actions every Monday at 09:00 Asia/Taipei. Ordinary releases have a seven-day cooldown. Version-update PR limits are one for Cargo, three for the frontend, one for Docker and one for Actions. Security alerts and security-update PRs are enabled separately in the repository settings; they do not wait for the ordinary update window or cooldown. Dependabot minor and patch PRs are squash-merged automatically by the `dependabot-merge` job in `ci.yml` once the `security` and `verify` jobs pass; any PR whose update type is major, missing or from a person is left for manual review. Merged branches are deleted automatically. Version updates never propose major releases (`allow` is limited to minor and patch), so major migrations are done by hand during the monthly review below, one coherent family per commit.

Cargo version updates maintain direct and transitive dependencies within the existing manifest constraints using `lockfile-only` plus explicit minor/patch update types. Cargo's update-type rules classify changes to the leftmost nonzero version component as breaking, so `rand 0.8 -> 0.10` is excluded from ordinary updates. Keep both settings: `lockfile-only` alone can produce an inconsistent lockfile when multiple versions of a crate are present. The frontend separates React, other runtime packages and development tools. Keep `react` and `react-dom` at the same exact version, and update their type packages together. Version-update rules allow minor and patch releases for all four ecosystems; they do not suppress security fixes. The existing frozen-lockfile checks must pass before merging any dependency PR.

Once a month, review the audit and signing tools, CI service images and deferred major releases. Rust, Node.js (LTS channel only, never a Current or alpha build) and pnpm follow their stable channels locally, in CI and in Docker; the runtime image and GitHub Actions keep their digest and commit pins. If a new pnpm major changes the lockfile format, regenerate `frontend/pnpm-lock.yaml` in a separate commit before merging anything else. Apply security patches sooner. Refresh the existing lockfiles with `cargo update` and `pnpm --dir frontend update` without `--latest`, then run frozen-lockfile installation, the existing tests and the dependency checks from CI. Keep lockfile changes separate from unrelated features.

The sqlx 0.9, libsqlite3-sys 0.39, time 0.3, sha2/hmac (digest 0.11 family), rand 0.10, tower-http 0.7, toml 1, base64 0.23 and jsdom 31 migrations are done (`lucide-react` was retired in v0.14.0 in favor of inline linear SVG icons in `frontend/src/Icons.tsx`); sha2 and hmac always move together because they share the digest API (`use hmac::KeyInit` is required for `new_from_slice`). `num-bigint` stays at 0.4 until `num-rational` publishes a release that depends on 0.5: `Ratio<BigInt>` must use the same `BigInt` type, and money arithmetic must not be converted between two big-integer crates. A security fix that requires changing constraints takes priority and needs an explicit compatibility review; never silence it with a new advisory ignore.

For a failing dependency PR, read all failed checks once. Address shared security failures before retrying unrelated updates; retry infrastructure failures only when their cause has changed. Split a failing group when necessary to isolate its cause. Do not bypass checks, increase test timeouts without a reproduced cause, or repeatedly rerun unchanged failures. Close superseded or deliberately deferred proposals only after confirming their changes are accounted for; remove only bot-owned branches without additional commits.

## Pull requests

Explain the concrete problem, changed behavior, compatibility implications and relevant test results. Include a short Chinese changelog entry for user-visible changes. UI checks should identify synthetic data, viewport and theme; do not include production screenshots.

Run `gitleaks git --config .gitleaks.toml` before publishing a branch. Allowlisting is limited to exact, public synthetic fixture values. Do not add broad exclusions.

Report suspected security vulnerabilities privately through the repository's GitHub Security Advisory feature. Do not put credentials or exploit details in a public issue.
