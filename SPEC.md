# Event Horizon v1 protocol specification

This file is the normative design contract for Event Horizon v1. Implementation complexity that is not required by this specification should not be introduced without an explicit design change.

## 1. Purpose

Event Horizon improves the responsiveness of canisters that react to compatible ICRC token ledgers without becoming part of their correctness path.

Event Horizon reads an immutable configured Observed Ledger and makes a best-effort target-aware `poke` when relevant activity is observed. Canonical ICP uses its fixed legacy `query_blocks` protocol; every non-ICP observed ledger must support ICRC-1, ICRC-3, and `1xfer`. Each poke contains an explicit `global_activity` flag and subject-qualified specific targets with first qualifying Ledger block indices and maximum qualifying raw transfer amounts. Each subscriber retains authoritative reconciliation.

A missed, rejected, delayed, or duplicated poke must therefore affect only latency.

## 2. Product and trust boundary

Event Horizon is a standalone downstream product powered by productive Jupiter
Faucet endowments. Endowed principal is staked through Jupiter and does not
enter Event Horizon's liquid balance. Event Horizon instead receives
proportional maturity-derived raw-ICP payouts, converts its retained share to
cycles, and spends the common cycles pool on polling, notifications, and other
operating costs. Neither yield nor uninterrupted service is guaranteed.

The Event Horizon backend:

- has six public queries for configuration, pricing, declaration preview and native timing evidence, an authenticated wake update, `poke`, and a controller-only, non-replicated `get_poll_diagnostics` query over bounded transient reader evidence;
- is intended to be observed in production while controlled, then made immutable by setting its controller list to empty;
- uses native public canister status and public canister logs for operational observability;
- is independently funded and operational after subscriptions have been admitted.

Jupiter Historian is used for admission verification. Jupiter Faucet and
Disburser remain correct without Event Horizon, but their current
implementations may consume authenticated Event Horizon pokes as optional
reconciliation acceleration.

## 3. Subscription declaration and permanent identities

The complete Jupiter payment memo is `E.<suffix>` for canonical ICP. `X` was retired before adoption and is not a current alias or route. The planned IO route is not published. Payment routing and identity resolution are separate: only `E` currently routes payouts to Event Horizon. The backend parses only the opaque suffix:

```text
<subscriber>
<subscriber>.<target>[:<amount>]
<subscriber>@<subject>.<target>[:<amount>]
```

Both references accept canonical/compact canister principals or cached permanent aliases `[A-Z][A-Z0-9]{0,7}`. Names are case-sensitive. The current Historian table contains only `E -> eo6ei-gaaaa-aaaar-qchra-cai`; A/B/C in examples are hypothetical registrations. `A@B.7` notifies A about B.7; `B@A.7` notifies B about A.7. Omitted subject means subscriber; explicit self and different aliases resolving to the same principal are semantically equivalent. Multiple aliases may name one principal. Alias publication grants no control or consent.

Cross-subject global declarations (`A@B`) are invalid, including explicit self without a target. Global, subaccount single/range, and neuron single/range remain the five classes. Targets use canonical unsigned decimal u64, including zero and u64::MAX. Neuron forms have exactly lowercase `n` (for example `A@B.n42` or `A@B.n0-2:0.01`). Ranges contain 2 through 256 targets inclusive, with checked endpoints; reject reversed, degenerate, overflowed and 257-target ranges. Reject whitespace, multiple/empty separators, malformed or unknown references, management/anonymous/non-canister principals, signs and leading-zero target integers.

Optional thresholds retain existing observed-token decimal precision, arbitrary-precision raw Nat units and inclusive matching. An omitted threshold uses the zero sentinel; explicit amounts must exceed zero, require a leading digit, and reject signs/exponents or excess precision. The complete routing memo remains at most 32 ASCII bytes. Alias spelling is preserved deliberately: `E.A.7` and a principal-spelled equivalent are different exact funding routes. Never pool or rewrite their endowments.

Observed amounts and thresholds use arbitrary-precision integer raw token units, never floating point. Omission is the zero sentinel and matches every incoming transfer; an explicit threshold must be positive and matching is amount >= threshold. Decimal thresholds require a leading digit, at most the verified observed-token decimals, no signs, exponent or comparison operator, and no empty colon. Fractional `.1`, leading-zero whole integers and zero explicit amounts are rejected. The 32-byte limit includes the complete payment prefix, references, targets and threshold. The local parser/preview accepts at most 256 ASCII suffix bytes to bound input; this does not relax Jupiter’s complete-memo limit.

### Historian alias synchronization

Each instance obtains aliases by replicated calls to the fixed trusted Historian `list_canister_aliases(record { start_after : opt text; limit : opt nat32 })`. Responses are `{ revision : blob; items : vec record { alias : text; canister_id : principal }; next_start_after : opt text }`. Use exclusive cursors and page size 128, at most 32 pages/4,096 entries and 64 KiB per encoded response. Every page must have the identical 32-byte revision. Validate strict sorting, unique valid aliases, valid canister principals, advancing last-item cursors, nonempty intermediate pages and a complete terminal page. Recompute SHA256 over ASCII `JUPITER_CANISTER_ALIASES_V1`, NUL, big-endian u32 count, then each alias/principal with u8 byte lengths, in ascending alias order. E-only golden revision is `89d9f25601962fb394ad9ebf34aaceccf46b833b9cfd3ed2dc7eb942e9d63625`.

Publish only a complete validated additive snapshot: never delete/reassign an accepted alias. Failure preserves the old cache. Stable IDs 9 (alias map) and 10 (revision, last successful and last attempted seconds) survive upgrades. A separate guarded scheduler lane attempts promptly after install and approximately once per UTC day, checks liquid reserve plus actual call cost on every page, and restores its timer after traps/upgrades. Record an attempt before awaiting; failures wait until the next scheduled opportunity, with no busy retry or interference with polling/funding. No authoritative heap-only cache is allowed.

Resolve identities at admission and store principals; matching never calls Historian. Unknown aliases reject admission, without replay after a later refresh: a subsequent qualifying Faucet payout supplies another opportunity. Direct principal declarations remain usable when refresh fails.

`preview_subscription(text)` shares admission's parser/resolver and returns `variant { Ok : record { subscriber : principal; subject : opt principal; scope : variant { global; subaccount; neuron_nonce }; start : opt nat64; end : opt nat64; target_count : nat32; minimum_units : opt nat; alias_revision : opt blob; aliases_refreshed_at : opt nat64 }; Err : text }`. It is a bounded, local-state-only query, with no awaits, writes, pricing mutations or external calls. Neuron previews require verified Governance. It proves syntax/resolution only, never funding, admission or delivery. The frontend debounces previews against its configuration-verified selected backend, discards stale replies and disables alias funding output until validated.

## 4. Watched accounts and independent relations

The subscriber receives notifications; the subject owns ordinary subaccounts or is the derivation controller for neuron staking accounts. Ordinary bytes are `24 zero bytes || number.to_be_bytes()`. Neuron bytes are `SHA256(0x0c || "neuron-stake" || subject principal bytes || nonce.to_be_bytes())`, owned by fixed NNS Governance or verified SNS Governance. A nonce is not a Governance neuron ID. Existing ICP AccountIdentifier and normalized ICRC Account derivations are unchanged and protocol-tagged.

Preserve stable IDs 0–8, including ID 1's existing `Subscription { subscriber; target; minimum_units }` encoding and implicit self meaning, without migration/reindexing. External relations use fresh ID 11, a bounded binary composite key prefixed by actual destination protocol/account, followed by subscriber, subject and target kind/value. Each relation has a separate record; prefix iteration finds interested watchers without scanning unrelated accounts or rewriting a large watcher vector. Self admissions still use ID 1; external admissions never overwrite self or another subscriber's threshold.

Semantic merge identity is `(subscriber, subject, target kind, target number)`, determined by principal bytes. Only that identity's minimum threshold can decrease. A/B/C can independently watch B.7. A watching B.7 and C.7 retains separate hints. Ranges expand once at admission. Staged overlays are multiwatcher-aware: they override only the same relation, preserve existing watchers, take effect only for later activity, and publish atomically with the corresponding contiguous cursor prefix with no intervening await. A failed commit unit publishes no partial admission; earlier committed prefixes remain authoritative.

## 5. Admission

A declaration is eligible for permanent admission only after both are true:

1. Event Horizon observes an authorised Jupiter Faucet raw-ICP payout to Event Horizon carrying that declaration in its ICRC-1 memo.
2. Jupiter Historian reports a cumulative qualifying Jupiter Faucet endowment for that exact raw-ICP route at least equal to the current account, range, or global admission price, and reports the result as complete/trustworthy.

The approved mainnet Faucet payout source is fixed in the production Wasm.

Admission is permanent. There is no expiry, deletion, subscriber balance, subscriber quota, configurable subscriber priority tier, or administration interface. The fixed global-first dispatch rule below does not create paid priority or preferential polling cadence.

The displayed price is the minimum qualifying cumulative productive endowment
for that exact declaration. A patron transfers ICP to Jupiter Faucet's
configured NNS neuron staking account with the routed declaration memo; the
staking transfer itself is not an Event Horizon admission event. Admission can
occur only after a later authorised Faucet payout reaches Event Horizon with
the declaration suffix and Historian reports complete qualifying evidence.
The reviewed production Faucet configuration applies a seven-day stake-
recognition delay, and payout processing may add further delay. Repeated
endowments to the same exact route contribute cumulatively, and any patron may
fund a declaration without controlling the subscriber canister. Cumulative
endowment principal is distinct from cumulative Faucet rewards distributed.
Subscriber consent or knowledge is not required for account, range, neuron or
global declarations. A patron may fund an irrelevant target or a lower effective
threshold; a valid callback from a trusted instance does not establish that the
subscriber wanted the subscription.

Global, range, and single-target declarations are distinct exact routes with class-specific prices. Ordinary and neuron singles use the account price; ordinary and neuron ranges use the range price. A range has one price regardless of width. The price in force when Event Horizon evaluates the declaration is authoritative. A declaration below that price remains unadmitted; later Faucet payouts may raise the exact-route total above the then-current requirement. Additional value for an admitted declaration creates no duplicate, priority, faster polling, or additional poke.

If Historian is unavailable/incomplete for one payout, Event Horizon does not persist an admission-retry queue. A later perpetual Faucet payout carrying the same declaration provides a natural later admission opportunity.

### Notification-driven reconciliation

A generic instance may set immutable `icp_admission_notifier : opt principal`
at installation. An absent value, including in historical install and stable
records, preserves ICP reconciliation on every generic poll. The canonical ICP
instance requires null and keeps its single shared legacy reader. A configured
notifier must differ from the instance, anonymous and the management canister.
The notifier is published by `get_instance` and cannot be changed by upgrade.

The production synchronous update `poke : () -> ();` promptly acknowledges an
accepted or coalesced request. Reconciliation and subscriber delivery proceed
independently. On a generic instance only the configured
notifier can request admission reconciliation. The canonical notifier still
sends the ordinary [subscriber callback record](candid/subscriber.did). Candid
allows the receiver to ignore the extra argument. The notifier principal alone
authorizes this wake. The existing ledger and Historian checks determine all
admission effects.

On a canonical ICP instance only principals in `allowed_poke_callers` can
request early execution of the shared ledger poll. The list defaults to empty,
which disables the endpoint. It contains at most 16 distinct principals and
excludes anonymous and management principals. Both roles check authorization
at ingress and inside the update. The caller supplies no authoritative
transaction information.

Canonical wakes use the existing poll lane and can advance its ordinary
deadline. Requests pending before a scan coalesce, and requests received
during it coalesce into one follow-up. Reserve Protection and delayed trap
recovery still apply. Autonomous polling continues at the existing cadence.

A pending request can advance the existing one-shot poll timer and coalesces
with work already scheduled or running. The same poll lane completes its
observed-ledger work and captures the existing global membership before the
reader can admit subscriptions. A fresh admission reader establishes its
prospective tip even if observed-ledger metadata is unavailable. That initial
request records only the tip. Configured admission scan starts are separated by at
least 60 seconds during a runtime. A poke after an admission attempt begins
remains pending for a later pass. An incomplete, failed or cancelled attempt
also leaves pending work. Reserve Protection still suspends this work. With no
hint, reconciliation is due at the first ordinary poll at least five minutes
after the previous attempt, subject to the current adaptive cadence. Standard
normally checks every ten minutes, Economy every hour, and delays can be longer.
Install and upgrade make admission due on the first eligible pass using the
existing prospective bootstrap and durable cursors. Pending work and scan
spacing are transient and recover through that pass.

Notifications remain best effort. Reconciliation reads required unread ICP
blocks through the configured root ledger and its archive callbacks.

## 6. Ledger reader

Event Horizon does not depend on an Index. If the Observed Ledger is canonical ICP, one legacy `query_blocks` scan supplies both Faucet admission and observed activity in ledger order. Otherwise the fixed Protocol ICP Ledger is scanned through `query_blocks` for admission while the configured non-ICP Observed Ledger is scanned through `icrc3_get_blocks`. ICP remains the only funding asset.

A fresh installation is prospective. On first successful Ledger observation it records the current chain tip and processes future activity only.

Each poll captures a fixed exclusive ending boundary from the Ledger chain length. The poll processes only the interval from its durable cursor to that boundary. Blocks arriving while the poll is executing belong to a later poll.

The legacy ICP reader begins at 512 blocks per request and may reach 1,024 after three fully used live requests with more pinned work remaining. A credible interrupted attempt conservatively halves its effective limit, as low as one block, and delayed autonomous recovery resumes from the first uncommitted block. Three later fully used live requests restore one step. Valid short replies, archive-only work, ordinary returned transport errors and reserve suspension do not promote the limit or independently prove resource exhaustion. The generic ICRC-3 reader retains a 256-block request and validation ceiling. Adjustment uses existing polling work and does not add a timer, Ledger tip query or public control.

Processing may span multiple message executions. Bounded account and global registry traversal and temporary per-poll stable scratch state preserve matching across planned continuations. A validated contiguous prefix, its required admissions and its measurement evidence publish with the corresponding cursor before any await; no cursor passes unfinished required block work. Scratch is not a delivery queue. An unexpected interruption or upgrade may abandon unfinished notification hints after already committed prefixes. A normally completed poll still attempts at most one deterministic, global-first notification per subscriber. A permanently invalid or unavailable Ledger, insufficient cycles, physical storage exhaustion, or a single operation beyond platform limits may prevent forward progress; reduced page size alone cannot resolve those conditions.

For each relevant transfer to an admitted watched account, Event Horizon records independently the minimum qualifying block index and maximum individual qualifying transfer amount for that subject-qualified semantic target in a transient sorted map keyed by subscriber. Generic amounts remain arbitrary-precision `Nat`. At most 256 distinct specific targets are retained per subscriber per poll; later new targets may be omitted, while retained targets may still lower their first indices and increase their maxima. Omission affects wake-up latency only. It separately records global activity and preserves ledger-order admission semantics. Event Horizon never enumerates the global registry per transaction.

Event Horizon attempts at most one poke to each accumulated subscriber. The notification independently reports qualifying global activity and specific matches. A subscriber with only a global match receives `poke(record { global_activity = true; matches = vec {} })`. A poll that processes no transactions produces no global poke.

Within a single completed poll, Event Horizon attempts all globally matched
subscriber pokes before attempting specific-only subscriber pokes. Each phase
uses deterministic ascending principal order; endowment amounts do not determine
ordering within a phase. Classification uses actual global-match state for the
relevant processed activity, including admission timing, rather than an empty payload
or merely having a global declaration. A mixed global/specific match belongs to
the global phase and still receives exactly one poke with its specific payload.
A failed or unaffordable global poke does not stop remaining attempts; every
attempt retains the liquid-cycles reserve check.

This is ordering of outbound call attempts by Event Horizon, not a guarantee of
delivery or remote execution order between different canisters. It does not
establish Index catch-up or completion and does not apply across independent
Event Horizon instances. No acknowledgement or completion response is awaited;
there is no retry or durable notification queue. Event Horizon does not discover,
query, inspect or wait for Index canisters.

## 7. Archives and history gaps

Both backend readers recover required unread blocks using callbacks advertised by
the configured root ledger. ICRC-3 callbacks may refer to another callback
within the delegated interval. The reader makes at most 16 ICRC-3 archive calls
per prefix resolution, including the first callback. A deeper route stalls at
the unread block until the route or the implementation changes.

An initialized cursor identifies the first unprocessed block. Each commit
requires a contiguous prefix of fetched, validated and processed blocks. A
descriptor, error hint or later block cannot cover missing content. A short
nonempty prefix can commit and the reader then asks the root ledger at the next
cursor. For legacy ICP, the first block index is meaningful only when the root
blocks vector is nonempty. The root tip remains fixed and exclusive throughout
the poll. Archive-local counts do not set that boundary.

Unavailable, malformed, empty or unresolved required reads stop the stream at
the unprocessed position. Ordinary later polling uses the same durable cursor
and scheduling rules. Every read uses bounded wait and protects the liquid
cycles reserve. Successful archive reads are ordinary processing. Storage
location does not change ordering, matching, admission or global activity.
Earlier committed prefixes remain durable if a later prefix fails. Such failures
can discard transient notification hints from the incomplete scan. Pokes are
best effort and subscribers retain authoritative reconciliation.

Fresh bootstrap starts at the root tip. Upgrades retain existing cursors and
recover outstanding history from those cursors forward.

## 8. Poke contract

```candid
type PokeTarget = variant {
  subaccount : nat64;
  neuron_nonce : nat64;
};
type PokeMatch = record {
  subject : principal;
  target : PokeTarget;
  first_block_index : nat64;
  max_amount : nat;
};
type PokeNotification = record {
  global_activity : bool;
  matches : vec PokeMatch;
};
service : {
  poke : (PokeNotification) -> ();
}
```

This is a deliberate breaking callback change: no existing subscriber population
requires compatibility. There is one method and one required record argument,
without a separate receiver protocol, optional arguments or fallback methods.
The subject is always present, including self subscriptions. Receivers authenticate
Event Horizon and filter subjects, targets and amounts against local policy;
funded subscriptions do not establish receiver consent.

`global_activity = true` means this subscriber had a qualifying global subscription
match during the completed poll. Specific matches are independently threshold-filtered
and may be present with either flag value. An empty matches vector never implies
global activity. A notification with `global_activity = false` and no matches is
never sent. Exactly one `poke` call is attempted per subscriber per completed poll.
Missing or trapping receivers cause no acknowledgement, probe, fallback or retry
and must not stop later recipients.

Aggregate by `(subject, WatchTarget)` under each subscriber. Deterministic item order preserves ascending subject principal order (byte length, then bytes), then ordinary numeric targets, then neuron nonces. Combined retention across every subject is 256 distinct identities, using the first-retained policy; retain updates to minimum index and maximum Nat after overflow. Global-first principal phases remain unchanged and use actual global-match state. Outbound calls remain one-way and reserve-protected using actual encoded payload cost. Distinct canisters' delivery/execution order and Index completion remain unguaranteed. Shared-account fanout is inherent work proportional to interested relations; measure it without quotas, dropped accepted subscriptions or changed pricing.

`max_amount` is the largest individual qualifying incoming transfer Event Horizon observed for that target during the completed poll, in raw observed-token atomic units. Numeric subaccounts sort first ascending, then neuron nonces ascending. At most 256 specific targets are retained per subscriber per poll. After the bound is reached, an already-retained target may still lower its first index and increase its maximum; additional new target identities may be omitted. Event Horizon sends at most one poke per subscriber per completed poll. Global-only activity has `global_activity = true` and an empty `matches` vector. Omission affects acceleration only, and `max_amount` is a prefilter hint, never proof of payment.

`first_block_index : nat64` is required (Rust `u64`). For each receiving
subscriber and retained semantic target in one successfully completed poll, it
is the smallest observed Ledger block index of a transfer that matched the
admitted target and satisfied the effective Event Horizon threshold when
processed. It excludes unrelated and below-threshold transfers, activity before
the relevant admission. Recovered archived transfers participate in the same aggregation.
It is not merely the poll or page start. Canonical ICP uses the validated root response index or archive request start,
plus checked offset; ICRC-3 uses each validated explicit block ID,
already normalized to `u64`. No additional reads or conversions are needed.

The two fields aggregate independently across transactions and pages:
`first_block_index = min(qualifying indices)` and
`max_amount = max(individual qualifying amounts)`. For subaccount 7, qualifying
transfers at blocks 12,450 (4 ICP), 12,453 (15 ICP), and 12,461 (8 ICP) yield
`first_block_index = 12450` and `max_amount = 1_500_000_000` atomic units.
These values may refer to different transactions; neither is a receipt or a
claim that the earliest transfer had the maximum amount. Page merge order does
not change these two values for retained targets. Aggregates are transient and
never extend across separate polls; stable state and cursors are unchanged.

Event Horizon's effective threshold may be weaker than the receiver's local
policy. With an Event Horizon threshold of 1 ICP and a local minimum of 10 ICP,
block 100 (2 ICP) followed by block 110 (15 ICP) correctly yields index 100 and
maximum 15 ICP. The first hint need not meet the subscriber's local minimum;
the subscriber must inspect authoritative records using its own policy.

The index belongs to the authenticated caller's immutable observed Ledger. It
is not an account's first-ever transaction, the subscriber's earliest unprocessed
transaction, a cross-Ledger identifier, a durable Event Horizon cursor, proof of
complete history, or evidence that earlier work is handled or no later work
exists. The subscriber's durable cursor is authoritative: a hint at 150 must
not skip unprocessed blocks 100–149, nor automatically rewind a cursor already
beyond 150. Prospective initialization is an explicit application policy.

Global-only activity carries no index. Specific-only and mixed notifications
carry an index on each specific entry. Mixed global/specific matches receive
one poke in the global-first phase, preserving both the global flag and every
retained specific match. There is no global block index, capability negotiation,
fallback, separate legacy protocol or per-subscription opt-in.

Jupiter Faucet and Disburser must separately adopt this exact callback contract
before coordinated deployment; their current receiving ABI is incompatible.
Their new receivers must authenticate Event Horizon, select matches whose
`subject` equals their own principal, and preserve existing local target and
threshold filters. Disburser-to-Historian forwarding is a separate mechanism
and is not implicitly changed by Event Horizon's callback ABI.

Direct-Ledger subscribers need no Index. They use bounded legacy ICP
`query_blocks` or generic `icrc3_get_blocks` reads, follow the corresponding
archive retrieval paths themselves when needed, and reconcile further history
from their own persistent cursors. Event Horizon serves no historical
records. It retrieves required unread blocks through ledger-advertised
archive callbacks, as specified in section 7. Direct reads can fail or be
stale: retain bounded retry/backoff, idempotent processing and independent
periodic reconciliation.
No hint establishes Ledger freshness, Index visibility or transaction completion.

Each Event Horizon backend observes exactly one immutable ledger. After the subscriber authenticates `caller`, that caller identifies the ledger context of the poke. A subscriber may trust multiple Event Horizon instances; `PokeTarget`, `first_block_index` and `max_amount` are interpreted within each caller's immutable observed-ledger/profile context. The ledger is therefore not repeated in every match.

The specific-target list is a wake-up hint only. It is not proof that a payment exists, contains no authoritative transaction data, and is not proof that no other Ledger activity occurred. The subscriber remains responsible for authoritative Ledger/Index reconciliation state and cursors for each observed ledger, plus independent periodic reconciliation.

There is:

- no complete transaction record, sender, memo, or transaction list;
- no proof of payment or proof that no other Ledger activity occurred;
- no acknowledgement processing;
- no retry;
- no durable notification queue;
- no delivery journal;
- no delivery or remote execution ordering guarantee (the fixed outbound-attempt ordering is defined in section 6).

Caller authentication identifies the instance, not subscriber consent or local
authorisation. Each receiver maintains its own trusted-caller-to-observed-Ledger
mapping, approved target set, local minimum amounts in that Ledger's atomic
units, and intentional global-interest policy, independently of admitted
subscriptions. A scoped receiver rejects empty hints, unapproved targets and
below-local-threshold maxima before Ledger/Index reads or other expensive calls.
No Event Horizon subscription lookup or external authorisation query is needed.

An intentionally global consumer treats `global_activity = true` as a wake-up,
including when specific matches are also present. Without intentional local global
interest, the flag alone is cheaply ignored; only locally approved subject/target
matches meeting local thresholds schedule work.

The target identity, first block index and per-target maximum are aggregate hints, not
authoritative transaction data, payment receipts, finality proofs or Index-
visibility guarantees. Relevant wakes are coalesced into bounded authoritative
reconciliation; the independent periodic timer uses the same path. Cursors/state
are independent per observed Ledger. Productive-endowment requirements, cheap
local rejection and bounded/coalesced work limit unwanted-work exposure without
guaranteeing that every cycles-drain attack is uneconomic. This is recipient-side
defence in depth, not backend-enforced authorisation. See the
[subscriber guide](docs/subscriber-guide.md) for the recommended handler and
threshold-poisoning example.

Because Event Horizon reads the Ledger directly, a poke may arrive before an
Index exposes the triggering transaction, even with global-first dispatch.
Index-dependent subscribers should consider a coalesced second reconciliation
approximately five seconds after the initial pass, unless sufficient catch-up
is already reliably established. This illustrative delay is not a protocol
guarantee: an Index may lag longer. The subscriber owns bounded retry/backoff
and independent periodic reconciliation; direct Ledger readers need no
Index-specific second check. See the subscriber guide for timing and cycles
safety.

## 9. Pooled funding

All Event Horizon cycles are a common operating pool. There is no attribution of cycles expenditure to individual subscriptions.

Recurring Jupiter Faucet payouts attributable to account, range, and global
endowments enter Event Horizon's common operating pool. Endowed principal
remains in Jupiter's productive staking arrangement and is not directly
available for Event Horizon to spend. Different admission tiers create no
subscriber-specific cycle allowances or priority.

Larger endowments do not buy priority or lower latency.

The intended launch plan adds a 3,000 ICP productive protocol endowment through
Jupiter Faucet. It is a planned source of recurring baseline payouts, not a
hardcoded constructor value, confirmed existing deposit, guaranteed yield, or
liquid cycles. Subscriber endowments add separate productive backing. A
separate liquid-cycles bootstrap may be required to enter and sustain
Continuous mode at 100 T while initial Jupiter payouts are pending; Continuous
still exits below 60 T.

Raw ICP accumulated in Event Horizon is periodically classified once and moved by one serialized funding state machine. The retained leg uses the ICP Ledger's legacy `transfer` method to the CMC account identifier derived from Event Horizon's principal, with the standard top-up memo, followed by `notify_top_up(block_index)`. Value-moving Ledger calls use guaranteed-response (unbounded-wait) semantics while their deterministic identities remain persisted. The CMC leg deliberately does not use `icrc1_transfer`.

Production surplus diversion is enabled only when immutable install-time `InitArgs.surplus_canister` is `Some(principal)`. The value is persisted once in `InstanceConfig`; ordinary upgrades take no configuration argument and preserve it. `None` resets the policy to level zero, creates no entitlement, and preserves the single-transfer CMC behavior. There is no runtime setter or surplus API. When enabled, the receiver is the designated canister's default all-zero-subaccount ICP account; Event Horizon calls no method on it and has no responsibility for its later treasury or governance behavior. Anonymous, management-canister, and self recipients are rejected at installation.

The hourly funding lane records the lowest **observed** liquid-cycles balance in fixed seven-day epochs. The first observation after enabling starts the first epoch at level 0. An observed minimum at least 150 T raises the persistent level by one; a minimum from 100 T inclusive to 150 T exclusive lowers it by one; a minimum below 100 T resets it to zero. Levels are bounded to `0..19`, and each level represents five percentage points, so diversion rises by at most 5 points per epoch and never exceeds 95%. Processing a long gap applies at most one transition and starts a fresh epoch from the current observation. No historical epochs, burn-rate accounting, or additional timer exist.

At planning time, a current liquid balance below 150 T forces effective diversion to zero without immediately changing the stored level. For raw balance `B`, current Ledger fee `F`, and effective percentage `P`, `P = 0` retains the existing `B - F` CMC transfer. An active split requires `B > 2F`, sets `allocatable = B - 2F`, computes `surplus = floor(allocatable * P / 100)` with overflow-safe integer arithmetic, and assigns the remainder to retained funding. Zero/dust legs fall back to the single CMC transfer. Thus rounding favors Event Horizon and even level 19 intentionally retains approximately 5% of fee-net funding.

The complete plan is persisted before value moves, including the surplus destination account and fixed memo. The retained transfer and successful CMC notification must finish before the planned surplus transfer identity receives its deterministic creation time and may be submitted. Every pending plan continues with its frozen destination and memo and never reconstructs either from instance configuration. Immediately before that surplus transfer, liquid cycles must still be at least 150 T; otherwise the surplus leg is cancelled and its ICP remains for a later conservative plan. ICP arriving during a pending plan is outside that plan. CMC refund or terminal failure cancels its planned surplus.

The surplus transfer uses legacy Ledger transfer recovery to the frozen default account with memo `6004796182999946033` (big-endian ASCII `SURPLUS1`). A pending transfer is self-contained: destination account identifier, memo, amount, fee, and creation time are all stable. Acceptance or duplicate recovery completes the plan. Uncertain outcomes retain the exact identity; definite no-debit outcomes clear it for later replanning; `TxTooOld` logs `SURPLUS_TRANSFER_IDENTITY_EXPIRED`, clears it, and preserves autonomous liveness. There is no transaction-history recovery, administrative repair, or second money-moving worker.

Only the minimum durable financial state necessary to avoid duplicate/stranded value is retained. One durable `FundingState` at stable-memory ID 7 atomically describes the next retained CMC transfer, CMC notification, or surplus transfer action and initializes directly to `Idle` on first installation. A split plan freezes the complete future surplus destination, memo, amount, and fee before the retained transfer begins.

## 10. Dynamic admission pricing

The CMC's integer `xdr_permyriad_per_icp` is the sole pricing input. Event Horizon stores at most one successful observation per UTC day and makes roughly one ordinary observation attempt per day. Before issuing the nonessential CMC query it requires the current liquid cycles balance to cover both `RESERVE_PROTECTION_CYCLES` and the query's current `Call::get_cost()`. A day skipped to protect the reserve is consumed as that day's attempt. Failed, skipped, or missed days cause no retry loop, alternate oracle, or backfill.

The history window contains the current UTC day bucket and the preceding 1,460 UTC day buckets, for at most 1,461 observations. Expired buckets are discarded at pricing maintenance. The first successful observation after a fresh install or an upgrade without pricing state becomes the initial latest rate and rolling floor; initial prices are therefore 10 ICP for an account declaration, 20 ICP for a range declaration, and 1,000 ICP for a global declaration.

For retained floor `F` and selected latest rate `C`, prices are calculated independently with overflow-safe integer arithmetic:

```text
account_icp = ceil(10 × F / C)
range_icp   = ceil(20 × F / C)
global_icp  = ceil(1000 × F / C)
```

Prices are whole ICP and each economic basis is rounded independently. The
range result is not twice the rounded account result, and the rounded global
result need not be exactly 100 times the rounded account result. Because
`ceil(20F/C) = ceil(ceil(1000F/C)/50)`, the public/current range value is
derived with overflow-safe ceiling division from the durably stored global
value. This leaves the stable internal account/global `Price` encoding
unchanged.

This 100-to-1,000 ICP policy change is a prelaunch pricing-state boundary, not
a stable-state migration. A stored global price produced under the old basis
must not be interpreted with the new divisor. The canonical deployment may use
a controlled reinstall only after operators verify that no subscriptions,
pending financial state, or other obligations require preservation and
explicitly approve the destructive reset. Reinstall discards pricing,
observations, cursors, subscriptions, and pending funding state; subsequent
ordinary releases remain argument-free state-preserving upgrades.

Prices may become effective only at 00:00:00 UTC on the first day of a month. The next price is frozen exactly seven 24-hour days before that timestamp. Only observations recorded strictly before the freeze timestamp participate in that calculation; later observations can affect a subsequent epoch. A frozen price is immutable. If the latest participating CMC rate timestamp is more than seven 24-hour days old at freeze, the current prices are carried forward and marked stale rather than recalculated. At the effective timestamp the frozen price becomes current.

`get_pricing : () -> (Pricing) query` is read-only and tightly bounded. It returns account, range, and global current and optional frozen prices, initialization state, effective and freeze timestamps, retained floor and latest observations with timestamps, and the stale carry-forward flag. It returns no subscriptions, status, logs, or administration controls.

## 11. Global polling cadence

`T = 10^12 cycles`.

| Mode | Added delay after completed poll | Enter at | Exit below |
|---|---:|---:|---:|
| Reserve Protection | ordinary polls suspended | — | 1 T |
| Economy | 1 hour | 2 T | 1 T |
| Standard | 10 minutes | 5 T | 3 T |
| Fast | 2 minutes | 10 T | 6 T |
| Very Fast | 10 seconds | 25 T | 15 T |
| Continuous | 0 | 100 T | 60 T |

Hysteresis is stateful. A balance increase may jump directly to the fastest mode whose entry threshold is met. A balance decrease retains the current mode until its exit threshold is crossed, then falls back as far as necessary.

Continuous means no deliberately inserted delay after one complete poll; polls never overlap and execution must yield between bounded asynchronous operations.

Every scheduled poll refreshes the mode from liquid cycles before entering ordinary Ledger work. Reserve Protection performs no ordinary poll and rearms the existing one-hour reserve recheck. Funding and pricing/recovery scheduling remain independent, and the Ledger clients retain their per-call reserve checks.

Polling, funding, and pricing are independent one-shot, single-flight lanes. If the pinned async runtime cancels a lane after a post-await trap, synchronous cleanup releases only that lane and installs one delayed attempt at the existing reserve-recheck interval when no replacement timer exists. It does not resume work directly or rewrite durable financial state; the replacement invocation follows the ordinary state machine. This rule does not promise recovery from out-of-memory or invalid stable state.

## 12. Production observability and immutability

The production install configuration is immutable `observed_ledger` plus optional `sns_root`, optional `surplus_canister`, and optional `icp_admission_notifier`. `surplus_canister` is an independent canister principal and need not belong to the observed Ledger, SNS, or Jupiter; all diverted value remains ICP. Canonical ICP requires `sns_root = null`, uses legacy `query_blocks`, must advertise ICRC-1, and reports ICRC-2 support independently of ICRC-3 block types. Every non-ICP observed ledger must advertise ICRC-1, ICRC-3, and `1xfer`; `2xfer` is optional. Symbol (bounded to 32 UTF-8 bytes), decimals, and transfer-from support are queried and persisted once. The Protocol ICP Ledger, NNS Governance, CMC, Jupiter Faucet, and Jupiter Historian remain Wasm-level compiled trust anchors. The same reviewed production Wasm serves every instance and contains no recipient-specific build input.

Admission and observed activity have separate prospective durable cursors. Fresh ICP streams bootstrap to legacy `chain_length`; fresh generic streams bootstrap to ICRC-3 `log_length`, without replay. When both roles use ICP, one legacy page stream feeds both roles in authoritative block order and both cursors commit together. Otherwise failures are independent and observed scanning precedes admission so new admissions are not retroactive. Both readers follow bounded ledger-advertised archive callbacks as specified in section 7. Cursors advance only across fetched, validated and processed block coverage.

Global subscriptions match every processed block. Specific targets match only incoming `1xfer`, `2xfer`, or backward-compatible `tx.op = "xfer"` transfers to their resolved watched accounts. Thresholds are observed-token units; subscription prices and endowments are ICP.

The production backend exposes the six read-only queries listed in [Production surface](docs/architecture/production-surface.md) and the synchronous `poke : () -> ();` update. The release audit rejects every other application method. Canonical instances accept `allowed_poke_callers : opt vec principal` at installation and an optional replacement list at upgrade. Argument-free upgrades and a null replacement preserve the list. An explicit empty vector disables worker wakes. Generic instances use their immutable notifier and accept only an empty or absent worker list. There is no policy setter.

Before controller removal:

- set `status_visibility = public`;
- set `log_visibility = public`;
- use a deliberately small rolling log and emit exceptional transitions only;
- verify the reproducible production Wasm hash and mainnet constants;
- observe real cycles burn, crawl liveness, funding conversion and subscriber behaviour.

Immutability means an empty controller list, not transfer to a blackhole canister.

## 13. Frontend

The frontend is a separately controlled Rust canister serving certified HTTP assets embedded into its Wasm. Its module hash therefore commits to both serving logic and frontend assets.

The canonical public frontend origin is
`https://www.event-horizon-icp.com/`. The frontend must certify and serve the
exact ownership declaration at `/.well-known/ic-domains`, and must serve its
versioned social-preview JPEG locally with static canonical, Open Graph and X
metadata in the original HTML. The apex-domain redirect is external operator
infrastructure, not canister routing. The custom asset origin must not replace
the reviewed `https://icp-api.io` host used by browser agents, and it must not
introduce host-derived runtime configuration. Static certification covers the
HTML and image bytes; it does not make the image's Ledger-count snapshot live.

The certified frontend embeds a reviewed static instance registry in its JavaScript asset and therefore in the frontend Wasm. Browser queries use each selected backend principal directly. No frontend update call is involved. It uses `get_instance` to verify immutable configuration/profile and `get_pricing` for authoritative admission prices. It displays authoritative account/range/global current and frozen prices, exact UTC timestamps, floor/latest observations, and stale carry-forward state. Its builder exposes global, ordinary single/range, and neuron single/range modes when supported, validates without repairing input, and continuously reports complete memo bytes against the 32-byte limit. The exact CMC integer rates are formatted for display with four decimal places as XDR/ICP. It recommends a frozen higher upcoming requirement because Faucet payout and admission are delayed; it does not recommend a lower frozen price before that price becomes effective. Backend admission remains authoritative.

Selecting another live instance immediately clears the previous memo and
funding instruction and disables construction while the new configuration is
pending. The existing generation guard prevents either stale successes or
stale failures from restoring an older instance's output.

The landing hero independently displays the selected reviewed observed ledger's
complete history total, including history predating Event Horizon. Canonical
ICP is labelled **ICP ledger transactions** (all transaction kinds); a reviewed
generic entry is labelled **<registry name> ledger records**. This is neither a
backend processing count nor evidence of catch-up, active polling, notification
delivery or service health. The prospective backend cursor cannot substitute
for a processing count because it begins at the installation tip.

The static registry explicitly selects `icp-chain-length`, `icrc3-log-length`
or no counter. The browser queries only that entry's `observedLedgerCanisterId`
through the configured API host, using `query_blocks({start:0,length:0})`
(`nat64`) or `icrc3_get_blocks([{start:0,length:0}])` (`nat`). `chain_length`
and `log_length` are counts, without index adjustment. No transaction bodies,
archive callbacks, Index, proxy, aggregator or alternative-method discovery are
used. IO remains planned and makes no ledger request. Missing or unknown source
modes fail closed. The mainnet root key and normal SDK verification remain in
force; static frontend certification does not certify the runtime total.

### Hero fact navigation

Keep the four hero facts in their existing sequence as a semantic navigation
region labelled “Explore Event Horizon”. Each native fragment link contains a
decorative local brand icon and its complete label: GitHub / Open Source &
Verifiable (`#open-source`), the existing Event Horizon favicon / Designed for
Immutability (`#immutability`), Jupiter Faucet's actual favicon / Productive
Endowment Funding (`#endowment-funding`), and the official full-colour ICP
infinity / Powered by Internet Computer Protocol (`#internet-computer`). Brand
artwork retains its design/proportions and is served as certified local assets;
do not add runtime icon services or recolour marks. Preserve the wide four-column
hero layout and compact art/title/counter separation. Links must have visible
keyboard focus, usable tap areas and responsive wrapping without overflow.

Place four uniquely labelled explanation sections after Principles and before
additional instances. Use native fragment navigation/history and reduced-motion
scrolling, with unobscured focusable targets. Explain public source and
reproducible Wasm separately from live canister/configuration/controller checks;
describe controller removal as intended finalisation after operational
acceptance, without asserting completion. The frontend remains separately
controlled. Explain delayed evidence-based subscription admission, productive
ICP principal, recurring pooled operating receipts, and conditional service.
Explain ICP hosting and best-effort notifications without changing the ICP-only
funding path for independent non-ICP observing instances. External resources
are separate, clearly identifiable actions within these sections.

### Instance operating status

The selected live instance's Network panel may independently read public native
management **queries** `canister_status` and `fetch_canister_logs`, routed to
the reviewed backend principal through the fixed API host. These calls must not
change canister settings or use a controller identity. Private/unavailable status
or missing retained reports produce an unavailable display; planned instances
make no requests. No new Event Horizon application method is required.

Show the queried total cycles balance separately from the last reported
operating mode and liquid cycles in existing `HEALTH` / `POLL_MODE_CHANGE`
records. Label and date both readings. Actual cadence has hysteresis: never
infer its mode from total balance or promote the displayed mode from a threshold
comparison. Progress and the deficit to the next entry threshold use the
**reported liquid balance**, explicitly dated, rather than claiming a current
liquid measurement. Use exact integer cycle arithmetic, bounded progress, and
the existing production entry table; Continuous has no higher tier. A reported
tier is not evidence of a completed Ledger poll or notification delivery.

Refresh immediately and 60 seconds after each completed attempt, with a
10-second abortable deadline, reused agent/actor, normal mainnet verification
and no SDK transport retries. Hidden pages suspend and abort owned work; a
selection change or positive configuration mismatch retires old responses.
Status failures must not affect pricing, memo verification, or the independent
ledger-history counter. Runtime readings are not certified by the frontend's
static asset certificate tree. No backend interface, polling policy or runtime
accounting machinery is added.

### Hero branding and sampled ledger-history rate

On compact layouts (maximum width 81.25rem or aspect ratio at most 1/1),
reserve the cropped SVG's full aspect-ratio height before the full heading,
lead, memo CTA and facts. These texts must not overlay the artwork. The ledger
statistic is the sole content exception: keep it unboxed and right aligned in
the artwork's lower-right first-view area, independently of the main text.
On narrow portrait screens, place it close to the artwork's lower edge without
allowing any part of its layout box to extend below the SVG background.
Long values/errors may expand the region to preserve readable nonoverlapping flow.
Wide desktop keeps its existing title/artwork composition and statistic near the fourth hero link.

The small `EVH.` link fits the artwork's dark corner on the same compact
layouts as the art-first hero (maximum width 81.25rem OR aspect ratio at most
1/1). Do not apply a separate landscape-only eligibility condition: it would
hide the mark on near-square/tall screens before heading visibility is checked.
It defaults hidden and may appear only while the actual full heading lies
below the viewport or partially revealed at its bottom edge. Allow at most
128 CSS pixels of the full heading, capped to three quarters of its height, before
hiding the compact mark. This bottom-edge tolerance avoids eager disappearance
for a partial reveal; exceeding that allowance replaces the compact title. Do not
resurrect it when the heading leaves above the viewport.
The compact label exists because the large title would cover important artwork;
viewport width/aspect alone does not establish title visibility on tall or zoomed
screens. A viewport observer plus initial geometry check, resize/reflow/scroll
handling and cleanup must enforce this rule. Fail closed if observation cannot
be established. Hidden branding must not be focusable or clickable. Preserve
the title anchor and the existing `EVH.` spelling. Visibility changes use a
short opacity transition so viewport and text reflow do not make the mark flash;
bursty geometry events are coalesced before changing state. A fading-out link is
removed from focus, pointer interaction and the accessibility tree immediately.
Reduced motion changes visibility without a transition. Source comments and
browser regressions must preserve the art-first layout, bounded bottom-edge title
tolerance and non-flickering transition.

The label precedes the large grouped count; the subdued rate is to its left,
without brackets or a tilde, and may wrap on narrow screens. Routine refresh and
About copy are hidden visually, with an accessible explanation and no manual
pause control. Transient refresh failures stay quiet; persistent delayed-data and
inconsistent-data notices remain visible. Reserve space for the notices so their
appearance/recovery cannot jolt the number or label. No viewport-fixed or sticky
statistic is allowed; scrolling and text zoom must remain readable.
The label, rate and count use a substantial dark text shadow for contrast over
both the light and dark portions of the artwork, without adding a panel or fill.

The rate is recent average growth of accepted ledger-history totals, not
instantaneous TPS, animation speed, Event Horizon throughput or all Internet
Computer activity. Use only existing successful browser-ledger samples and
actual monotonic receipt intervals: BigInt count delta divided by elapsed time.
Retain at most 32 samples from the latest 60 seconds; require at least 3 seconds
between oldest and newest samples. Before then show `— tx/s` (or `— records/s`) rather than a numeric rate. Keep this placeholder visible while a supported counter is delayed or retrying; planned, unsupported and configuration-mismatched selections omit the rate. Equal totals
over a valid span yield zero. Use grouped, rounded one-decimal approximations;
a positive rate below 0.1 must say `<0.1`, never a false zero. ICP uses `tx/s`;
generic ICRC-3 uses `records/s`. Never derive a rate from animated values, add
queries/timers, persist samples or convert totals/deltas to floating point.


The first rate may use the short three-second warm-up span and is correspondingly noisy; subsequent samples grow the averaging span toward the existing one-minute window. The three-second wait starts after the first accepted response; network latency can delay availability. Steady polling remains 15 seconds after attempt completion.

Selection, configuration mismatch, hidden suspension, failed/lower replies,
delayed data and disposal invalidate rate history. Recovery/resume requires new
samples; retain the independent same-ledger high-water check. Reduced motion
retains sampling and rate calculation with direct totals and static artwork.
Tab suspension retains the last displayed sampled rate while resetting its receipt-sample history. On return, hold that estimate until at least 3 seconds of new accepted samples can replace it; identify the held estimate as last known in its accessible description. Hidden tabs still suspend polling and artwork. Failures, contradictory samples, freshness expiry during active sampling, and selection changes still clear the rate.

Expose the exact accepted total and approximate recent-average description
quietly, without per-frame/sample announcements. Query timing, low sampling
frequency and replica freshness limit precision; neither rate nor total is a
certified or exact instantaneous ledger tip.

The first accepted total is displayed directly. Subsequent increases interpolate
linearly in exact integer arithmetic over about 15 seconds, never decreasing
within a selection or exceeding the highest accepted total. Equal samples
refresh the accepted-response timestamp without extending animation. Quiet data
stops moving. A placeholder precedes success; a retrieved zero is valid. Display
lag and replica freshness limits are explained through a keyboard-accessible
control. The numeral is not a live announcement; assistive technology receives
the latest exact sample once.

Sampling is single flight: immediately, one warm-up approximately three seconds
after the first accepted baseline, then approximately 15 seconds after each
attempt completes. Each attempt has a thirty-second deadline covering initialization
and query transport; SDK transport retries are disabled in this client. Failures
back off 30/60/120 seconds (capped), preserving the last accepted value and time.
An established total retries quietly through brief failures. After three minutes
without acceptance the display shows a restrained delayed-data notice. These
are browser display settings, independent of backend polling cadence. Lower totals
are rejected without refreshing time or resetting backoff; three such responses
since the last acceptance produce an explicit inconsistent-data state. A later
nondecreasing sample recovers it.

Hidden pages suspend polling and numeric animation and retire owned requests. Selection
changes clear the statistic immediately. Resuming or recovering delayed data
establishes a direct baseline instead of animating unseen history, while
retaining the same-ledger high-water check across suspension. Dynamic reduced
motion shows accepted samples directly and selects static artwork, while keeping
sampling unless hidden. Artwork additionally pauses on blur; blur alone
does not suspend ledger sampling. There is no manual pause control. Repeated SVG loads synchronize both CSS and SVG timelines.

The counter starts from the reviewed registry independently of pricing. Positive
configuration mismatch disables it without following an unexpected principal.
Transport failures remain isolated from configuration verification, pricing and
the fail-closed memo builder. The component owns its transport cancellation,
timers, animation frames and listeners; disposal prevents late work from changing
any current selection. No backend method, stable state or production protocol
change is involved.

Page-local decoded watcher lists may be reused for repeated destination accounts to bound repeated stable decoding costs. The shared ICP reader invalidates the affected account cache immediately when staging an admission or threshold change; later transfers see the updated relation, earlier transfers are never revisited. These caches are transient, bounded by the page destinations, and discarded after each page. They store subscriptions, not transaction history.

## Native ICP processing measurements

The hourly funding lane may send one 1-e8 legacy ICP transfer per attempted
UTC hour from the canister's default account to itself with memo `EHPROBE1`.
The sender gets the amount back and pays the queried fee. The fee must be
positive and at most 10,000 e8s. The reader must be bootstrapped and liquid
cycles must meet the Economy entry threshold. Pending CMC or surplus work
takes priority. The lane keeps a discretionary float of up to 168 fees plus
1 e8 in the ordinary account and releases it for funding below the Economy
entry threshold or in Reserve Protection. A possible in-flight fee debit is
deducted conservatively before planning. Ordinary conversion and optional
surplus splitting use the balance available after this adjustment.

The opt-in Free Cloud Engine Nano profile uses the same hourly lane for
measurement maintenance and eligible self-transfers at zero actual cycles.
It retains the bootstrap, fee, ICP balance and pending-intent checks.
It performs no CMC or surplus work and has no use for a discretionary funding
float. The ordinary profile retains its cycle thresholds and funding policy.

The funding lane persists the time, fee and attempted hour before the bounded
call. The configured amount, memo and default-account identity are fixed.
A success or duplicate response may annotate the pending intent with its block
index. A definite rejection is recorded as unmeasured. Uncertain transfers
are never retried. One outstanding intent can be observed for up to 24 hours.
Expiry is unmeasured and leaves ordinary funding free to continue. A late
reply cannot restore an intent the reader already completed. There are no
catch-up submissions or poll requests from the measurement path.

At successful legacy prefix publication, the reader checks the exact pending
identity against ordinary transfers, including the recorded block index when
known. The processing timestamp is captured in the same message as cursor
advancement. Scheduled latency is the canister-clock difference from submission
to the committed prefix. Canonical ICP uses the shared reader. Other instances
measure the raw ICP admission reader, independent of their observed-token
reader. The sample includes ledger acceptance and any normal wake, scheduling
and scanning delay. It does not attribute a wake to a particular worker or
measure callback delivery.

Up to 256 recent positive external transfers to the default account retain
a block index, Ledger block timestamp and Event Horizon processing timestamp.
Self-transfers, the authentic Faucet account and recognized CMC refund accounts
are excluded. The approximate difference uses the two canister clocks.
Negative differences are unavailable. Contributions enter the existing
funding pool, are non-refundable and do not create subscriptions. Results are
local-state lookups with deterministic oldest-first eviction. They never
enter the scheduled statistics.

The rolling window includes samples with `now - 24h < processed_at <= now`.
Up to 48 recent successful receipts cover this window. Minima, maxima and
arithmetic means use integer sums and counts. Zero observations produce
unavailable statistics. Daily entries aggregate each successful sample once
in its processing UTC day. The newest current day is partial. The trailing
7,305 UTC days are available in ordered pages of at most 366 records. Hourly
maintenance prunes expired records in bounded batches. Daily cadence is the
last observed configured policy from page processing or funding maintenance.
It is neither a measured interval nor a guarantee of processing latency.
Continuous expresses zero intentional wait. Reserve Protection suspends
ordinary polling. Generic ICP admission retains its separate gating and pacing.

Canonical workers also treat positive ordinary incoming transfers to the
backend default account as relevant. Admission discovery still requires the
authentic Faucet path. The same per-pass wake, certified acknowledgement and
checkpoint rules apply. The public surface gains no spending, measurement injection, reader
trigger or administration method.
