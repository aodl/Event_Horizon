# Reader poll diagnostics

Call `get_poll_diagnostics` with an authenticated canister controller using a
non-replicated query and the backend Candid. The canister checks mode, anonymous
status and the live IC controller set before constructing a response. Ingress
inspection also declines replicated ingress. Canister-originated replicated
calls bypass inspection and must pass the method check. No controller
configuration, timer, call, await boundary or stable write was added.

The heap retains 32 recent poll summaries and 32 probe correlations in separate
rings. Empty polls can displace recent summaries while a retained probe keeps its
own evidence. The rings reset on install or upgrade. Export needed evidence
before upgrading. Use canister ID, independently verified Wasm hash and
`epoch_version` to identify the reporting epoch. `epoch_version` is the
canister version when the first poll dispatch was recorded after heap reset.
`canister_version` is the live system value and may change independently of the
artifact. A short window can have no active or completed generation.

A poll summary contains the accepted timer's due time, timer execution time,
start and end in the supervisor child, completed reader pages, cursor advances,
blocks committed, root and archive request counts and continuation counts.
Bootstrapping records a cursor without counting historical blocks as processed.
Partial committed prefixes are counted even if their enclosing page fails.
Request counters exclude detected local reserve refusals. Other transport or
decode failures may leave a request with no decoded block count. Each summary
shows the latest root and archive request for that poll. A probe pins the root
request for its page, the last same-stream root reply with a decoded chain
length, and the latest archive request for the page when used. Earlier archive
hops contribute to counts. The snapshot includes the last known supervisor
interruption before the measured poll. An interrupted generation may lack an
end-of-child instruction reading. Late stale callbacks cannot amend a new
generation's evidence.

Use the block index to join an existing measurement. Scheduled probes retain
their backend submission time. Demo probes retain the Ledger block timestamp
and commit time already used by `get_demo_result`. The observer's samples reflect
replicated IC time at distinct execution boundaries. Two timestamps from the
same execution provide no elapsed processing duration. The root or archive
attempt-to-reply interval includes gateway/subnet queueing, remote execution,
transport and callback scheduling. It is neither a remote service timer nor
CPU time. End minus start is a supervisor-child interval. Counts and
instructions describe work. The context counter is for the supervisor child
and its callbacks, excluding separate callee contexts. The sampled
per-execution peak is a lower bound based on existing boundaries.

A returned root chain length of `L` ends before a measurement block at index
`L`. If the preceding root reply ended at or before that block, the reader did
not have it at that response's Ledger view. A probe can be included after its
covering Ledger request starts and still appear in that reply. Compare the
block timestamp to the request interval as a cross-clock observation. A
negative apparent inclusion-to-request difference is plausible. Some components
overlap. Avoid simply subtracting the entire covering request from
Ledger-inclusion-to-commit or naming a residual as Ledger execution,
scheduling or CPU time. The remote Ledger snapshot instant within the interval
and real-time execution subdivisions remain unobserved. Compare the same kind
of measurement across deployments.

Authorised snapshots are bounded, use local heap state and contain no request
payloads or principal registry. Query dispatch, argument decode and the
authorisation check still consume resources on a serving replica for rejected
calls. Repeated controller reads can contend with other queries and replica
work. Keep queries infrequent. The endpoint is absent from frontend bindings.
If controllers are removed it will be inaccessible. If an SNS canister becomes
the only controller, an operator cannot authenticate as that canister and a
replicated governance call will be rejected. Keep the current controller rule
unless a future governance design explicitly reviews access.

## Proposed instrumented Nano activation

Use the reviewed installed artifact as the rollback reference and approve the
exact candidate Wasm SHA-256, source revision, target ID, controller and UTC
change interval. Export the existing observation samples, raw probe receipts,
certified installed hash, routing, controllers, signed status, configuration,
aliases, available HEALTH cursor and existing demo results. Checksum the
evidence. Record the latest probe block and independently sampled Ledger tip.
The existing public interface does not expose an instantaneous pre-stop cursor,
so bound it using the latest HEALTH and confirmed demos, and verify exact
cursor continuity with the local upgrade test. Keep the observation and probe
jobs running.

When authorised, choose a gap immediately after a completed scheduled probe
and with ample time before the next transfer. Confirm the probe job has no
unresolved attempt. Stop only the trial ID with the existing VM controller,
wait until full management status reports Stopped, and install the candidate
using upgrade mode with the same trial mapping and no constructor arguments.
Start the canister. Check the certified hash, controller set, Running,
Continuous, zero cycles, Ledger profile and aliases. Read the existing demo
results by their recorded block indices, verify Ledger progress, and retrieve
the new diagnostic epoch with the controller query. The initial snapshot will
expose the first new generation and subsequent commits without resetting
subscription, cursor or latency state.

With separate approval, record an explicit table of the old and new approved
hash paired with the observed stop, install and start times before publishing
the transition. The closing report must accept the two hashes in their approved
intervals, retain existing raw samples, classify status gaps inside the change
window, and flag other hashes or unexplained stops. Update only the observer's
reporting interpretation when authorised; keep its schedule and records. A
probe whose submission, inclusion or commit overlaps the stop-to-first-healthy
poll interval is an upgrade-overlap case. Retain it and exclude it from
uninterrupted timing comparisons. Never replay it. The independent schedule
retains its remaining slots and its existing fee and count limits.

If the candidate is approved after the December 15 18:30 UTC sample and before
the next slot, six scheduled probes remain. After the December 16 00:30 sample,
five remain. Verify actual remaining slots from the existing scheduler before
selecting a change window. This can provide a few directly attributed
observations but will split a small series across artifacts. If validation or
review is incomplete, preserve the original observation until close. The
remaining probes cannot establish a tail distribution or a hardware benchmark.
