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

## Nano activation after observation close

The Nano trial keeps the original Wasm through completion of the 72-hour
observation and finite probe experiment. The
[review assessment and stopped-upgrade procedure](poll-diagnostics-review/assessment.md)
records the exact candidate, evidence and separately approved activation
steps.
