# Legacy ICP catch-up page review

## Comparison basis

The installed backend at the start of the investigation was
`1caa1d9530a17a12379924caeaa349b02a8f510fd88368616fcc6f5fbde757fe`.
Its canonical build used `220e2f820787aeffc240c44a8d44483cf9d9a727`.
The replay starts from the merged source tree at
`8634b9b3af28d7ff18842630fb2eb03448827644`, which has identical backend
production inputs. The retained frontend hash is
`6b1256f43e0cfcbe341fffa88646f379c7d52005f4cf618ee9fe7941fc42864f`.
The benchmark used three debug Wasms from the same instrumented sources with
one compile-time page limit per build. The replay logs are debug-only.

The workloads are deterministic synthetic blocks at observed interval sizes.
The archive-split workload uses the 1,221-block interval and the 243-block
archive prefix observed when the mainnet interval was investigated. Historical
archive routing at commit time is unknown. The recovery case adds an
8,192-block backlog and the matching case includes a 1,024-entry subscriber
registry and Faucet admissions. Each run asserts both cursors and observes a
demo result at the final block. The official fixture separately exercises
replicated calls through a real Ledger and its archive callback.

## Measured replay

Each entry shows actual root + archive calls and backend cycle consumption
in millions. The [raw comparison](legacy-icp-page-data/replay.csv) also
records actual returned blocks, encoded bytes, backend instructions, settled
total cycle deltas and allocated Wasm and stable memory.

| Workload | 256 | 512 | 1,024 |
| --- | ---: | ---: | ---: |
| 234 live blocks | 1+0 / 54.177 | 1+0 / 54.177 | 1+0 / 54.177 |
| 500 live | 2+0 / 107.217 | 1+0 / 100.378 | 1+0 / 100.378 |
| 1,100 live | 5+0 / 231.987 | 3+0 / 218.297 | 2+0 / 211.555 |
| 1,221 with archive split | 5+1 / 262.364 | 3+1 / 291.551 | 2+1 / 370.715 |
| 1,788 live | 7+0 / 365.090 | 4+0 / 344.570 | 2+0 / 330.975 |
| 8,192 recovery | 33+13 / 1,793.382 | 17+7 / 1,683.007 | 9+4 / 1,693.275 |
| 1,788 with account and global matches | 7+0 / 457.793 | 4+0 / 436.457 | 2+0 / 422.228 |

The [official replicated Ledger replay](legacy-icp-page-data/official-ledger-calls.txt)
returned 1,901 blocks across its live and archive paths. Its call counts were
8+4, 4+2 and 2+1. Backend cycle deltas were 399.073 M, 356.846 M and
335.717 M, respectively.

The 512-block candidate gives a 5.6% backend cycle reduction on the
1,788-block live workload and 6.2% on recovery. The 1,221-block split showed
an 11.1% backend cost increase at 512 and a 41.3% increase at 1,024. The
larger root response carried more of the live suffix that the next call
fetched again. Thus a decrease in calls need not save cycles. The model of
the early mainnet gaps gave 51, 29 and 19 logical pages. It does not establish
actual archive routing, timing or page counts for those historical polls.

The mixed replay used live mock subscribers and 1,024 existing account
subscriptions. The fixture initially omitted a successful global admission
because its commitment was below the mock pricing rate. The passing reruns
used an eligible commitment at all three page sizes and retained both
notification assertions. Ordinary and archive replay rows had identical
final-cursor and final-block measurement checks.

The 512 decision retains 22 of the 32 possible page eliminations in the
early gap model. It has a smaller staging and failure unit than 1,024 and
lower measured cost on the split and recovery workloads. The release
candidate does not change the poll cadence, schedule, or measurement clocks.

The dedicated dense 512-block run passed with 512 distinct maximum-width
Faucet ranges and 131,072 committed subscriptions. The backend used
36,089,663,745 instructions across the full ingress call context, including
reader callbacks, and advanced both cursors. This demonstrates advancement
at the supported per-block range width in the tested state. It leaves
uncertainty for larger pre-existing registries and additional matching work.
The default local PocketIC lifetime interrupted the first 256 and 1,024
dense runs. Those interruptions do not establish a backend execution limit.

## Production contract

The candidate uses 512 blocks in the legacy adapter for both canonical shared
ICP and generic raw ICP admission. The separate ICRC-3 observed reader keeps
256 for requests and response validation. The cursor still advances by the
length of each verified contiguous prefix. The first reply still pins the
exclusive boundary and archive referrals still arrive from the Ledger. A
full legacy page stages up to 512 blocks before commit, so a page-local
failure can leave up to twice the previous number of blocks for retry.
Ledger or archive call failure retains earlier committed prefixes.

The balance, funding, timing, notification, public Candid and stable-memory
contracts remain unchanged. The worker build inputs remain identical.
The frontend release companion updates the canonical expected backend hash.

## Installed Ledger limits

The live Ledger reported compressed module hash
`51f4be010f23064137defacd627ffbec024c5133210c68ca3b80ab8f257101d6` and the
relevant archive reported
`994fdc2b9ef5ef448b237e171321256c1cf3e5cf9de2f61a1663252a35202ac2`.
Both match DFINITY release `ledger-suite-icp-2025-08-29`, at revision
`69b755062f5ef0a7d6efc9a127172b46121420c8`. The legacy entry points cap
the canister-caller response at 2,000 blocks. The lower 50-block limit
applies to replicated calls from self-authenticating ingress principals.
Event Horizon calls as a canister. Its replicated response limit is 2 MiB.
Public unreplicated query measurements represent a separate 3 MiB limit.
[Ledger release](https://github.com/dfinity/ic/releases/tag/ledger-suite-icp-2025-08-29) ·
[Ledger limits](https://raw.githubusercontent.com/dfinity/ic/69b755062f5ef0a7d6efc9a127172b46121420c8/rs/ledger_suite/icp/src/lib.rs) ·
[Archive implementation](https://raw.githubusercontent.com/dfinity/ic/69b755062f5ef0a7d6efc9a127172b46121420c8/rs/ledger_suite/icp/archive/src/main.rs) ·
[ICP resource limits](https://docs.internetcomputer.org/references/resource-limits/)

The pinned Ledger source bounds the normal ICRC memo at 32 bytes, account
identifiers and parent hashes at 32 bytes, and legacy numeric fields by the
fixed integer token and timestamp types. A synthetic Candid envelope set
every `Approve` field and used the largest signed i128 for its deprecated
allowance field. It also included an intentionally conservative allowance
of one maximum-length archive reference per block alongside a full live
block vector. The resulting payloads were 139,624 bytes at 512 and 278,888
at 1,024. These are constructed wire-shape checks rather than public-query
averages or estimates of processing memory. The real replicated Ledger and
archive fixture confirmed the request and decode behaviour separately.

## Worker errors

The retained hosted log had 69 generic HTTP fetch failures and 49
signed Ledger tip observations behind the saved cursor. The HTTP class
does not identify the failing request, transport stage or upstream cause.
The stale-tip class is a legitimate retry condition in the worker. A
freshness or routing issue is plausible, and the log cannot identify a
specific replica. The worker preserved its cursor and all 15 probe
transactions matched a successful wake. Existing logs and recovery
behaviour give no basis for a faster polling interval, less backoff
or new diagnostic machinery.

## Deployment and observation

With separate approval, verify the current controller, predecessor module and
artifact manifest using the canonical deployment procedure. Use the ordinary
argument-free backend upgrade to preserve the worker allowlist, cursors,
subscriptions and measurement state. Confirm the installed backend hash and
reader progress, then deploy the paired frontend hash pin in the same release
window. Keep the worker running on the current executable. Retain the
previous backend and frontend packages as a matching recovery pair.
[Canonical upgrade procedure](../operations/deployment.md#deploy-canonical-artifacts)

Compare at least one complete 24-hour pre- and post-upgrade window using
existing latency summaries, daily aggregates, Ledger transactions, and
worker logs. Confirm Economy and the same worker deployment in both windows.
Report sample count, minimum, mean, maximum and the inferred unread gap for
matched self-transfers. Compare similar traffic volumes and distinguish known
archive transitions from inferred ones. Read the latest submission and commit
after each successful hourly probe where individual timing is needed. Check
cursor progress, skipped or
unmeasured tests, balance and fees. Changes in Ledger activity or worker
transport can affect the treatment comparison. PocketIC execution costs
and page counts cannot predict mainnet inter-subnet round-trip time.


## Release artifacts

The clean canonical source revision is
`84562db927064b5b0aa22458f54747e1c3da0bbd`. The evidence commit adds this
report, raw replay evidence and the source manifest. Both export audits and
the artifact manifest passed. The backend matches the preliminary
backend-only build byte-for-byte. The final draft PR records completion
of the standard validation and strict independent rebuild.

- [Canonical artifact hashes](legacy-icp-page-data/release-artifacts.sha256)
- [Build provenance](legacy-icp-page-data/build-info.json)
- [Reproduction and measurement instructions](legacy-icp-page-data/README.md)
- [Retained worker hashes](native-latency-data/worker-artifacts.sha256)
