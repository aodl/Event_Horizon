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

## Bounded-processing implementation under validation

The review decision permits abandoning unfinished notification hints after an
unexpected interruption. The worktree now implements the following design;
this section describes implementation intent and is **not** a release approval.

- Stable memory 16 stores a generation, active attempt, recovery limit, retry
  deadline, cleanup flag and progress timestamp. A Ledger attempt is recorded
  before its suspending call. Ordinary returned errors do not reduce its bound.
  A rejected or stalled generation conservatively halves a retained request
  (legacy ICP or generic ICRC-3) and delays retry for 3,600 seconds. The
  generic request and response-validation ceiling remains 256; its effective
  recovery request may be smaller. The reason remains unclassified
  unless the platform rejection establishes resource exhaustion. Upgrade
  startup retires an active generation and resumes from the durable cursor.
- Stable memories 17 and 18 hold temporary per-poll recipient metadata and
  separately keyed subject-qualified targets. The 256-target cap applies per
  recipient. Arbitrary-precision Nat maxima remain in target values.
  Generation keys fence abandoned hints; bounded cleanup precedes a new poll.
  Scratch is neither a delivery queue nor a promise to retry notification.
- The existing account-prefixed relation map is traversed eight relations at
  a time. Canonical ICP retains its identity order; generic ICRC-3 retains its
  self-first order. A real self-call separates batches. The poll lane is the
  sole writer, so an earlier block finishes matching before a later admission.
- Legacy and generic observed pages retain their 512/256 request and response
  bounds. A fetched page now uses contiguous **single-block commit units**.
  Each block finishes matching, stages a complete Faucet declaration, then
  publishes that declaration, measurement evidence and cursor in one message.
  Later failure retains earlier committed blocks. An unfinished unit is
  re-fetched from the durable cursor. A maximum-width declaration remains one
  atomic publication of at most 256 relations.
  The physical rollback boundary is still the IC message execution: several
  block units may share a callback, and a trap before its next await or return
  rolls all those units back together. No cursor passes unfinished block work.
- Final global membership is paginated in 16-principal slices. On shared ICP,
  current globals qualify after successful activity except for a genuinely
  new global admitted on the final block. Existing/repeated globals qualify.
  On generic instances, membership is recorded at the observed-ledger and
  admission boundary.
- Dispatch walks eight recipients per message, global-first and then
  specific-only. A recipient's one-way call and transient iterator progress
  occur in the same message. A trapped message rolls back its queued call;
  completed messages commit theirs. An unexpected interruption abandons
  remaining hints. Planned continuations finish normal one-attempt dispatch.
- The existing poll timer supervises its child and acts as a watchdog.
  Funding and pricing activity also audits a stalled poll owner. Generation
  checks fence stale continuations before publication or send. No new recurring
  timer, public application method, dependency or Ledger request is added.
  Two hidden self-only runtime methods are rejected at ingress and checked at
  runtime; the production Wasm audit lists them explicitly.
  A trapped timer callback can leave a heap slot referring to a timer already
  consumed by the platform. Independent lane activity replaces the slot when
  its recorded due time has passed.

This bounds individual continuation batches, not total work or total stable
storage. Physical stable-memory exhaustion, unavailable cycles, a permanently
invalid Ledger/archive, or a platform unable to execute supervision can still
prevent progress. Admission publication and large Nat payload headroom require
measured PocketIC evidence before the candidate can be considered ready.
Oversized one-way hints are skipped with a diagnostic rather than blocking
authoritative Ledger progress.

### Focused execution evidence

The initial bounded fixtures used a debug build retained outside the Git
repository at `/home/codexdev/legacy-icp-recovery-evidence/recovery-bounded-debug-2.wasm`
with SHA-256 `783cdd356e9de08597de5066359b262c7311352d72156fd8df1ba8a27d0678f6`.
The generic exhaustion fixture used the subsequent debug build at
`/home/codexdev/legacy-icp-recovery-evidence/recovery-bounded-debug-3.wasm`,
SHA-256 `6ee6db1dff86ec388bf9329c97610cd313ddd455bbd94a3f7d8f4cf174d8f4d2`.
The second build includes separate persistent generic recovery reduction.
The first build precedes a source-only removal of two needless self-call
argument borrows; their Candid argument values are identical.
The watcher-continuation fault used `recovery-bounded-debug-4.wasm`, SHA-256
`0dc96f29415fc772c29130d5ce09508814af9f628a51f51beeb616429195491f`.
The cleanup fault used `recovery-bounded-debug-6.wasm`, SHA-256
`a4552776bdc6d36820df1011a564cf30d5799ac5b4088ba7d6455405243396b6`.
After moving test-only overlap instrumentation past cleanup, both the overlap
regression and cleanup fault passed again with `recovery-bounded-debug-8.wasm`,
SHA-256 `02b0044b29fe655b137a5c0ed0c15c776cc332a6d13fe2a96b09dd79b1399a6c`.

- The original genuine exhaustion regression passed again. PocketIC returned
  `IC0522` at the actual 40,000,000,000-instruction limit in the Ledger reply
  callback. Cursor 512 survived; the failing page's tentative admission and
  demo record rolled back. The retained 512-block attempt selected 256, and
  the delayed retry finished without an external poke. This fault is explicit
  debug-only instruction burning, not natural-workload exhaustion.
- A generic ICRC-3 fixture also returned genuine `IC0522` at the same
  40-billion-instruction message limit after a 256-block observed reply.
  Its durable marker identified `ObservedIcrc / cursor 0 / requested 256`.
  Recovery selected an effective request size of 128, waited the ordinary
  3,600-second recovery interval, and processed all 256 blocks without a
  worker wake. The fixed 256-block response-validation ceiling was unchanged.
  The instruction burn is debug-only and does not establish a natural
  workload threshold.
- A separate shared ICP fixture returned genuine `IC0522` in the second
  watcher continuation. The first eight-watcher scratch slice had committed
  before its self-call; the second slice rolled back. The retained attempt
  reduced 512 to 256. After cleanup and the delayed retry, the cursor passed
  the one matching block and exactly 128 synthetic notification attempts were
  recorded, with none before recovery. Its receipt is preserved in
  `docs/codex/evidence/reader-recovery-watcher-instruction-exhaustion.txt`.
- A maximum 256-relation Faucet declaration against 8,192 pre-existing
  relations passed. Its entire publication used 46,072,823 instructions;
  total instructions in that message reached 73,240,577. This is substantial
  headroom against 40 billion for that fixture, but it cannot prove a bound
  at arbitrary future storage occupancy. The test recorded 96,624,376 net
  cycles consumed during the operation; this includes fixture activity.
- PocketIC rolled back a queued one-way notification when the dispatch
  message deliberately trapped. The cursor written in that same callback
  also rolled back; a previously committed admission cursor remained. The
  test observed zero subscriber pokes. Thus a separate attempted-call journal
  is unnecessary for normal planned continuations. The fault is debug-only
  trap injection, not natural resource exhaustion.
- The existing earliest-block/threshold/namespace regression passed across
  pages and an upgrade. A synthetic global fanout passed for 256 and 1,024
  recipients, with exactly one accepted one-way attempt per recipient. The
  1,024-recipient fixture consumed 9,169,584,889 net cycles, including its
  entire local exercise; it is not a per-page execution-cost estimate.
- A controlled Historian interleaving fixture held a scheduled poll after an
  earlier matching block had committed. Upgrading the debug backend discarded
  its incomplete hint generation; after restoring debug schedulers and
  releasing the gate, the unfinished admission committed from the preserved
  cursor without notifying from the abandoned scratch. The debug build does
  not automatically start timers on upgrade; production `post_upgrade` does.
- All 111 backend unit tests passed, including the randomized matching oracle
  and a new comparison between independent heap aggregation and stable
  scratch aggregation at multiple watcher batch boundaries.
- A 4,096-block generic observed backlog completed under the scheduler with
  the unchanged 256-block normal ceiling. The fixture measured 1,692,490,638
  net cycles across the exercise, including concurrently active funding and
  pricing lanes. Total stable-memory high-water rose by 16,777,216 bytes
  (134,283,264 to 151,060,480); the fixture does not isolate a scratch-only
  allocation. The prior post-await poll trap recovery regression also passed.
- A debug-only cleanup fault genuinely exhausted the timer message's
  40-billion-instruction limit after a bounded scratch deletion attempt.
  The initial run exposed a stale poll-timer slot: the platform had consumed
  the timer while the callback's heap slot removal rolled back. After the
  audit was changed to replace past-due slots, the same fixture passed. It
  retained the earlier committed cursor and one notification, then processed
  a later matching transfer after the existing hourly recovery opportunity
  with exactly one additional notification. It needed no worker poke. This
  shows recovery while the independent funding/pricing timers function; a
  simultaneous failure of all such timers is not established by this test.

The first upgrade-fixture attempts used a frozen ordinary Historian instead
of the controlled interleaving fixture, then omitted the debug-only scheduler
restart. They were fixture setup failures and were corrected without changing
the production recovery logic. The dispatch test initially expected a cursor
written in the trapping callback to survive; its assertion was corrected to
the actual message-atomic rollback observed in PocketIC.

### Scope and remaining gates

Relative to the published prototype, the backend runtime source files contain
1,354 added and 203 removed lines; these counts include debug-only fault
instrumentation in those files. The two new stable-state modules account for
567 of the added lines. This is a substantial correctness cost and needs
independent review. IDs 16-18 are new; IDs 0-15 and their encodings
remain untouched. The legacy ceiling stays 512 and the generic response
validation stays 256. There are no new dependencies, external Ledger calls,
public Candid methods, worker changes or financial-policy changes. A healthy
scheduled poll adds one supervised self-call; watcher and global slices and
recipient dispatch add self-calls only when their fixed batches are full.
The exact ordinary near-tip cycle and instruction delta against the deployed
512-block module has not yet been measured.

Focused cases have not yet exercised a failed supervising callback with
populated scratch,
repeated size-one failures, outgoing queue saturation, or maximum-size generic
Nat payloads under PocketIC. No full PocketIC matrix, historical production
upgrade rehearsal, strict canonical reproducibility gate or canonical frontend
hash-pin update has been completed for this revision. A local noncanonical
production build passed the exact export audit; its shrunk SHA-256 is
`c269ea3adcdbc6cae926f88bcf554969b4e800ad34a0d28a3c2740a394c408e9`.
It is retained outside Git for inspection and is **not a release artifact**.

The implementation therefore remains a draft safety candidate. Independent
review should focus on the message-atomic publication boundary, persistent
generation fencing, cleanup liveness and the cost of the extra self-calls.
No claim of guaranteed progress is made at physical storage exhaustion,
unavailable cycles, permanently bad Ledger/archive responses, or when the
platform cannot execute recovery messages. Further 1,024/2,000-block trials
and adaptive sizing remain deferred.

## Hardening review after b47cbdff

The preceding scope section records the state at the reviewed commit. This
section records the subsequent hardening work on the same draft branch. It is
still a safety candidate, not an approved production release.

The durable `Recovery.active` generation is now authoritative. Every poll
timer audits an active generation even if its transient `POLL_RUNNING` owner
was released by a trapping parent callback. A valid generation is rechecked
at its durable progress deadline; an expired one is retired, its heap owner
token is invalidated, and the stable retry deadline schedules cleanup and the
next attempt. An inactive generation with a stale heap owner is retired in
the same audit. Missing or consumed timer slots are replaced through the
existing funding/pricing timer audits. `POLL_RETRY_AT` was removed; the stable
`retry_at` is the only retry deadline. Scratch is cleared before the next
generation starts. A retired child is fenced at profile, root Ledger, archive,
Historian, watcher, global, publication and dispatch boundaries. A stale
`AdmissionAttempt` cannot restore a newer generation's wake. A valid stored
observed profile takes precedence over a locally discovered one.

The focused PocketIC regression reproduced the reported orphan state: an
actual `IC0522` child callback exhaustion was followed by an injected trap in
the parent's rejection callback. It observed durable active ownership with
`POLL_RUNNING=false`, then watched the hourly watchdog retire the generation.
The delayed 256-block retry finished from the committed cursor without a
worker poke. The injected parent trap is a test-only fault; the child resource
exhaustion was the platform's actual 40-billion-instruction limit.

The minimum legacy request size is one. Two consecutive genuine `IC0522`
failures at that size left the cursor unchanged, with a one-hour delay between
attempts. Removing the debug fault let the next scheduled attempt complete.
This prevents immediate spin; it cannot make a permanently unprocessable
single block progress. An upgrade abandons its active generation without
reducing the request limit, because an upgrade is not evidence of an unsafe
page size. Ordinary returned transport failures likewise do not reduce it.

Watcher and global scans still materialise at most eight and sixteen entries
at once. They may process further bounded batches in the same message until
the per-message instruction counter reaches 2 billion. A generic Nat larger
than 4,096 bits uses one watcher per batch to bound each clone, comparison and
stable-value write. Notification dispatch retains eight-recipient pages and
the same cumulative budget. A planned continuation uses a real self-call;
large scans therefore still receive new execution budgets. The existing
10-billion-instruction page-commit continuation check remains. The self-yield
call now has a bounded wait and a reserve-cost check. The initial supervised
poll call also checks its actual call cost against the protected cycles reserve.
The parent continues to wait for the whole child poll, while a retired child's
bounded external and self-yield calls must return before it can release its
heap state. The platform does not cancel a retired child merely because the
generation was fenced.

Cleanup deletes one scratch entry at a time and may delete further entries in
the same timer message until its 2-billion-instruction budget is reached.
Stable-map key traversal avoids decoding a large Nat just to select a deletion.
An empty completed poll does not schedule a separate cleanup execution. A
small completed cleanup proceeds into the ordinary poll setup in the same
timer message. Two repeated genuine cleanup exhaustion faults left the live
scratch count at one target and one recipient and did not advance the cursor;
when the persistent test fault was cleared, the next hourly opportunity
completed without a poke. A single 40,000-byte Nat scratch deletion used 7,289,640
instructions in a replicated PocketIC message. This does not establish the
cost of every physically encodable Nat or arbitrary stable-map occupancy.

The replicated generic ICRC-3 fixture successfully matched and replaced
16,000-byte and 32,000-byte Nat maxima, then delivered a 40,000-byte amount and
cleaned its scratch value. At 48,000 and 64,000 bytes the *mock Ledger's*
`icrc3_get_blocks` query exhausted its actual 5-billion-instruction query
limit before the backend received a block; the backend did not advance the
cursor. A 256,000-byte ingress submission was too slow for a useful bounded
fixture, and a 1,600,000-byte submission ended in a PocketIC host transport
failure. Those failures do not establish a
backend matching limit, but they prevent this fixture from validating a Nat
near the 2-MiB replicated response bound. The outbound preflight estimate now
uses the platform's 2-MiB cross-subnet request limit instead of 1.5 MiB; an
oversized or unaffordable one-way hint remains best-effort and must never
block the authoritative cursor. A successful 40,000-byte payload does not prove
all larger mixed global/specific payloads safe.

The existing genuine watcher-continuation and cleanup-exhaustion regressions
passed again after these changes. The backend unit suite passed 111/111 before
the final debug-only fault helpers were added. No public Candid method, stable
memory ID, Ledger request ceiling, worker executable or financial policy has
changed. The legacy ceiling remains 512 and generic ICRC-3 remains 256.

### Exact-predecessor replay and remaining release gates

The controlled PocketIC replay installed the retained deployed predecessor
(`8514fd7d1612c367f77398fbab167e40e043e2cc02b01ce4d91af932171485d0`)
beside a local candidate compiled with the predecessor's Rust release
`opt-level=2`. Both used the same mock Ledger blocks, Economy mode, liquid
cycles, controller-free test settings, and a signed poke. The candidate was
locally shrunk with `ic-wasm` and has SHA-256
`4894e00c0b8825cd96f3d3dd1855d4450cd938679f37df1d6e8a44df05af752d`.
It is a performance test artifact, not a canonical release artifact. The
first replay used a candidate with mismatched `opt-level=3` and is retained
only as diagnostic raw evidence. The matched replay is in
`evidence/reader-recovery-predecessor-replay.txt`.

| Appended irrelevant blocks | Blocks committed including two contributions | Predecessor net cycles | Candidate net cycles | Candidate overhead | Extra subnet updates |
|---:|---:|---:|---:|---:|---:|
| 0 | 0 | 31,849,907 | 42,666,147 | 34.0% | 2 |
| 1 | 3 | 32,638,869 | 43,710,848 | 33.9% | 2 |
| 234 | 236 | 72,990,938 | 105,651,560 | 44.7% | 2 |
| 500 | 502 | 119,135,000 | 176,578,119 | 48.2% | 2 |
| 1,100 | 1,102 | 237,018,595 | 350,616,010 | 47.9% | 2 |

Net balance movement includes execution, messaging and stable-storage costs;
it is not an isolated instruction counter. The subnet update count includes
other fixture canisters and is not an exact count of backend self-calls. The
candidate's durable recovery cell consumed one additional 8-MiB stable-memory
manager region at installation. Empty polls allocated no scratch region after
the no-match optimisation. Polls with a contribution allocated another 8-MiB
region for measurement or other state touched by that transfer; this replay
does not isolate the region's owner. These are allocated capacity, not live
scratch values.
The predecessor commits a whole fetched page; the candidate commits individual
blocks. Earlier candidate measurement publication therefore does not imply a
faster completed scan. The substantial ordinary-workload cost remains a review
qualification, especially for Continuous mode; the replay does not predict
mainnet latency or an exact execution-cost share for each operation.

The current hardening has not established an unconditional single-block
progress guarantee. A permanently expensive largest valid Nat or scratch
deletion, a maximum-width admission at higher stable-map occupancy, or
registry work that cannot be completed inside a single bounded operation may
recur at request size one. The 40,000-byte Nat deletion and actual 40-billion-
instruction recovery tests prove narrower cases. Large-Nat fixture calls at
48,000 and 64,000 bytes failed in the mock Ledger's own 5-billion-instruction
query before reaching the backend; near-2-MiB backend processing remains
unverified. The parent supervisor still waits for the whole child poll; an
expired generation is fenced, but an unresolved retired child retains its
heap until its outstanding calls complete. The current tests do not establish
a strict bound on accumulated suspended children under a permanently
unresponsive external canister.

Before this becomes a production release candidate, complete the outstanding
targeted delayed-response, stale profile/admission, upgrade-with-scratch,
outgoing-queue and reserve-protection regressions; verify maximum-width
admissions and large registries; and measure individual message instructions,
memory access, heap, internal calls and notification completion. The current
replay covers empty and ordinary catch-up polls but not a fully controlled
scheduled-poll, dense-admission or global-fanout predecessor comparison.
Further page-size experiments and adaptation remain deferred.

Final-source validation for this draft: 111 backend unit tests passed,
including the randomized matching oracle; formatting, warnings-denied backend
Clippy, repository static checks, the complete dependency-security gate and the
production backend export audit passed. The source manifest was regenerated
and verified. Four final-source PocketIC tests passed using debug Wasm SHA-256
`76c171ee4fd75ce73b1861d4e5a3a8d82e0e8f64be05881068bd557516c81159`:
orphaned durable ownership after a trapping parent callback, repeated genuine
cleanup exhaustion, repeated genuine size-one exhaustion and large generic
Nat replacement/notification. Their raw output is in
`evidence/reader-recovery-focused-final.txt`. The full PocketIC matrix and
the other targeted scenarios listed above are outstanding. This draft must
not be merged or deployed until those gates and the single-operation liveness
limitations are resolved or explicitly accepted through independent review.

An initial rerun of
`upgrade_abandons_incomplete_poll_scratch_and_recovers_from_committed_cursor`
failed because the local `EH_OPT_MOCK_DIR` shortcut loaded the ordinary mock
Historian instead of this test's `interleaving_gate` build. Its gate counter
remained zero, while the backend correctly committed both fixture blocks and
the second subscription. The misleading failure is retained in
`evidence/reader-recovery-upgrade-regression-failure.txt`; the preceding
watcher and cleanup tests passed in
`evidence/reader-recovery-existing-regressions-final.txt`. With the required
Historian build and no frozen-mock override, the unmodified regression passed;
its raw output is in `evidence/reader-recovery-upgrade-correct-fixture.txt`.
No production code change, assertion change, timeout increase or test-time
advance was needed. A timer-coalescing hypothesis was tested locally and
reverted after it did not address the fixture failure. The corrected fixture
result does not remove the other outstanding safety and resource gates above.
PocketIC logged two `dlmalloc` assertions during the upgrade run even though
the regression's cursor, subscription and abandoned-notification assertions
passed. The source of those simulator messages has not been isolated and
should be checked before treating upgrade interruption behaviour as fully
validated.

## Consolidation review at the single-block safety stop gate

The follow-up work began from draft PR head
`975c6c527891de676c1bc62225d4e5125b8aa378`. It remains an incomplete
prototype. No production canister, worker, request limit, Candid interface,
stable-memory ID, funding rule or polling cadence was changed.

### Coalescing cursor publication

The old bounded loop serialised and wrote stable cursor metadata after every
block, even when several blocks ran in one physical message. The local
`CursorCommit` experiment retains the processed cursor in heap memory and
flushes the completed prefix before every await and on every ordinary return.
Admissions and latency evidence remain in the same atomic message as the
corresponding cursor flush. A trap rolls back that message's unflushed work;
the last committed prefix remains authoritative. The single reader path is
retained. The 111 backend unit tests, the corrected upgrade regression, and
four focused genuine-recovery tests passed on this local edit. This is not a
complete final-source validation matrix.

The exact deployed 512-block backend Wasm
`8514fd7d1612c367f77398fbab167e40e043e2cc02b01ce4d91af932171485d0`
was replayed against a local `opt-level=2` candidate
`e54843c1d4e66fec02358a892dab6c6764f18b853dec7148e5d833e07f2f5221`.
The corrected fixture gives both modules the same fixed completion rounds
after the signed poke, rather than stopping at the first visible demo result.
These are net cycle balance movements, not isolated execution instructions:

| Irrelevant appended blocks | Predecessor cycles | Prior prototype cycles | Coalesced cycles | Coalesced overhead |
|---:|---:|---:|---:|---:|
| 0 | 31,849,907 | 42,666,147 | 42,666,308 | 34.0% |
| 1 | 32,638,869 | 43,710,848 | 43,524,370 | 33.4% |
| 234 | 72,990,938 | 105,651,560 | 84,531,843 | 15.8% |
| 500 | 119,135,000 | 176,578,119 | 131,461,065 | 10.3% |
| 1,100 | 237,018,595 | 350,616,010 | 251,493,512 | 6.1% |

The remaining empty-poll difference is about 10.8 million cycles and two
additional subnet update transactions in this fixture. The latter includes
fixture canisters and is not an exact backend self-call count. This replay
suggests a largely fixed residual cost: from zero to 1,102 committed blocks,
the candidate-minus-predecessor difference grows from 10.82 million to
14.47 million cycles, about 3,320 additional cycles per block across those
endpoints. This slope is a replay observation, not a separated execution
charge. The replay
does not isolate instructions, stable I/O, heap use, dense admissions,
subscriber fanout or Continuous-mode scheduled polls. The supervisor is
retained because the actual instruction-exhaustion regressions depend on its
durable recovery boundary. Raw replay and focused-test output is retained in
`evidence/recovery-coalesced-replay-complete.log` and
`evidence/recovery-coalesced-resource.log`.

### Upgrade callback and allocator assertions

The same in-flight Historian upgrade regression was run with the earlier
pre-coalescing bounded debug Wasm and then with the coalesced debug Wasm,
using the same pinned `ic-cdk` 0.20.1 and PocketIC 15.0.0. Both passed cursor,
subscription and abandoned-hint assertions. The earlier module logged CDK
callback/cleanup panics and two `dlmalloc` assertions. The coalesced module
logged CDK callback/cleanup panics but no allocator assertion in that repeat.
The callback arrives after the old asynchronous call state was removed by
upgrade; the pinned CDK's `call.rs` explicitly traps when its callback state
is neither `Executing` nor `Trapped`. This explains the CDK diagnostic but
does not, by itself, explain the allocator assertions or establish that they
are harmless. The exact cause remains unresolved. Raw receipts are
`evidence/upgrade-pre-coalescing-repeat.log` and
`evidence/upgrade-coalesced-gate-override.log`.

### Valid large Nat can strand a single watched block

A test-only mock ICRC-3 Ledger now accepts an already Candid-encoded reply.
The host obtains a genuine small fixture reply and replaces only one unique
Nat LEB128 field with a valid, minimal larger Nat encoding. This keeps the
replicated reply below 2 MiB and removes the mock Ledger's earlier 5-billion-
instruction query-encoding limit. The backend uses the ordinary replicated
reader path. The mock artifact has SHA-256
`30e7d06bff873a7fd8739746c5b89c63b813eeab43fad3a35d67dcf65a1c2165`.

| Encoded Nat length | Qualifying watcher | Backend result | Observed cursor | Net backend cycles |
|---:|:---:|---|---:|---:|
| 64,000 bytes | Yes | Complete | 1 | 14,696,225,280 |
| 128,000 bytes | Yes | Complete | 1 | 58,027,431,302 |
| 256,000 bytes | Yes | Actual `CanisterInstructionLimitExceeded` at 40 billion instructions | 0 | 38,268,467,382 |
| 256,000 bytes | No | Complete | 1 | 317,030,122 |

The no-watcher control establishes that fetching and decoding this reply is
processable; the failure requires matching and scratch aggregation for one
subscriber. Since the cursor remains zero, the hard failure occurs before
the block's authoritative publication, not during later notification
dispatch. Exact subphase attribution still needs debug-only counters. The
encoded 256,000-byte amount is within the replicated response ceiling and
fits in one Ledger block. Halving request size down to one cannot make that
one matching operation fit. This is a demonstrated supported-workload
progress blocker, separate from permanent external failures, insufficient
cycles and physical storage exhaustion. Raw receipts are
`evidence/preencoded-nat-64k.log`, `evidence/preencoded-nat-128k.log`,
`evidence/preencoded-nat-256k-cursor.log` and
`evidence/preencoded-nat-256k-unwatched.log`.

The least disruptive design to review is a bounded arbitrary-precision
matching and scratch representation that can compare, retain and encode a
single large amount across genuine message executions, while preserving
the existing Nat semantics. It would be a material change to the temporary
accumulator and needs independent review before implementation. A fixed
numeric cap or silently skipped match would change the supported contract;
reducing page length cannot solve this case. The allocator finding and the
other previously listed targeted gates also remain open. Therefore this
phase stops here. No larger-page or adaptive-size work, canonical release
candidate, merge or deployment is justified by the current evidence.

### Upstream Candid correction under review

The preceding conclusion describes the pinned Candid 0.10.29 build. DFINITY's
Candid 0.10.31 release replaced the quadratic large Nat/Int conversion with a
linear-time conversion without changing the wire format. This branch now pins
the released Candid 0.10.41 and matching `candid_derive`. The lockfile also
replaces Candid's `binread` pair with `binrw` and adds its `array-init` and
`bytemuck` dependencies. The CDK, timers, Rust toolchain and generic ICRC-3
reader bounds are unchanged. The dependency security scan must remain a
release gate.

The same pre-encoded replicated ICRC-3 reply fixture, mock Ledger and
`opt-level=2` debug backend produced these results. Net cycles include the
whole local poll and are not isolated instructions for one conversion:

| Nat encoding | Candid 0.10.29 watched | Candid 0.10.41 watched | Outcome with 0.10.41 |
|---:|---:|---:|---|
| 64,000 bytes | 14,696,225,280 cycles | 188,783,848 cycles | Cursor committed |
| 128,000 bytes | 58,027,431,302 cycles | 351,173,152 cycles | Cursor committed |
| 256,000 bytes | 40-billion-instruction failure | 676,351,102 cycles | Cursor committed; exact Nat received |
| 512,000 bytes | Not tested | 1,326,482,022 cycles | Cursor committed; exact Nat received |
| 1,500,000 bytes | Not tested | 3,834,572,378 cycles | Cursor committed; delivery value unverified |
| 1,900,000 bytes | Not tested | 4,851,555,584 cycles | Cursor committed; delivery value unverified |

The 256,000-byte control without a watcher used 322,810,340 cycles with the
new dependency. The exact-value checks required rebuilding the mock subscriber
with Candid 0.10.41: its previous decoder exhausted its own 5-billion
instruction query limit at 256,000 bytes. A 1,000,000-byte exact-value debug
query caused the PocketIC server connection to close; its backend cursor had
already committed. That simulator failure is retained and is not counted as a
successful exact-value check. The 512,000-byte result is the largest verified
subscriber payload. The 1,900,000-byte reply is the largest tested replicated
response, below the fixture's 2 MiB ceiling. Delivery of the two larger
values was not queried; those runs establish backend cursor progress only.
Raw receipts are retained outside
the repository in `legacy-icp-recovery-evidence/candid-0.10.41-nat-*.log`.

This controlled dependency substitution resolves the reproduced 256,000-byte
watched-block progress failure without changing matching or scratch storage.
It does not establish a guarantee for every physically encodable Nat or every
subscriber population. The 2 MiB best-effort notification ceiling and
remaining allocator, upgrade and recovery checks remain separate review items.

### Focused safety and predecessor replay with Candid 0.10.41

The existing PocketIC regressions passed for orphaned durable poll ownership,
repeated size-one exhaustion, persistent scratch cleanup faults, watcher
continuation exhaustion and reserve-limited global dispatch. These include
delayed autonomous recovery from genuinely exhausted messages; they do not
prove that an intrinsically unprocessable single operation will eventually
become processable. No new production continuation or storage machinery was
added by this correction.

The exact deployed 512-block predecessor was replayed against a local
`opt-level=2` production-surface candidate. Both completed equivalent fixed
rounds. Values below are net local cycle-balance changes, including the
supervisor and other work, not isolated instruction charges:

| Appended irrelevant blocks | Predecessor cycles | Candidate cycles | Difference |
|---:|---:|---:|---:|
| 0 | 31,849,907 | 42,509,048 | +33.5% |
| 1 | 32,638,869 | 43,371,756 | +32.9% |
| 234 | 72,990,938 | 84,326,152 | +15.5% |
| 500 | 119,135,000 | 131,198,804 | +10.1% |
| 1,100 | 237,018,595 | 250,776,527 | +5.8% |

The first row represents a scheduled near-tip poll with fixed supervisory
overhead; the larger rows represent catch-up and have the same final block
progress. The Candid correction changes little in these ordinary small-Nat
workloads. This replay does not isolate dense admissions or fanout costs.
The raw receipt is `candid-0.10.41-predecessor-replay.log` in the retained
local evidence directory.

The in-flight Historian upgrade regression passed its cursor, subscription
and abandoned-hint assertions with the corrected dependency, but the old
callback logged the pinned CDK's `CallFutureState` trap and two `dlmalloc`
assertions in each of two identical runs. The same fixture, test binary and
mock modules with the earlier coalesced Candid 0.10.29 backend logged callback
traps without allocator assertions in a matched run. An initial new-Candid
run used an ordinary frozen Historian by mistake and failed to reach the
required gate; that fixture error is retained separately. The corrected
fixtures are `candid-0.10.41-upgrade-inflight-corrected-fixture.log`,
`candid-0.10.41-upgrade-inflight-repeat.log`, and
`candid-0.10.29-upgrade-same-fixture.log` in the local evidence directory.

The callback trap follows from an asynchronous reply arriving after upgrade
has removed its old call state. The allocator assertions have not been
attributed to Candid, CDK cleanup, the Rust Wasm allocator or PocketIC. Passing
state assertions alone do not establish that this upgrade path is safe.
This is an unresolved safety-review blocker. Do not treat the dependency fix
as a completed execution-safety release, produce canonical release artifacts,
merge, or deploy pending a focused lifecycle resolution and independent review.

### Stopped-canister lifecycle investigation

The IC management-canister specification recommends stopping canisters whose
implementations cannot handle callbacks from the previous module after an
upgrade. `stop_canister` first enters `stopping`, rejects new incoming calls,
and continues processing responses. It reaches `stopped` only after outstanding
responses drain. An `install_code` rejection is atomic. The supported operator
procedure therefore checks actual `stopped` status before an argument-free
upgrade, then restarts and verifies application progress.

Two local PocketIC fixtures use the same Candid 0.10.41 debug backend and
existing mocks. The idle fixture stops, confirms `stopped`, upgrades with `()`,
restarts, retains its subscription, cursor and pricing, confirms its worker
caller can still poke, completes the existing debug pricing and funding
maintenance calls, and processes a newly appended block through the restored
debug scheduler. The held-Historian fixture submits a management stop while a poll
has committed an earlier prefix and awaits a deliberately held response. It
observes `stopping` for three additional rounds, releases the response, then
observes `stopped`. After an argument-free upgrade and restart, the old cursor
and subscription survive, the staged admission completes, and a later block
is processed without another worker poke. The debug build intentionally needs
its existing `debug_start_schedulers` hook after upgrade; production
`post_upgrade` calls `scheduler::start()` directly. Neither stopped-upgrade
fixture emitted `CallFutureState` or `dlmalloc` diagnostics.

The earlier *running* in-flight upgrade still reproduces the CDK callback
trap and allocator assertions. Stopping avoids that lifecycle; it does not
repair arbitrary in-flight upgrades. The held-response fixture also shows
that an unresolved downstream call can keep the backend in `stopping`; a
controller must not treat an accepted stop request as proof that upgrade is
safe. These fixtures cover idle and a delayed Historian response. They do not
yet establish drain behavior for every Ledger, notification, funding or
pricing callback, or a direct stopped upgrade from the exact deployed
production module. Those remain review qualifications, alongside the wider
reader safety matrix. No production method, stable field or upgrade flag was
introduced for this investigation.

#### Supported-upgrade follow-up

The exact installed 512-block predecessor (`8514fd7d...171485d0`) was
rehearsed against the current candidate in PocketIC. A stopped, argument-free
production-Wasm upgrade retained its public instance profile, pricing, a
recorded demonstration result and the existing worker caller. After restart,
the production scheduler processed another appended Ledger block. A separate
official ICP Ledger fixture exercised a pending automated measurement across
the same exact-predecessor upgrade: the reader completed that measurement,
the daily history and public result survived, both prepared local worker
callers remained accepted, and the restored timers did not submit another
test in the same UTC hour. A subsequent ordinary timer cycle submitted and
processed the next measurement. These tests use a local validation Wasm, not
a canonical release artifact.

The held generic ICRC-3 Ledger fixture also stopped the backend while a
supervised reader continuation awaited a Ledger response. The management
status remained `stopping` until the response was released, then became
`stopped`. The existing pending-CMC fixture now uses the supported stopped
upgrade and confirms that its planned notification and surplus transfer
resume without a duplicate payment. Together with the earlier held-Historian
case, these cover representative Ledger retrieval, nested reader continuation,
admission and funding recovery paths. The tests do not claim to cover every
interleaving of one-way notification dispatch or every external failure.

The checked `icp-cli` 1.2.0 help supports `icp canister stop`, management
`status`, `icp deploy --mode upgrade --no-create`, and `icp canister start`.
The [operational procedure](../operations/deployment.md#deploy-canonical-artifacts)
requires an observed fully `stopped` status before upgrade and verifies normal
operation after restart. A canister that remains `stopping` is not ready for
upgrade. The running in-flight upgrade callback and allocator diagnostics
remain retained as an unsupported lifecycle limitation. No production
precondition, maintenance API or cancellation mechanism was added.

#### Final regression fixture alignment

The scheduled worker-poke pinned-boundary regression still checks one logical
poll, a retained pending wake and the exact later notification. Its old
assertions assumed that no block in a fetched page committed before a later
block's Historian response, and that the running poll had no pending timer.
Those assumptions predate the bounded reader. The test now requires the exact
first committed block prefix while the next block is held and expects the
supervised poll's recovery watchdog registration. The reserve-and-trap worker
regression and mutable-alias interleaving regression pass in isolated
processes with their normal test-only Historian fixture. No production reader,
scheduler, funding or notification code changed for this alignment.

The four historical `observed_54d8b4b_*` release rehearsals require
`release-artifacts/event_horizon.wasm` and its canonical manifest. This draft
intentionally has no canonical release package, so those release-package
tests are outside the applicable safety matrix. The exact deployed 512-block
predecessor is instead checked by the stopped-upgrade fixtures above. The
earlier complete-matrix attempts with a frozen ordinary Historian mock are
retained as fixture-setup failures; its query method cannot stand in for the
controlled update gate used by the interleaving regressions.

#### Applicable PocketIC matrix and supported lifecycle closure

The final isolated-process PocketIC pass selected 166 cases. It passed 158 on
the first run. Eight historical fixtures initially failed: two still performed
running production upgrades, and six assumed that a later failed block
discarded an earlier valid prefix from the same fetched page. The two upgrade
fixtures now stop, confirm `Stopped`, upgrade without arguments and restart.
The other fixtures now require the exact committed prefix, leave an unfinished
admission unpublished, retain no abandoned notification hint, and check that a
later successful scan progresses without duplicate latency samples. All eight
passed focused reruns on the final test source. The case-by-case receipts and
the initial failures remain retained outside the repository; the compact
review record is in [the final validation evidence](evidence/reader-safety-final-validation.txt).
No production reader, scheduler, financial, Candid or stable-state code changed
during this closure work.

Four older `observed_54d8b4b_*` tests require the absent canonical
`release-artifacts/event_horizon.wasm` package and its manifest. This draft
does not prepare that package, so they are not counted as executed. The exact
deployed 512-block predecessor was nevertheless exercised in the separate
stopped-upgrade and official Ledger regressions described above.

The supported procedure is stop, confirm fully stopped, argument-free upgrade,
start and verify. The exact-predecessor regression demonstrates retention of
instance configuration, pricing, worker authorisation, public latency history
and autonomous polling; the other stopped fixtures cover delayed Ledger and
Historian replies and pending CMC recovery. The old running in-flight upgrade
diagnostics remain retained as an unsupported lifecycle limitation. An external
response that never arrives can leave a canister in `stopping`; the operator
must resolve that condition rather than upgrading before `stopped`.

The subsequent local 512/1,024/2,000-block comparison and cautious restoration
policy are recorded separately in [legacy-icp-adaptive-review.md](legacy-icp-adaptive-review.md).
The safety-phase qualifications above remain in force for release acceptance.

The later [bounded adaptive reader release-candidate record](legacy-icp-adaptive-release.md)
reconciles these historical qualifications against the final package and managed
validation run. The running-upgrade callback and allocator observations remain
retained evidence of the unsupported lifecycle; they are not described as fixed.
