# Native latency release review

Review base `e1c1f471ddaef61a5e6385c277523fce5665267e`. The original artifact build used
`8d15abf64a1315ae4e017f03613c3f228aa13ef4`. The final local validation revision
was `de08071a8e165c575cc94cfdecd92462bcdba198`. The review publication adds
this report, evidence files under `docs/codex/native-latency-data/`, a static
validation correction, and the corresponding source manifest entries.

[Hosted worker baseline](../../workers/icp-poke/VALIDATION.md#accepted-nibrun-baseline-1-december-2026) ·
[Rollout and approval requirements](../operations/native-latency.md#wake-budget-and-deployment) ·
[PocketIC case results](native-latency-data/pocketic-consolidated.txt) ·
[Selected validation receipts](native-latency-data/validation-receipt.txt)

## Implementation properties

| Property | Implementation and verification |
| --- | --- |
| Financial priority | [Funding maintenance](../../canisters/event-horizon/src/funding.rs#L339) checks the persisted funding state before considering a measurement and resumes pending CMC or surplus work first. An unresolved measurement leaves ordinary funding available with a conservative fee hold. [Lost-reply and reserve recovery](../../tests/pocketic/src/ledger_self_transfer.rs#L340) verifies that funding and recovery proceed. The historical [upgrade matrix](../../tests/pocketic/src/pre_release.rs) checks pending transfers, notifications, and surplus plans. |
| Fee float and reserve | [Funding budget logic](../../canisters/event-horizon/src/funding.rs#L278) requires a bootstrapped reader and at least 2 trillion liquid cycles, skips in Reserve Protection and releases the discretionary float if the balance crosses the floor. [The fee calculation](../../canisters/event-horizon/src/latency.rs#L287) allows a positive fee of at most 10,000 e8s and retains at most 168 fees plus one e8 (1,680,001 e8s at the ceiling). [The unit bounds](../../canisters/event-horizon/src/latency.rs#L643) and [funding regression cases](../../tests/pocketic/src/lib.rs#L6636) check exact amounts. |
| Hourly attempt and recovery | [Attempt creation](../../canisters/event-horizon/src/latency.rs#L296) saves the UTC hour and pending identity before dispatch. One outstanding intent is allowed, ambiguous replies are never retried, and an unobserved intent expires after 24 hours. The [exact Wasm upgrade rehearsal](../../tests/pocketic/src/ledger_self_transfer.rs#L122) verifies pending recovery, same-hour suppression and no catch-up burst after skipped hours. The [official Ledger test](../../tests/pocketic/src/ledger_self_transfer.rs#L4) verifies one-e8 self-transfer and net fee debit. |
| Reader-first response race and page commit | [Reply handling](../../canisters/event-horizon/src/latency.rs#L332) checks that the original pending identity still exists. The [response-order test](../../canisters/event-horizon/src/latency.rs#L528) commits the observation before the reply and checks it is counted once. [Legacy page publication](../../canisters/event-horizon/src/polling.rs#L752) records measurements and advances the cursor in the same message after successful page processing. The [generic archive retry test](../../tests/pocketic/src/ledger_self_transfer.rs#L274) checks a failed page leaves both intact until retry succeeds. |
| Rolling and daily statistics | [Window and history queries](../../canisters/event-horizon/src/latency.rs#L177) include committed successes with `now - 24h < processed_at <= now`. The arithmetic mean uses the integer sum and true count. Missing, skipped or expired measurements do not add samples. Daily rows use the UTC processing day, expose a partial current day and retain 7,305 UTC days. [Unit cases](../../canisters/event-horizon/src/latency.rs#L490) cover extrema expiry, missing observations, midnight processing, leap day, full retention, and pagination. |
| Public demonstration retention | [Page recording](../../canisters/event-horizon/src/latency.rs#L352) retains the most recent 256 eligible external transfers. The bounded arrival queue evicts the oldest result, excludes self-transfers, Faucet payments and known CMC flows, and exposes the block index and timestamps. Negative cross-canister delays are unavailable. [Eviction and time tests](../../canisters/event-horizon/src/latency.rs#L584) cover these bounds. |
| Upgrade and authorisation | [Stable layout](../../canisters/event-horizon/src/state.rs#L193) adds IDs 13-15. The worker allowlist stays in [ID 12](../../canisters/event-horizon/src/state.rs#L718) and an argument-free [upgrade](../../canisters/event-horizon/src/lib.rs#L71) preserves it. The exact Wasm rehearsal verifies both test callers, pending intent and history. The historical matrix checks subscriptions, aliases, instance configuration, pricing, cursors and funding state. |
| Generic instances | [Scope selection](../../canisters/event-horizon/src/latency.rs#L188) distinguishes canonical ICP from raw ICP admission. [Polling](../../canisters/event-horizon/src/polling.rs#L920) uses the separate raw ICP admission scan for generic instances. For an instance with a notifier, the [admission gate](../../canisters/event-horizon/src/scheduler.rs#L270) uses a 60-second minimum between starts with pending work and a 300-second fallback gate without it. These are eligibility intervals. The shared timer, reserve checks and reader work determine actual start times. Without a notifier the admission scan is eligible on the ordinary poll path when the profile and reserve conditions permit it. [Throttle and recovery test](../../tests/pocketic/src/lib.rs#L8077) and the generic archive test cover these paths. |

## Resource costs and measurement interpretation

- Stable IDs 13, 14 and 15 hold the pending and rolling cell, daily map, and
  demonstration cell, respectively. The upgrade rehearsal observed total stable
  memory rise from 100,728,832 to 125,894,656 bytes after all three regions were
  used. The 24 MiB difference is allocated capacity in three 8 MiB buckets.
  The configured encoded value bounds are 2,048 bytes for ID 13, 512 bytes per
  daily value for ID 14, and 12,288 bytes for ID 15. At normal full retention
  those bounds total 3,754,496 bytes before keys and tree layout. This is a
  payload bound, rather than a measurement of occupied bytes. The retained
  window is enforced on reads and pruning occurs in bounded batches.
- A settled mock-ledger funding pass used 17,890,700 cycles with no ICP and
  24,392,430 cycles with a successful measurement attempt, a difference of
  6,501,730 cycles before page processing. A funded attempt adds one bounded
  Ledger transfer call and reuses existing balance and fee queries. A cross-run
  local comparison with 1,024 watchers and 256 unrelated transfers was within
  0.01% of the predecessor, with equal stable allocation. The frontend bundle
  grew by 11,057 bytes, the worker runtime changed by three lines, and dependency
  locks are unchanged.
- The [4,000-transfer fixture](../../workers/icp-poke/test/core.test.mjs#L119)
  produced four ledger reads, one certified wake and zero admission-discovery
  reads during a single pass. [Matching and checkpointing](../../workers/icp-poke/src/core.mjs#L245)
  are evaluated independently across passes. Repeated eligible deposits on
  successive passes can cause a poke each time. Each authorised worker may see
  the same deposit, and an unacknowledged wake can replay. The [backend wake gate](../../canisters/event-horizon/src/scheduler.rs#L296)
  coalesces intersecting requests into a pending wake and serialises poll work.
  Requests after the lane settles can trigger another scan, including checking
  the Ledger even if another worker already caught up. Reserve Protection
  stops external wake scheduling. These controls bound concurrency and pending
  state rather than the cumulative number of ingress messages or scans.
- At one qualifying 1-e8 transfer per second with the 10,000-e8 fee, a sender
  spends 0.360036 ICP per hour. One worker successfully waking once per second
  incurs approximately 22.32 billion cycles per hour in ingress reception
  and update base charges on a standard 13-node subnet, or 44.64 billion
  cycles for two workers at that rate. Payload, instructions and extra scans
  are additional. This is an illustrative scenario at the default configured
  worker interval. It provides neither a measured sustained deposit cost
  nor a ceiling. [ICP cycle costs](https://docs.internetcomputer.org/references/cycle-costs/)
- Sampling is phase-locked to opportunities in [hourly funding maintenance](../../canisters/event-horizon/src/scheduler.rs#L385),
  rather than evenly distributed across incoming transfers. Funding recovery,
  low liquidity and unavailable fees can suppress samples. A CMC top-up
  later in the same maintenance pass can accelerate the configured mode or
  re-arm the timer from the top-up callback, moving the next autonomous scan
  relative to the test. An active poll owns its rescheduling and a pending
  wake takes precedence. A slow transfer callback can shift the top-up
  later, while the worker may see the block before the callback. A sample
  therefore reflects the scheduling phase and funding conditions at that
  opportunity. It measures time to ledger page commit. Worker-only latency,
  general traffic latency and callback delivery require separate evidence.

## Validation qualifications

The original complete PocketIC runner reported 147 passes and three failures
across 150 discovered cases. All three passed on focused reruns. The three
additional historical matrix cases split into separate test processes also
passed, bringing the reconciled result to 153 of 153 current cases. The timeout
overrides below affected the local PocketIC server only. The older
historical matrix was split after connection failures under load, including
PocketIC termination around its default 600-second limit. Its four sets of
state and financial assertions were retained.

| PocketIC case | Original failure and cause | Passing rerun and changes |
| --- | --- | --- |
| `canonical_worker_pokes_follow_the_pinned_boundary_without_overlapping` | The observed cursor was 6 with an expected 5. The funded branch had a measurement transfer in addition to the CMC transfer. | Passed after counting both blocks and asserting the probe memo. The pinned-boundary, notification and no-overlap checks were retained. The focused run used the frozen candidate debug Wasm, the existing interleaving Historian fixture and a 300-second server idle timeout. The hard lifetime stayed at its 600-second default. An earlier diagnostic run with a substituted ungated fixture failed to observe the Historian gate and is excluded from the passing receipt. |
| `reviewed_production_baseline_upgrade_icp` | A `debug_state` query trapped with `heap out of bounds`. The case uses a historical debug build for seeding and inspection around production-module upgrades. The original log identifies the query but does not distinguish which inspection failed. The cause remains unconfirmed. | Passed with the exact canonical candidate Wasm in place of the locally compiled candidate, frozen mock inputs and a 1,800-second local server lifetime. The test source, assertions and historical inspector stayed unchanged. |
| `cycles_falling_after_planning_cancel_surplus_and_reclassify_later` | The test expected a zero final balance and observed 1,680,001 e8s, the intended measurement float after pending funding settled. | Passed after explicitly polling before the last funding pass, asserting one measurement transfer and asserting the exact float. The surplus cancellation and earlier balance assertions were retained. The rerun used the frozen candidate debug Wasm, frozen mock inputs and 1,800-second local server lifetime. The companion fresh-ICP reclassification test was updated for the same expected float and also passed. |

The existing landing-page Playwright harness timed out at a direct
`#open-source` fragment. Instrumentation showed an open section with its top at
1,738.515625 px, scroll position 0 and viewport height 800 px. A focused
predecessor reproduction observed the same off-screen section and scroll
position. The predecessor also passed a broader harness run, so the timeout
is intermittent in the comparison evidence.

The new latency interface passed local Chromium fixture checks for rendering,
chart gaps, keyboard copy, full-width block index lookup, absent measurements,
pagination and instance scope at desktop, mobile and landscape widths with
reduced motion. The certified frontend route and cache policy passed the
separate PocketIC serving test. Screenshots use simulated data.

[Desktop](native-latency-data/desktop-fixture.png) ·
[Mobile](native-latency-data/mobile-fixture.png) ·
[Landscape](native-latency-data/landscape-fixture.png) ·
[Browser checks](native-latency-data/latency-browser.txt)

The original local checks passed 160 Rust tests, 172 frontend tests, 76 Node
worker tests, 64 Bun worker tests and 10 worker artifact tests. Warnings-denied
Clippy, formatting, canonical context checks, Candid and Wasm export audits,
and dependency security passed. The review preflight found that the static
validator still expected the predecessor's backend hash. Its exact-value
assertion now checks the published candidate hash and passes. Hosted Behavioral Tests run
the repository and unit matrix. The PocketIC results here come from local
runs.

## Final frontend corrections

The latency page and landing-page summary independently derive the selected
backend's legacy ICP default account using SHA-224 over the Ledger domain
separator, principal bytes and 32 zero bytes, prefixed with the SDK's
big-endian CRC32 checksum. The existing SDK lock already includes the hash
implementation. The canonical reference matches
`7b9e8dd3be054f2f70d45743843d14d4dc7cdac0c0c767aceb4702d977ef0736`.
A failed verification or instance change clears the contribution address
and disables copying. Aborted requests and late responses cannot restore another
instance's address.

The two native SVG charts share a UTC date axis. The latency chart labels
actual latency values and units and distinguishes daily averages from
minimum-maximum ranges. The cadence chart places each saved daily snapshot
on its configured tier and duration, including distinct Reserve Protection and
Continuous rows. It does not interpolate exact transition times. The charts
retain gaps, partial-day rings and the accessible data table.

The existing minute summary refresh re-queries the latest history period
when the UTC day, measurement or attempt markers, or displayed cadence change.
Earlier periods keep their position and hidden pages cancel outstanding
requests. The next visible refresh re-verifies the selected instance.

Validation passed all 174 frontend unit tests and four Chromium viewport
scenarios down to 320 pixels. The browser harness exercises numeric and date
labels without overlap, daily gaps, partial-day refresh, history navigation,
canonical and generic accounts, mismatch copy suppression and full-width
block lookup. The new screenshots use simulated data. The broader
landing-page harness was interrupted after the responsive checks. Its
existing intermittent fragment-navigation qualification remains open.

The targeted PocketIC check installed the exact canonical frontend Wasm. It
verified the bytes and certification headers for `/latency`,
`/latency.html` and the versioned app bundle and stylesheet, plus the
existing CSP and cache revalidation behavior. Formatting, static validation,
the source manifest, canonical context fixtures and the dependency gate
passed. Security policy and its four documented maintenance exceptions are
unchanged. The prior complete backend and worker test results apply to the
identical backend and worker inputs. [Validation receipt](native-latency-data/validation-receipt.txt)

## Artifact equivalence

Between `8d15abf` and `de08071` the repository delta consists of
`MANIFEST.sha256` and three PocketIC test sources. The review publication
adds documentation and evidence outside the frontend asset directory and
updates an assertion in the CI-only static validator.
The Dockerfile, toolchain pin, build scripts, specification metadata input,
dependency locks, production Rust sources, frontend inputs and worker
packaging inputs are byte-for-byte identical. The Docker archive context
includes the changed documentation and tests, but the production recipe
compiles the two canister packages with locked dependencies and embeds only
`canisters/frontend/public` from the frontend. The worker package script
stages explicit runtime and installer inputs. The retained archive records
the original build revision and remains byte-for-byte unchanged. Repackaging
at the review revision would at least change the revision recorded inside
the archive.

The original strict gate reproduced both Wasms and the complete artifact
manifest in two independent uncached builds from the original artifact
revision. The final frontend correction build and its equivalence evidence
are recorded below. [Input comparison](native-latency-data/production-inputs.txt) ·
[Wasm hashes](native-latency-data/release-artifacts.sha256) ·
[Wasm build info](native-latency-data/build-info.json) ·
[Worker hashes](native-latency-data/worker-artifacts.sha256) ·
[Worker provenance](native-latency-data/worker-build.txt)

The canonical frontend correction package was produced from the clean,
manifested revision
[`220e2f820787aeffc240c44a8d44483cf9d9a727`](https://github.com/aodl/Event_Horizon/commit/220e2f820787aeffc240c44a8d44483cf9d9a727).
The evidence commit changes documentation, screenshots and the source
manifest. The production inputs remain identical to that build revision.
The backend Wasm matches the reviewed artifact byte-for-byte and the
retained candidate worker package matches its original manifest. The
frontend Wasm reflects the corrected HTML, style and bundle assets.
The canonical build metadata is byte-identical because its toolchain and
recorded lockfile, specification and script inputs are unchanged.
The [draft PR](https://github.com/aodl/Event_Horizon/pull/25) records the
final revision checks and the independent Docker-build result.

| Artifact | SHA-256 |
| --- | --- |
| Backend Wasm | `1caa1d9530a17a12379924caeaa349b02a8f510fd88368616fcc6f5fbde757fe` |
| Frontend Wasm | `6b1256f43e0cfcbe341fffa88646f379c7d52005f4cf618ee9fe7941fc42864f` |
| Retained candidate worker executable | `e75b86e5a3c2739e79c08a47317c50e7ad0770ba0c476f34c018aeb9705c1828` |
| Retained candidate worker archive | `9459c31e844801a59c78111d17adf09139605964f9dbf7e6ccae4deffe643958` |

## Operational boundary

The existing Nibrun worker remains on its previously accepted executable.
The hosted baseline concerns that executable. The two live canisters
remain on their predecessor modules. The release is for review only.
The argument-free backend upgrade and automatic expenditure require
explicit approval together. At the fee cap and 24 attempts per day, the
annual transfer fee is up to 0.876 ICP. Live wake verification, a separately
approved demonstration transfer, a full daily benchmark and reconciliation
of fees and cycles remain on the rollout checklist before frontend deployment.
