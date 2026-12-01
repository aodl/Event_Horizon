# Native ICP processing latency

The hourly funding lane may submit a legacy one-e8 transfer from the canister's
ordinary ICP account to itself. ICP Ledger debits the amount plus the queried
fee and credits the amount back. The released DFINITY Ledger fixture in
`tests/fixtures/native-latency.provenance.txt` verifies the net debit and the
recorded ordinary transfer, including the sender, recipient, fee, memo, and
explicit creation timestamp. `EHPROBE1` is distinct from the existing CMC and
surplus transfer memos.

The fixture's SHA-256 matches the ICP Ledger module recorded by NNS proposal
138271 and observed at the start of this work.
[DFINITY Ledger release](https://github.com/dfinity/ic/releases/tag/ledger-suite-icp-2025-08-29)
[NNS proposal 138271](https://dashboard.internetcomputer.org/proposal/138271)

The same canister clock measures dispatch through the successful cursor and
page commit. A ledger acknowledgement only identifies the committed ledger
block. The reader must match the exact account pair, non-delegated operation,
amount, queried fee, memo, creation time and confirmed block index when known.
The existing live and archived readers use the same commit hook. The canister
stores the UTC-hour attempt marker and pending identity before dispatch. It
neither retries ambiguous transfers nor recreates missed hours. An unresolved
intent is reported unmeasured after 24 hours. No later record turns it into
a sample. Dispatch does not ask the poll scheduler to run.

## Funding and timing

Ordinary ICP income, including Faucet payouts and voluntary contributions,
funds both normal CMC and surplus operations and measurement fees. The existing
funding lane gives pending CMC and surplus operations priority. It continues
normal funding even when a measurement remains unresolved. A fresh balance
quote is conservatively adjusted for a possible fee debit when necessary.
Before allocating a fresh conversion, the lane may leave up to 168 times the
current fee plus one e8 in the same account. At the 10,000-e8 fee ceiling the
float is 0.01680001 ICP. At the maximum hourly rate the fees total 0.876 ICP
per 365-day year, excluding execution costs. No income or an unaffordable or
unavailable fee can leave the history empty. Below the Economy entry threshold
or in Reserve Protection, the lane skips measurement and lets ordinary funding
use the float. No additional funding account or timer is created.

The timer is nominally hourly, including execution time and existing timer
recovery. Funding maintenance may coincide with autonomous polling. A CMC
conversion later in the same maintenance pass can refresh the existing poll
schedule when cycles are minted. A slow bounded transfer can also change that
relative timing. The measurements reflect the resulting production path and
sample phase. They do not attribute a result to a particular worker or measure
subscriber notification time.

## Public and historical evidence

An ordinary external ICP transfer to the verified default account can yield a
lookup result by ledger block index. Contributions are voluntary,
non-refundable and do not create subscriptions. They enter the instance's
normal funding and surplus policy. The reader excludes the canister's own
transfers, the known Faucet sender and identifiable CMC flows from
demonstrations. It retains up to 256 recent results. The approximate delay
subtracts the authoritative ledger block timestamp from the backend commit
timestamp. A negative cross-canister difference is unavailable timing evidence.
An absent result indicates no retained measurement.

The rolling distribution includes scheduled successes with
`now - 24h < processed_at <= now`. The mean divides the integer sum by the
actual count. Empty distributions return unavailable values. Daily UTC
aggregates keep the sum, count, minimum, maximum and last observed configured
cadence for 7,305 UTC days. The current day is partial. The last observed
cadence can come from funding maintenance even on days without samples.
It describes fallback policy rather than measured start-to-start intervals.
Continuous has no intentional wait. Reserve Protection suspends ordinary
polling. Generic instances report raw ICP admission processing, which is
paced by the existing separate admission gating rules. The displayed
observed-ledger policy does not measure either the generic ICP reader interval
or latency on the instance's observed token.

`get_latency_summary` exposes current scope, cadence, funding fee information
and sample freshness. `get_latency_history` returns up to 366 retained UTC day
entries in ascending order at or after the requested day. `get_demo_result` reads one retained
block result. All three are read-only. The certified `/latency` page verifies
the selected instance and consumes ordinary runtime queries. Static
certification covers the frontend assets.

## Wake budget and deployment

The canonical worker may make one certified wake attempt per scan pass that
contains qualifying positive ordinary ICP transfers to the backend. A burst
does not open additional admission-discovery requests. Authentic Faucet
discovery keeps its sender and memo checks. Someone who pays for a qualifying
transfer on each worker pass could cause repeated wakes. At a one-second
interval and the usual ledger fee, sustaining one transfer per pass costs the
sender at least 0.360036 ICP per hour, including the contributed e8. Two worker
hosts can each see the same transfer. Existing backend coalescing and reserve
checks still apply. This is a cost estimate using an illustrative scan rate.
On a standard 13-node subnet, the ingress reception and update base charges
alone at that rate total about 22.3 billion cycles per hour per worker.
Actual use also includes payload, execution and any extra ledger reads.

Stable IDs 13, 14 and 15 store the rolling and pending state, days and recent
demonstrations. The full retention payload bounds total just under 3.6 MiB
before tree layout overhead. The existing memory manager allocates in 8 MiB
buckets. Three additional buckets would cost approximately 0.235 trillion
cycles per 365-day year at the standard 13-node storage rate.
[ICP cycle costs](https://docs.internetcomputer.org/references/cycle-costs/)

Approve the exact backend artifact and automatic hourly ICP spending before
using the [argument-free canonical upgrade](deployment.md#deploy-canonical-artifacts).
Retain the reviewed predecessor and
verify the resulting module hash, instance profile, cursors and certified
worker acknowledgements. Redeploy the verified worker archive to the existing
Nibrun app using the same identity, private environment and checkpoint.
Update the second host when available. Review ledger blocks, worker logs and
backend results before separately authorizing one tiny public demonstration
transfer. Observe a full day when ordinary funds are available and reconcile
fees, cycles and history. Deploy the matching frontend after backend and
worker acceptance. Schedule any comparison with the workers stopped under a
separate approval.
