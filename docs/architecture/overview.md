# Architecture

```text
Patron ICP ─► Jupiter productive stake ─► Disburser/Faucet payouts ─┐
                                                                    ▼
                         ┌─────────────────────┐              raw ICP
Canonical ICP Ledger ───►│ Admission / funding │◄── Historian evidence
CMC ◄────────────────────│   Event Horizon     │──► operating cycles
                         │                     │
Observed Ledger ─────────►│ Trigger reader      │
                         └─────────┬───────────┘
                                   ▼
                              subscriber.poke
```

The observed asset and optional surplus recipient can differ per immutable
instance; the funding and surplus asset never does. Productive endowment
principal remains in Jupiter's staking path. Only maturity-derived raw-ICP
payouts reach Event Horizon, where retained ICP is converted through the CMC
into the common operating cycles pool. The planned 3,000 ICP protocol endowment
is a separate baseline funding stream from subscriber endowments and from any
liquid-cycles bootstrap; it is not a confirmed deposit or automatically shared
with independently deployed Event Horizon instances.

Canonical ICP is selected only by equality with the compiled ICP principal and uses the fixed legacy `query_blocks` adapter. Every non-ICP observed ledger uses the ICRC-3 adapter and must advertise ICRC-1, ICRC-3, and `1xfer`. This is deterministic dispatch, not fallback, and requires no Index. One reviewed Wasm supports every `observed_ledger` / `sns_root` / `surplus_canister` / `icp_admission_notifier` tuple.

Event Horizon consists of an autonomous backend and a separately controlled certified frontend.

## Poll lane

The legacy ICP reader starts with 512-block requests for both the shared stream and raw ICP admission and may step up to 1,024 after sustained full live replies. Interrupted attempts can reduce the effective limit; later successful full replies restore it cautiously. The ICRC-3 observed reader retains its 256-block ceiling. Each poll captures the first response's exclusive boundary (`chain_length` for ICP, `log_length` for ICRC-3) and never processes beyond it. Qualifying transfers independently accumulate the first qualifying block index and maximum `Nat` amount for each `(subject, target)`, capped at 256 combined specific matches per subscriber. Decoded blocks from the root ledger or its archives count as activity. Each subscriber receives at most one `poke(PokeNotification)`. Its explicit `global_activity` flag and subject-qualified `matches` are independent: global-only activity has a true flag and no matches, while specific matches may accompany either flag value.

The reader follows callbacks advertised by the configured root ledger to fetch the next unread prefix. Descriptors cannot advance a cursor. ICRC-3 referrals stay within the delegated interval and are limited to 16 archive calls per prefix. Subscribers own authoritative reconciliation.

## Admission and storage

A Faucet-origin payout memo is parsed as a global declaration or an ordinary/neuron single/range declaration. The staking transfer is not admission: Historian must confirm the exact route and a complete cumulative productive-endowment total at least equal to the current corresponding price when a later Faucet payout is observed. An admitted ordinary or neuron range expands to at most 256 individual watched-account entries in the existing map; overlaps merge to the least restrictive permanent threshold. Ledger matching remains one destination lookup. Stable memory remains additive:

| ID | Contents |
|---:|---|
| 0 | existing metadata and Ledger cursor |
| 1 | watched-account subscriptions with semantic `WatchTarget` values |
| 2 | immutable instance configuration and discovered observed profile |
| 3 | debug configuration in debug Wasm only |
| 4 | global subscriber set |
| 5 | daily pricing observations keyed by UTC day |
| 6 | current/frozen pricing state |
| 7 | authoritative funding state V2 for retained transfer, CMC notify, and surplus transfer |
| 8 | adaptive surplus epoch, observed minimum, and diversion level |
| 9–12 | aliases, external subscriptions and worker allowlist |
| 13–15 | automated latency and bounded public demonstration records |
| 16 | durable reader recovery and effective limits |
| 17–18 | temporary per-poll recipient and target scratch maps |

ID 1 keys are protocol-tagged: `0x00 || AccountIdentifier` for canonical ICP and `0x01 || principal_length || principal || effective_subaccount` for ICRC accounts. This permits one bounded stable map without reversing ICP AccountIdentifiers. ID 7 contains the canonical `FundingState` and initializes directly to `Idle`. ID 8 defaults to disabled/uninitialized level zero because that initialization is part of the live surplus policy. The new scratch maps are temporary and generation-scoped; committed cursors and admissions remain authoritative after interruption.

## Independent timer lanes

Production installs three one-shot timers: Ledger polling, hourly funding maintenance, and pricing maintenance. Each has a single-flight guard and replaces its prior timer when rescheduled. Pricing wakes at the next UTC day, freeze, or effective boundary. Funding and pricing use separate CMC calls and state. The funding lane may submit one bounded ICP measurement transfer before a fresh conversion. The existing ICP reader publishes measurements with its cursor. This feature adds no timer or reader.

The hourly lane also takes one liquid-cycles observation for the surplus controller. It remains the only financial worker. A split plan is durably serialized as retained Ledger transfer, CMC notification, then—only after successful mint and a second 150 T check—surplus Ledger transfer. New ICP is never added to an in-flight plan.

## Frontend

Certified assets remain embedded in the Rust frontend Wasm. Its reviewed static registry contains ICP live and IO planned and pins each entry's backend, observed Ledger, optional SNS Root, optional surplus recipient, and expected backend hash. A selected live backend supplies `get_instance` and ICP-denominated `get_pricing`; the immutable tuple must match before memo construction. No cookie, environment, URL, local storage, mutable service, or automatic discovery supplies principals. The frontend exports only certified `http_request`.

Daily pricing observation is a separate best-effort lane. It calculates the CMC query's current call cost before issuance and skips the day's attempt unless the liquid balance can retain the existing reserve floor after reserving that cost.

Generic backends may use the immutable admission notifier to wake their independent ICP reader through the same account callback. The ICP instance continues the combined scan. The generic backend retains periodic live-ledger reconciliation because callbacks are best effort.
