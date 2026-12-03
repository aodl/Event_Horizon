# Ledger reader recovery investigation

This investigation starts at mainline fe4ab2ebeaaf3856a4814003ec4d3d2eafbdf022.
The deployed 512-block backend and companion frontend were verified running.
Their hashes remain 8514fd7d1612c367f77398fbab167e40e043e2cc02b01ce4d91af932171485d0
and 879f726ab81ba07bd9dd96a60e4e97365513385aa92d06f93adb6f69f376d7ca.
The two documented worker principals remain in the reinstall constructor.

The separate production comparison has 19 probes in each cohort. The observed
mean fell from 13.082 s to 6.495 s, while the median consecutive Ledger gap
fell from 527.5 to 334 blocks. The unadjusted 50.4% difference cannot be
attributed wholly to page size. Exact identities, existing latency queries,
Ledger and archive lookups, and matched worker logs were used. No new
production instrumentation was introduced. The 36 gap models require
91 / 55 / 40 / 36 logical requests at 256 / 512 / 1,024 / 2,000.
Those counts omit intervening polls and archive callbacks.

The raw production receipts remain outside this repository under
/home/codexdev/legacy-icp-production-comparison. The baseline and post-upgrade
SHA-256 manifests were verified before this work. The retained production
artifacts also passed their manifest. The recovery prototype is experimental.

## Execution boundaries

Cargo.lock pins ic-cdk 0.20.1, ic-cdk-executor 2.0.0 and ic-cdk-timers 1.0.0.

- The timer executor runs the poll future as a protected task.
- Each Ledger request commits the preceding message when it suspends.
  Reply decoding executes in a callback. Archive requests add another await.
- Faucet admission awaits Historian per eligible transfer. Staged relations
  remain in the future until publication.
- The legacy page publishes admissions, records latency, then advances the
  shared cursors without an intervening await.
- A later outgoing request commits that prefix. A trap in the same execution
  as publication rolls that execution back, including cursor and latency.
- Matches remain heap-owned until scan completion. An error on a later page
  discards matches accumulated for earlier committed pages. That best-effort
  loss is existing behavior.
- Final global membership enumeration and notification dispatch occur after
  scanning. Their cost grows with the registry independently of page size.
- Generic ICP admission uses the legacy adapter. Generic observed ICRC-3 has
  separate bounds and its own awaits and matching cache.
- Profile discovery and optional SNS validation add awaits before the reader.
  Funding and pricing own independent scheduler lanes.

The pinned call cleanup enters a recovery context and cancels the protected
task. Its destructors run there. The current LaneGuard releases the running
flag and creates a delayed replacement timer. That handles ordinary callback
traps while cleanup succeeds. Dropping a large pending map or match set also
runs in cleanup, and cleanup itself can exhaust its limit. A failed cleanup
can leave the lane acquired with no application recovery timer. Initial
execution traps also need separate treatment.

A normal returned transport error preserves committed prefixes and invokes
existing failure logging. Reserve protection skips reads. A valid short
reply advances only by its validated prefix. Invalid or incomplete responses
leave the failing cursor in place. An upgrade abandons heap continuations and
restores existing timers. It retains stable cursors, configuration, funding,
subscriptions and latency state.

## Experimental recovery

A self-only hidden update executes a poll in a child call context. The
existing timer retains its lane guard in the parent context. An unbounded
self-call avoids treating a delayed child as terminated. On a child rejection
the parent can release its guard without relying on the child's cleanup.

Before a legacy Ledger call the prototype records stream, cursor and request
length in a heap marker. A suspending read establishes the marker before
reply decoding. Successful publication clears it alongside the cursor. A
returned Rust error clears it without changing the bound. An interrupted
child with a retained marker halves the legacy limit, down to one, and
restores the existing hourly recovery delay. A retry deadline prevents
incoming wakes from spinning that recovery immediately.

The prototype classifies the retained marker as interrupted execution.
It does not claim to know that an arbitrary interruption was caused by
instructions. Transport failures returned normally never reduce the limit.
No polling threshold or independent maintenance schedule was changed.

This prototype has no persistent recovery state. An upgrade restores 512
and forgets the marker and reduction. It therefore does not yet satisfy the
requested upgrade recovery contract. It adds one self-call per scheduled
poll, no dependency, and one hidden self-only runtime export. The production
export audit intentionally still rejects it. No canonical release candidate
has been built or approved.

### Exact fault and recovery trace

The ignored, explicitly selected PocketIC regression uses a debug Wasm. It
first commits 512 irrelevant blocks. The next 512-block page contains a Faucet
admission, 510 irrelevant blocks, and an ordinary incoming demonstration
transfer. `debug_exhaust_legacy_at(first + 512, 512)` makes the second page's
Ledger reply callback spin **after** tentative `PendingAdmissions::publish`,
latency publication, and cursor advancement, but before the attempt marker is
cleared. The simulator rejected that message with `IC0522` for exceeding the
actual 40,000,000,000-instruction single-message limit. This is a deliberate
debug-only fault at a real execution limit, not a simulated Rust error or a
measured natural-workload threshold.

`read_legacy_page` wrote the heap marker before dispatching the suspending
Ledger call. That suspension committed the marker in an earlier message. The
first page had already committed its cursor at `first + 512`. The failed
callback's writes, including the second page's cursor, admission and demo
result, rolled back. Its scan-owned notification matches were abandoned. The
parent timer's different call context received the child rejection, read the
retained marker `shared / first + 512 / 512`, chose `max(1, 512 / 2) = 256`,
scheduled the existing 3,600-second delayed recovery, and released its lane.
After advancing PocketIC time 3,601 seconds, the reader resumed from the
first uncommitted block, reached the final block in smaller pages, published
the subscription exactly once, and recorded the demo result. The poll started
twice, with no overlapping attempts and no external wake. A direct external
call to the hidden self-only method was rejected.

Earlier pages' notification hints, if any, would be lost when this poll's
scan-owned accumulator is discarded. That is an **existing** best-effort
limitation when a later page fails, and the fixture's first page had no
relevant matches. The test therefore proves cursor/admission/measurement
recovery and scheduler resumption, not delivery of earlier hints.

The parent sees an interrupted child and a retained marker; only the explicit
`IC0522` receipt proves resource exhaustion in this run. A normal returned
Ledger/archive error clears the marker and does not reduce size. An arbitrary
child rejection or incomplete attempt must not be labelled instruction
exhaustion without the rejection evidence. Reserve checks and invalid replies
retain their existing handling. The prototype cannot recover if its parent
callback/cleanup fails, if its child never resolves, or if an upgrade clears
its heap marker and reduced limit. A production design needs a small durable
attempt phase/stream/cursor/size record, committed before risky callbacks, a
generation check against stale continuations, and upgrade restoration that
retries from the durable cursor under the existing scheduler. It must keep
resource-related reduction separate from ordinary transport errors.

## Single-block review gate

The present algorithm has no demonstrated per-execution bound for a single
block with a large registry.

- state::global_subscribers materializes every global principal as a Vec.
  The shared reader copies it into a BTreeSet before inspecting the first
  block. Even one Mint or irrelevant Transfer triggers that snapshot.
- state::interested_icp materializes every external watcher of the destination.
  CachedInterests then walks the entire watcher set for a new amount high.
  The 256-specific-target cap applies per notification recipient. It does
  not bound the number of recipients watching one account.
- The scan result accumulates one map entry per recipient. Global enumeration
  and dispatch also traverse that map without a message boundary.
- One-way dispatch performs an encoding, reserve check and attempted call
  per receiver. Queue rejection is best effort and does not bound enumeration.
- A Faucet range is bounded to 256 relations, but publication and relation
  lookup still depend on stable-map height and existing entries. A dense
  page multiplies those writes.
- Large retained vectors and maps must also be dropped after a trap. Reducing
  block count cannot impose a bound on the size of those structures.

The platform has finite instruction and heap limits. Since these loops have
no recipient bound or yield, there is no registry-independent guarantee that
a size-one page can complete. This is a structural limitation. No numerical
natural-workload failure threshold has yet been measured. The fault-injection
test establishes actual instruction-trap handling, not that threshold.

Per the task's review gate, larger-page trials and performance adaptation
must wait for a reviewed bounded-processing design. The proposed design
uses stable-map range pagination with continuation keys for account watchers
and global recipients. Snapshot membership and admission activation boundaries
must remain defined across continuations. Matching needs bounded work across
genuine message executions, with exact earliest-block and maximum-amount
semantics. Scan-wide coalescing currently implies retaining unbounded recipient
state. Removing that growth may require a reviewed change to notification
batching or an on-demand scan strategy. A durable delivery outbox would change
the requested architecture and is not part of this prototype.

The next review must settle the notification boundary and storage strategy
before an implementation can claim autonomous single-block progress. Merely
halving to one or adding an instruction check after enumeration is insufficient.

## Proposed bounded-processing design for review

This is a design, **not implemented or validated**. Retrieval size and safe
processing work may need separate bounds. A fetched page can be validated for
coverage and then processed in contiguous portions; the response must either
remain in a protected continuation until consumed or be fetched again from the
durable cursor after interruption/upgrade. A synchronous loop over portions
does not reset the per-message budget. Genuine continuation messages are
required. Avoid a persistent copy of Ledger blocks unless replay cost proves
unacceptable. The generic ICRC-3 request/response ceiling stays at 256, but
its watcher and dispatch work needs the same execution bounds.

| Current operation | Work independent of page size | Proposed bound and continuation |
| --- | --- | --- |
| ICP account watchers | `interested_icp` decodes every relation at one destination; matching can fan out to every subscriber | Iterate the existing account-prefixed stable map in fixed-size key ranges, remembering the last key and block. Merge each qualifying result into per-poll match state in bounded message work. Keep the self relation and page-local admission overlay in the same ledger order. |
| Generic ICRC-3 watchers | `interested_icrc` has the same fanout, with arbitrary-precision amount comparisons | Use the same bounded relation-key cursor and bounded merge, retaining the existing 256-block wire limit and Nat semantics. |
| Global subscribers | `global_subscribers` materializes all principals before the first shared block and again at final dispatch | Enumerate the existing global stable map in bounded key ranges. Record the poll's first processed block and a membership boundary, so subscribers admitted during the poll become eligible only for later activity. Paginate final global-first dispatch. Do not enumerate globals for every block. |
| Faucet range and publication | One declaration can expand to 256 relations; a dense page stages many declarations and stable writes | Bound admission preparation and publication by a small block/entry continuation. Record an exact validated declaration and its block position. Publishing a block's admission effects and its cursor requires one atomic visibility decision, even if preparation or writing spans messages. No partial declaration may become visible early. |
| Scan-wide matches | A single transfer can match unbounded recipients; current `BTreeMap` grows through the whole poll | Maintain a temporary, keyed, per-poll accumulator with at most 256 specific targets **per recipient**, not 256 recipients total. Update first index by minimum and maximum amount independently. Merge each bounded watcher slice and resume from its last key. Its total stable size can still grow with actual recipients. |
| Notification encoding and dispatch | `partition` copies all recipients; each one-way send encodes, checks reserve and attempts a call | Walk the accumulator in bounded global-first and specific-only principal pages. Encode/check/send one recipient at a time, with a genuine continuation before the per-message queue or instruction budget is approached. Track each attempted recipient and phase, and never attempt a second poke for that recipient in the same completed poll. |
| Cleanup after failure | Dropping large heap caches or maps can itself exhaust cleanup | Keep continuation-owned heap batches small. Store only bounded cursor/phase evidence across messages; a failed bounded batch is cheap to abandon and is replayed from its last durable commit. |

The stable `ExternalKey` prefix gives an exclusive continuation key without
walking unrelated accounts. Every batch must revalidate its saved key against
the stream, block, account and poll generation. A transaction may be processed
across many messages, but the durable Ledger cursor cannot pass it until all
its required matching/admission work has a consistent commit decision.
Previously committed prefixes remain authoritative. Archive coverage and the
pinned exclusive scan boundary remain unchanged. The reader must never use a
mere successful response as proof of processing.

### Registry changes during a multi-message scan

During an ordinary scan, Ledger-driven admissions are the only source of new
watchers/global members; the canister has no public subscription insertion
method. The design must still defend against upgrade interleaving and stale
continuations. Freeze the poll generation and the relevant membership/activation
boundary. Process a newly admitted relation only for blocks strictly after its
admission block. An in-progress block's watcher slice must not pick up a
relation published by a later block. Threshold lowering similarly takes effect
only at its admission position. If relation values are mutable in place while
iterating, a saved key alone is insufficient: use a versioned visibility rule
or a bounded immutable snapshot for that block. On upgrade, invalidate the
in-memory continuation, compare generation/cursor against durable evidence,
and restart at the first uncommitted block. An upgrade must preserve the
accepted registry, cursor and completed measurements.

For a validated Faucet declaration, preparation can be staged in bounded
scratch storage, but the declaration and cursor must become visible together.
A small commit marker or generation-tagged visibility gate may be necessary if
the physical writes cannot fit in one message. That gate must also prevent a
retry from admitting only a prefix of a 256-target range. A complete atomic
visibility scheme needs concrete stable-map tests before implementation; it
cannot be assumed from a synchronous loop. Scheduled-test and public-demo
records likewise publish at the same successful block/page cursor commit, once
only. A failed execution must leave neither a sample nor cursor progress.

### Notification contract and review decision

The exact contract in `SPEC.md` is one attempted poke per subscriber per
**completed poll**, global-first in deterministic principal order. The first
256 retained subject-qualified targets use the current deterministic retention
rule; for retained targets the earliest qualifying block and independent
largest qualifying amount must include the whole poll. A recipient's hint
therefore cannot be sent before the pinned poll boundary is processed. Bounded
dispatch requires an accumulator that can represent all relevant recipients,
even though each individual entry is capped at 256 targets. It may need
temporary stable storage proportional to the number of matching recipients.
That is bounded **per execution**, not a constant total storage bound.

The smallest contract-preserving option is a temporary stable accumulator plus
a tiny poll/phase/key continuation. Finish scanning, then paginate global
recipients and specific-only recipients. Never issue more than one call per
recipient in that poll. One-way sends remain best effort. To avoid introducing
a durable delivery queue, the accumulator is scratch state for the active
poll, not a promise to retry failed sends. An upgrade or trap during dispatch
requires an explicit policy for whether to abandon the remaining hints (as
current best effort does) or resume them. Resumption needs an attempted-call
marker committed before each send and can still produce ambiguous outcomes;
exactly-once *delivery* cannot be promised. Abandoning the remaining hints
preserves no-retry semantics and should be reviewed against the current
completed-poll contract. Cursors and admissions remain authoritative either
way, so subscribers reconcile from Ledger data.

An on-demand per-recipient rescan could avoid the temporary accumulator, but
it would repeatedly read or re-evaluate the poll interval, require careful
admission-time reconstruction, and add Ledger calls or stored block evidence.
It is much more complex and expensive. A page-at-a-time notification scheme
would use less scratch state but change the one-poke-per-completed-poll and
first/max semantics; it needs an explicit specification change and is **not**
recommended. A durable outbox with acknowledgement/retry would change the
one-way best-effort protocol and is outside this task.

| Option | Persistent state and message boundaries | Extra calls and overhead | Upgrade/recovery and semantics | Assessment |
| --- | --- | --- | --- | --- |
| Temporary stable accumulator, bounded registry traversal | Small attempt/poll/phase/key record plus recipient entries; one continuation per bounded watcher/admission/dispatch slice | No extra Ledger query in healthy scanning; extra self-continuations, stable reads/writes proportional to actual matches | Preserve poll aggregation and global-first order; restart uncommitted slices. Dispatch interruption policy requires review; physical storage exhaustion remains possible | Smallest plausible contract-preserving route |
| On-demand per-recipient reconstruction | Small cursor but retained poll interval/admission snapshot or replay metadata | Repeated Ledger/archive calls or expensive replay; many continuations | Hard to preserve historical admission thresholds across upgrade; greater external-failure exposure | Defer |
| Page-local notifications | Small page-local map and cursors | Fewer stable writes, potentially many more pokes | Changes one-per-poll and aggregation semantics | Reject absent explicit SPEC amendment |
| Durable delivery queue | Recipient payloads and delivery journal | Extra stable writes, retry calls and reconciliation | Changes best-effort/no-retry contract | Out of scope |

This route bounds *individual* executions, not aggregate work or total storage.
An extremely large real subscriber population can exhaust stable storage or
make catch-up slow even with small slices. A permanently unavailable or
inconsistent Ledger/archive, insufficient liquid cycles, exhausted subnet
capacity, or a call that never resolves also prevents guaranteed progress.
Those are distinct from recoverable resource failures. Instrumenting a full
registry stress fixture, upgrade/fault matrix and queue-pressure scenario is
required before a production claim. Only after this design and dispatch
policy are reviewed should larger-page trials or adaptive policy work resume.

## Platform sources

The interface specification describes rollback and call cleanup. A cleanup
can trap and roll back its own recovery. Counter 0 measures the current
message. Counter 1 aggregates the call context and cannot establish individual
message headroom by direct comparison with the message limit.
[System API](https://docs.internetcomputer.org/references/ic-interface-spec/canister-interface/)
[Callback security](https://docs.internetcomputer.org/guides/security/inter-canister-calls/)

Current documented limits include 40 billion instructions per update,
4 GiB wasm32 heap, 2 GiB replicated-message stable read and write limits,
a 2 MiB replicated reply limit, and 500 queued messages between a canister
pair. Distinct destinations can still create substantial aggregate dispatch.
[Resource limits](https://docs.internetcomputer.org/references/resource-limits/)

The pinned Ledger permits 2,000 blocks for canister callers and bounds normal
memos to 32 bytes. Public query payloads do not establish replicated safety.
[Ledger implementation](https://github.com/dfinity/ic/blob/69b755062f5ef0a7d6efc9a127172b46121420c8/rs/ledger_suite/icp/src/lib.rs)

## Validation at the review gate

The focused PocketIC case
legacy_page_instruction_exhaustion_resumes_from_committed_prefix passed.
It exhausted the actual 40,000,000,000-instruction message budget in a callback
after tentative publication of a second 512-block page. The first prefix
remained committed at cursor 512. The second page's admission and demonstration
record were absent after rollback. The parent logged interruption and selected
256. Advancing local time by 3,601 seconds completed processing through the
last block, published exactly one subscription and retained its demonstration
record. No worker wake was sent. A direct external invocation of the internal
method was also rejected.

The initial test invocation encoded a tuple as one Candid record instead of
two arguments. The first rerun reached the real limit but asserted an
incorrect substring of the platform error. Both test assertions were corrected.
The passing run took 49.68 seconds locally. That elapsed duration is simulator
execution time and does not forecast mainnet response latency.

Formatting, both Candid files, repository static checks and the source
manifest passed. Production Candid, worker, frontend, Cargo.lock and stable
state declarations are byte-identical to mainline. The experimental code adds
a self-only update export and is therefore unsuitable for the unchanged
canonical export contract. The full production gate is deferred at this review
boundary. No canonical artifact or deployment is proposed.

The test fault injection and detailed experiment receipt stay separate from
the production baseline. The passing PocketIC console receipt is preserved at
`docs/codex/evidence/reader-recovery-instruction-exhaustion.txt`; additional
local build and focused-rerun logs remain under
`/home/codexdev/legacy-icp-recovery-evidence`. This branch is published only
as an incomplete prototype and design-review candidate. Additional work is required for
stable recovery across upgrades, independent recovery from child cleanup
failure, watchdog supervision of a failed parent callback, reserve behavior,
generic-reader stress, and bounded minimum-size processing. The supervisor's
unbounded self-call avoids overlap with a live child but cannot guarantee
recovery when the platform cannot execute or answer that child.

Larger-page experiments and adaptation were not started because the
single-block review found unbounded per-recipient processing. The draft PR is
for design review, not a production release.

The locked backend unit suite also passed all 107 tests, including the
independent randomized matching oracle. The instruction-exhaustion PocketIC
case and these checks validate the prototype only within the stated bounds.
