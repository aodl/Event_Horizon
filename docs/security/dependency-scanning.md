# Dependency scanning

The canonical dependency-security gate is:

```bash
./tools/scripts/security-scan
```

It requires `cargo-audit`, `cargo-deny`, npm, and `osv-scanner`, then runs:

```bash
cargo audit
cargo deny check advisories licenses bans sources
npm audit --omit=dev
osv-scanner scan -L Cargo.lock -L package-lock.json
```

`deny.toml` enforces the repository's advisory, license, duplicate-version,
wildcard, and source policies. `osv-scanner.toml` carries the matching documented
advisory filters. Four longstanding exceptions are limited to identified
transitive packages in PocketIC test tooling, Candid build/proc-macro support, or
the certified informational frontend. Their reasons are recorded beside each
advisory. They are not generic vulnerability classifications and must be
re-reviewed when dependency paths change.

The gate scans both locked Rust and npm dependency sets. It does not build or deploy canisters, mutate mainnet state, or replace the separate behavioural and reproducibility gates.

## RUSTSEC-2026-0592 resolution

The Dependency Security run for `5183bcfa0da4698f42ec4494d44da6e6fcf7568f`
failed on `url` 2.5.8. The advisory lists 2.5.9 as the first patched release.
See the [RustSec advisory](https://rustsec.org/advisories/RUSTSEC-2026-0592.html)
and the [failed workflow run](https://github.com/aodl/Event_Horizon/actions/runs/45694511763).

`cargo update -p url --precise 2.5.9` updated `url` from 2.5.8 to 2.5.9 and
`form_urlencoded` from 1.2.2 to 1.2.3. The patched `url` requires
`form_urlencoded` ^1.2.3. Cargo updated the two associated checksums.

Both `event-horizon-pocketic` and `event-horizon-cadence-calibration` reach
`url` via `pocket-ic` 15.0.0 and `reqwest` 0.12.28. Reqwest also reaches
`form_urlencoded` through `serde_urlencoded` 0.7.1. The locked
`wasm32-unknown-unknown` normal and build dependency trees match before and
after the update for both production canisters and exclude both updated crates.

### Validation

The standard security gate passed. Cargo audit reported the four existing
unmaintained-crate warnings. Cargo deny passed its advisory, license, ban, and
source checks. npm audit reported zero vulnerabilities, and OSV Scanner found
no issues after applying the four existing maintenance-only filters.

The full `test_all` run passed 153 locked Rust workspace tests, 168 frontend
tests, and all 146 PocketIC scenarios with zero failures. Formatting, strict
locked workspace Clippy, repository static checks, canonical context checks,
and source-manifest verification passed.

`./tools/scripts/docker-build` built the clean, manifested revision
`c9695ba8091dbbda43e09e1c1e74d274a9df2554`. Both export audits and the
artifact manifest passed. The Wasms matched the prior canonical release
byte-for-byte.

| Canonical artifact | SHA-256 |
| --- | --- |
| `event_horizon.wasm` | `b861ad08971a2539eb244a8d22a93ae2d527fcefe2c192f88bea6c00f715e9ec` |
| `event_horizon_frontend.wasm` | `9314cd6707c18bd6ae506ba5fb964049ba36667aa5c2ef842904c76fa75be1d8` |

The dependency-fix push passed
[Dependency Security](https://github.com/aodl/Event_Horizon/actions/runs/46493120117)
and [Behavioral Tests](https://github.com/aodl/Event_Horizon/actions/runs/46493120435).

## Retired block-buffer applicability resolution

On 2026-10-30 GitHub merged
[advisory-database PR #10755](https://github.com/github/advisory-database/pull/10755),
and OSV propagated GHSA-qwgh-2vcv-g2f7 with the corrected affected interval
`>=0.11.0,<0.12.1`. The repository locks `block-buffer` 0.10.4, so the standard
OSV scan now classifies it as outside the affected range without a local filter.
The temporary GHSA entry and its exact-lockfile guard were therefore removed.

The historical decision remains documented in the
[retired exception record](../codex/block-buffer-not-affected-exception-proposal.md),
[source review](../codex/block-buffer-advisory-correction-request.md), and
[investigation](../codex/block-buffer-osv-investigation.md). Those records explain
the separate-cursor implementation, exact reviewed archive identity, production
dependency paths, and limits of the native caught-panic probe. They are evidence
for the earlier policy decision, not active scanner configuration.
