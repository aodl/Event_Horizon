# Legacy ICP request-size review (draft PR #27)

The accepted safety comparison point is `77049d00393dfc553bb6c741f78763a556d82dcd`. All experiments ran in local PocketIC. The deployed 512-block backend, frontend and workers were not changed. This is not a release artifact or approval to deploy.

## Controlled fixed-size replay

One instrumented debug Wasm was built from the accepted revision with only the experimental legacy validation ceiling set to 2,000. The existing debug recovery-limit setter selected 512, 1,024 or 2,000 for each otherwise identical fixture. The generic ICRC-3 ceiling remained 256. The [exact experiment patch](legacy-icp-adaptive-data/experiment.patch), [replay fixture](legacy-icp-adaptive-data/legacy_catch_up.rs.txt), [all 36 mock-Ledger measurements](legacy-icp-adaptive-data/replay.csv) and [official Ledger receipts](legacy-icp-adaptive-data/) permit independent reproduction. The experimental Wasm SHA-256 was `07daa0a8b719990eb69e519df1a87c011427f3043126ff60e43c40e17f31c6a5`.

The official fixture is the pinned ICP Ledger Wasm `51f4be010f23064137defacd627ffbec024c5133210c68ca3b80ab8f257101d6`, installed with a real archive callback in PocketIC. The [pinned Ledger source](https://github.com/dfinity/ic/blob/69b755062f5ef0a7d6efc9a127172b46121420c8/rs/ledger_suite/icp/src/lib.rs) permits 2,000 blocks for a canister caller but limits an ingress replicated query to 50. The [IC resource limits](https://docs.internetcomputer.org/references/resource-limits/) cap replicated replies at 2 MiB and update/timer messages at 40 billion instructions. The test used canister-to-canister calls, not the public ingress query limit.

All three sizes completed the pinned scan boundary, final block demonstration result, and matching/admission/notification assertions. Counts below are **root + archive calls**; cycles are net backend balance movement in millions for the completed local poll, including its internal work. They are not mainnet latency measurements.

| Workload | 512 calls / M cycles | 1,024 calls / M cycles | 2,000 calls / M cycles |
| --- | ---: | ---: | ---: |
| 750 live blocks | 2+0 / 163.4 | 1+0 / 156.6 | 1+0 / 156.6 |
| 1,100 live blocks | 3+0 / 232.0 | 2+0 / 225.3 | 1+0 / 218.4 |
| 1,788 live blocks | 4+0 / 360.1 | 2+0 / 346.5 | 1+0 / 340.0 |
| 2,000 live blocks | 4+0 / 397.4 | 2+0 / 384.0 | 1+0 / 377.5 |
| 1,221 blocks, archive split at 243 | 3+1 / 305.7 | 2+1 / 384.8 | 2+1 / 417.9 |
| 2,000 blocks, archive boundary at 1,024 | 4+2 / 412.2 | 2+1 / 391.9 | 2+1 / 555.2 |
| 8,192-block recovery, 3,073 archived | 17+7 / 1,715.1 | 9+4 / 1,726.2 | 5+2 / 1,669.7 |
| 1,788 blocks with 1,024 seeded subscribers, matching and admission | 4+0 / 774.9 | 2+0 / 759.7 | 1+0 / 753.0 |
| Official Ledger, 1,901 blocks, first 1,024 archived | 4+2 / 862.4 | 2+1 / 841.3 | 2+1 / 975.6 |
| Official Ledger, 2,000 live blocks | 4+0 / 864.3 | 2+0 / 850.3 | 1+0 / 843.3 |

The 1-, 234- and 500-block live mock cases each took one root call at every size and had essentially identical cycles. Sixteen full-width Faucet declarations created 4,096 relations and committed successfully at each size; their sixteen-block backlog was underfilled, so the cycle results were essentially identical. The largest encoded reply observed was 257,782 bytes in the matching mock fixture; the official full 2,000-block live reply was 204,375 bytes. These measured payloads do not establish a worst-case payload bound for all valid Ledger history.

The 2,000-block archived cases fetched live suffix blocks redundantly in the first root reply before the reader followed the archive referral and re-fetched that suffix from the authoritative cursor. The official archived case rose from 841.3 million cycles at 1,024 to 975.6 million at 2,000 with the same number of calls. In the full-live official case, 2,000 saved one call but only 0.8% of backend cycles relative to 1,024. The largest logged per-message instruction checkpoint was 335.7 million in the mock matching case at 2,000, versus 192.1 million at 1,024. These checkpoints are not complete instruction traces, but are well below the platform limit for these workloads. The 2,000-block live fixture increased observed Wasm heap allocation from about 1.64 MiB at 1,024 to about 1.97 MiB. Stable-memory high-water allocation was unchanged across the replay; it is not the amount of live scratch data.

## Selected small policy

Use 512 as the initial legacy request preference and 1,024 as the maximum. Three successful **fully used live** requests, each with more pinned backlog beyond that request, double the effective limit once. The count may span polls. An underfilled or clipped final reply, archive referral, ordinary returned transport error, or reserve pause does not promote it. The existing interrupted-attempt rule still halves the actual attempted length and delays retry by the existing one-hour recovery interval. Subsequent full successful requests restore a reduced limit in steps, including below 512. A genuine minimum-size failure keeps the existing delayed retry rather than spinning. The generic ICRC-3 limit restores by the same simple rule only up to its unchanged 256-block ceiling.

The effective limits remain in the existing stable `Recovery` cell (memory ID 16). Two tiny success counters are transient and reset conservatively on upgrade or interruption. No stable encoding, memory ID, timer, Ledger call, scheduler, public method, dependency or separate performance history was added. The per-request validation bound still uses the actual requested interval, so reduced requests do not gain a looser response check. The old notification, admission, cursor and funding semantics are unchanged.

Relative to the accepted safety revision, the backend source diff is 118 added and 6 removed lines, including 21 added lines in debug-only test hooks. The production change is confined to two size constants, successful-page accounting, and the existing recovery cell's limit update. The explicit sizing choices are the 512-block start, the 1,024-block legacy ceiling, and a three-full-page promotion threshold. The generic ceiling is unchanged. There are no new execution boundaries or external requests; a successful page below its ceiling performs a recovery-cell read and increments one transient counter, with one stable-cell write only on promotion. A later interruption still uses the existing delayed retry.

## Incremental cost against the reviewed safety baseline

The exact accepted source at `77049d0` reproduced its retained local shrunk Wasm SHA-256 `0f93b4f38322e78c5d40493ff831c050d1c5f1ac02b167dcbe7c25eecae27015`. A matching local production build of the adaptive candidate was replayed through actual scheduled `poke()` polls, including the existing supervisor. Both ran in the same PocketIC fixture and completed the same final-block evidence. The [raw scheduled-poll receipt](legacy-icp-adaptive-data/accepted-vs-adaptive.log) and [test source](legacy-icp-adaptive-data/adaptive_production_replay.rs.txt) are retained. Net backend cycles are:

| Added ordinary blocks | Accepted baseline | Adaptive candidate | Difference |
| ---: | ---: | ---: | ---: |
| 0 | 42,509,048 | 42,509,787 | +739 (+0.0017%) |
| 3 | 43,721,727 | 43,717,536 | -4,191 (-0.0096%) |
| 236 | 84,679,915 | 84,678,292 | -1,623 (-0.0019%) |
| 502 | 131,553,009 | 131,553,878 | +869 (+0.0007%) |
| 1,102 | 251,126,471 | 251,140,394 | +13,923 (+0.0055%) |

Subnet update counts and stable allocation matched for every pair. A separate [populated-registry receipt](legacy-icp-adaptive-data/registry-accepted-vs-adaptive.txt) compared 1,788 blocks, 1,024 seeded subscribers, admissions, matching and completed notifications: 764,274,397 accepted versus 764,190,513 adaptive backend cycles, with identical observed heap and stable allocation. These comparisons isolate the policy's incremental ordinary cost; the fixed-size experiment above measures the potential benefit once sustained backlog promotes 1,024. The safety supervisor's previously accepted fixed overhead is present in both scheduled-poll modules.

This stepped policy uses the controlled comparative evidence as its performance decision. It does not infer benefit from the hourly end-to-end latency benchmark or treat every successful large request as faster. Healthy near-tip polls stay at 512 until sustained full live work makes exploration useful. A previously promoted 1,024 limit can encounter a future archive split, where the local cycle result may be worse than 512. Adding a routing predictor or a runtime optimiser is not justified by the current evidence. PocketIC wall-clock time does not predict mainnet inter-subnet round trips.

## Candidate validation

The [validation record](evidence/legacy-icp-adaptive-validation.txt) gives the exact focused results, broad-matrix accounting, initial failure causes, reruns, CI run IDs and retained raw-receipt checksums. All 168 currently applicable PocketIC scenarios have a passing candidate execution: 159 of the initial 166-case broad run passed immediately, seven passed focused reruns, and the two new adaptive scenarios passed separately. Six initial failures were caused by selecting the ordinary frozen Historian where a controlled gate was required. The remaining initial failure reached its latency-upgrade pending-state assertion after the scheduled sample had already completed; an isolated rerun passed. A clean final matrix with correct per-case fixtures remains release-acceptance work.

Locked unit tests, warnings-denied Clippy, formatting, static checks, Candid validation, production export audit, dependency security and source-manifest verification passed. On the implementation revision `0bf311bebae7f1598f378fd9d2e523a439b2653a`, all three hosted workflows passed. The only correction after the first policy commit marked the two new PocketIC tests as ignored for explicit isolated execution; it changed no production source or assertion.

## Release qualifications carried forward

The accepted bounded-reader safety work and supported upgrade contract remain as documented in [reader-recovery-investigation.md](reader-recovery-investigation.md). Backend upgrades are supported by stop, confirm fully `stopped`, argument-free upgrade, start and verify. Running in-flight upgrade callback/allocator diagnostics are retained as an unsupported lifecycle limitation, not claimed fixed. Permanent Ledger failures, insufficient cycles, physical storage limits and a platform unable to execute recovery messages remain outside the autonomous liveness guarantee.

The four historical `observed_54d8b4b_*` release-package rehearsals require absent canonical release artifacts and remain final release-acceptance work. A final regression matrix and canonical reproducibility gate remain separate release-candidate requirements. This draft does not prepare canonical packages, merge or deploy.

## Later release-candidate validation

The statements above describe the accepted policy-review revision. The subsequent [release-candidate record](legacy-icp-adaptive-release.md) tracks canonical artifacts, the complete 172-case inventory, historical package rehearsals and the two-build reproducibility gate. It retains the original failures and focused reruns rather than replacing their evidence with a later passing result.
