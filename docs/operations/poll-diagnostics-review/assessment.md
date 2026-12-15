# Event Horizon poll diagnostics assessment

The exact tested and built source is
`6b9f28436ce6cf9a2ba44d3622112b73058f2749`. Its parent is the head of the
Nano trial branch at review preparation,
`f8404f56cc89553be164db22dbdf3c13a64a5558`. The PR adds a separate
documentation and evidence commit above the tested source. Build and use the
retained archive from the exact source revision because the handoff script
checks the checkout against the build receipt.

## Design and interpretation

The reader records to two heap rings with 32 poll summaries and 32 probe
correlations. An active slot records timer dispatch, child start and end, root
and archive requests and decoded block counts, completed pages, committed
blocks and cursors, continuation counts and last yield/resume, recovery and
sampled instructions. A probe retains the covering request, previous decoded
same-stream Ledger view, applicable last archive response, and its existing
commit time. Same-stream chain length is an exclusive upper bound on the
Ledger's block indices. A covering request can start before a probe is
included. The new query only reads bounded previously collected data and
checks live controller membership and non-replicated execution before making
its snapshot. Its endpoint and reply types are the only public interface
addition. There are no new timers, IC messages, continuation points, or stable
memory reads or writes in the diagnostics module.

Timer deadline to dispatch and cross-message IC time intervals can describe
observed scheduling. A request interval includes remote execution, transport
and callback scheduling together. A Ledger timestamp compared with backend IC
time crosses clock domains. Same-execution timestamps have no elapsed-time
meaning. Subtracting the entire request interval from a measurement can
subtract time before the transfer was in that request's Ledger view. The
remote snapshot time and the division of a residual across queues and
execution remain unobserved. Instruction counts measure work. They do not
measure elapsed execution time. No diagnostics exist for pre-install samples.
The detailed interpretation, controller-only use, residual query contention,
and SNS-only accessibility limitation are in `docs/operations/poll-diagnostics.md`.

## Review criteria

The [retention test](../../../tests/pocketic/src/poll_diagnostics.rs) checks
the block index, the covering root's returned block count, the prior root's
exclusive chain length, the observed cursor and the instruction sample. It
fills both rings to 32 entries, then runs 33 empty polls and asserts that the
last measured probe is still present. This last assertion checks the block
identity. The [storage implementation](../../../canisters/event-horizon/src/diagnostics.rs)
shows why the rest of the correlation survives too. Each probe owns copies of
its poll, covering and preceding root, optional archive and recovery markers,
and inclusion and commit times. Poll completion visits only matching entries
at the newest end of the probe ring and updates their poll summary. Evicting a
recent poll removes a separate value, so interpreting the retained probe does
not require a lookup in the recent poll ring. Join it to the existing
measurement by block index and identify the run by canister, Wasm hash and epoch.

The upper shape is 32 poll rows, 32 probe rows, one active poll and scalar
snapshot metadata. Live collection also keeps three prior root views and one
interruption. Record sizes are fixed, and rows contain neither user-provided
variable-length payloads nor unbounded sequences. Each instrumentation hook
does constant work per reader event, with a poll finish inspecting at most
32 probe entries. The authorised snapshot copies and encodes at most 65
fixed-shape rows. The gate rejects ineligible callers before that copy or
encoding. The validated reply size and instruction measurements below have
distinct scopes from dispatch and transport. There is no claimed mainnet
elapsed-time bound.

The access test covers anonymous callers, non-controllers, replicated ingress,
replicated canister calls and controller replacement. Existing admission,
transfer and worker-wake rules remain covered by the Nano local rehearsal.
The reader fixtures cover cursor equality, archive ordering and prefix
preservation, recovery and native measurement deduplication. The post-upgrade
probe creates a new diagnostics epoch while existing saved results keep their
previous bytes. [Selected local outputs and artifact hashes](SHA256SUMS)
accompany these assertions.

## Activation after observation close

The current 72-hour observation and finite probe experiment must both complete
on the original Nano artifact. The running probe sender verifies that exact
installed hash before each transfer, and the observer's original report also
expects the original hash. Collect the closing reports, raw observations,
terminal probe receipts or reconciliation state, and checksums. Keep those
records assigned to their original Wasm hash. This supersedes the early
activation options considered in the initial assessment.

After separate deployment approval:

1. Use the isolated Nano project from the exact tested source revision. Verify
   the retained candidate and build receipt. With ICP CLI 1.2.0, run
   `icp build -e nano_trial` locally and compare the handed-off Wasm bytes to
   the candidate checksum. Ensure the mapping resolves to the approved
   existing trial canister. A missing mapping can be linked locally to the
   approved ID with `icp canister link`.
2. Record the installed baseline hash, running status, controller set, cycles,
   configuration, aliases, last HEALTH cursor, independent Ledger tip and
   retained probe results. These are the pre-upgrade checks and evidence.
   Before proceeding, confirm the probe experiment has reached a terminal
   state and reconcile any uncertain transfer.
3. Use the retained controller with `icp canister stop` and wait for signed
   management status to show Stopped. Upgrade only that existing canister
   using `icp canister install --mode upgrade --wasm <reviewed-wasm>` in
   `nano_trial`, with the Candid check and without a fresh install constructor.
   Start the canister after successful installation.
4. Verify the certified candidate hash, Running, Continuous, zero cycles,
   controller and configuration preservation, Ledger and alias access, and
   the existing demo results. Compare the cursor against its pre-stop evidence
   and verify forward progression. Record the first controller diagnostic
   snapshot and new epoch. Associate the stop, install and start times with
   the approved transition. If any observation spans that maintenance interval,
   retain it with an overlap marker and keep it out of uninterrupted timing
   comparisons. The existing end-to-end and Ledger-to-commit series have
   different start events.

## Build and local validation

| Item | Evidence |
| --- | --- |
| Nano candidate SHA-256 | `b68d211b424e4249827c031ae0cc643ccef9571004370bf88aca7f003d500050` |
| Ordinary profile audit Wasm SHA-256 | `72254860650f006e4ae548b53c65feefd5d24b2e127fa4b0d110db3047cf5f7d` |
| Nano artifact provenance | Rust and Cargo 1.94.1, locked dependency graph, release optimization level 2, `ic-wasm` 0.11.0, paths remapped; ICP CLI 1.2.0 local cache handoff byte-identical |
| Static gates | Source checks, source manifest verification, `cargo fmt --all --check`, `git diff --check` |
| Wasm and Candid | Both intended export audits pass. Canonical audit rejects Nano. Ordinary and Nano Wasm interfaces match the candidate Candid and preserve its previously published methods. |
| Reader unit tests | 111 passed under the locked ordinary package test suite. |
| Reader integration regressions | Bounded legacy archive failure and prefix preservation, ICRC archive stitching and first match, native measurement deduplication, orphaned poll retirement, and forced continuation trap recovery passed in PocketIC. |
| Exact Nano upgrade rehearsal | PocketIC Free CloudEngine at zero cycles, distinct ordinary Reserve Protection, alias and Ledger discovery, no outbound transfer, admission or wake, hourly maintenance, Ledger rejection recovery, forward processing across a fully stopped upgrade, identical retained demo/config replies, and a new diagnostic epoch passed. |
| Query controls | Anonymous, authenticated non-controller, replicated ingress, and replicated canister-to-canister calls rejected. An authorised controller succeeds, and replacement revokes prior access. |

The populated query returned 17,466 bytes. A full-shape Candid encoding with all
options present and full-length fixed-width values was 24,667 bytes. Wasm32
layout of the retained ring payload is 35,696 bytes, excluding the active
record, recent root/interruption fields, allocator and query temporaries.
PocketIC showed the same Wasm heap allocation for each corresponding reader
workload. Stable-memory allocation was identical in each pair. The collection
hooks themselves contain no stable-memory operations.

The measured controller gate consumed 3,601 instructions. Gate, snapshot and
Candid serialization of the populated fixture consumed 1,082,191 instructions.
The anonymous and authenticated non-controller gate consumed 3,221 and 3,599
instructions respectively. The full measured denied span consumed 3,492 and
3,874 instructions respectively and encoded zero data. These measurements
exclude outer query dispatch, the denial trap and transport.

## Paired workload costs

Both local Wasms use the same debug-only context counter and the same fixtures.
Counts cover the exact debug-driven ingress context over the stated workload.
Nominal instruction-cycle counters cover a wider execution scope. They are
reported separately. Both readers reached identical cursors.

| Workload | Baseline instructions | Candidate instructions | Added instructions | Change | Added nominal instruction cycles |
| --- | ---: | ---: | ---: | ---: | ---: |
| 20 empty near-tip polls | 30,713,222 | 30,855,236 | +142,014 | +0.462% | +181,028 |
| 8 live blocks | 2,254,194 | 2,257,726 | +3,532 | +0.157% | +5,509 |
| 1,500 live blocks | 101,965,104 | 101,981,715 | +16,611 | +0.016% | +18,611 |
| 20 blocks across an archive | 4,502,308 | 4,511,867 | +9,559 | +0.212% | +11,559 |

The largest sampled candidate execution boundary was 34,513,596 instructions
in catch-up. These are sampled lower bounds on per-message peaks. The observed
workload costs stayed within the existing reader's headroom. There is no
claim of an upper bound on costs in all mainnet executions.

The separate forced-continuation trap and recovery test passed for both
variants, with the same interruption, retry limit and resulting progress.
PocketIC accounted for 38,237,858,365 baseline versus 38,237,617,859 candidate
nominal instruction cycles. Both expanded stable memory by 16,777,216 bytes and
held Wasm memory at 1,310,720 bytes in that fixture. The fixed 40-billion
instruction failure scenario differs from an ordinary poll and this small
signed difference does not establish an overhead saving. The extra fixture
coverage confirms behavioral equivalence under the tested interruption.


PocketIC reports instruction counts and nominal instruction cycles under each
fixture. These numbers measure execution work, and transport, consensus and
callback scheduling all contribute separately to mainnet wall-clock latency.

## Provenance and retained files

The candidate Wasm and its original build receipt are retained locally for
later deployment. The checksummed [artifact provenance](artifacts.sha256)
identifies the local binaries by name and SHA-256, distinct from
[the checksum list for the published review evidence](SHA256SUMS).
The logs are selected PocketIC and build outputs with VM paths replaced by
portable labels. Live evidence and private configuration stay with the
operator.
