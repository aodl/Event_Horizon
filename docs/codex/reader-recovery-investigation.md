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
the production baseline. Logs are retained in
/home/codexdev/legacy-icp-recovery-evidence. The source and test changes are on
the local codex/legacy-icp-recovery branch. Additional work is required for
stable recovery across upgrades, independent recovery from child cleanup
failure, watchdog supervision of a failed parent callback, reserve behavior,
generic-reader stress, and bounded minimum-size processing. The supervisor's
unbounded self-call avoids overlap with a live child but cannot guarantee
recovery when the platform cannot execute or answer that child.

Larger-page experiments and adaptation were not started because the
single-block review found unbounded per-recipient processing. A production
draft PR would misrepresent this prototype's readiness.

The locked backend unit suite also passed all 107 tests, including the
independent randomized matching oracle. The instruction-exhaustion PocketIC
case and these checks validate the prototype only within the stated bounds.
