# Production surface

The canonical backend contains both fixed protocol adapters. Equality with the compiled canonical ICP principal selects the legacy `query_blocks` reader for a shared admission/observation scan; every other observed principal uses ICRC-3 while admission remains on the canonical legacy ICP reader. Reader selection is not an application method and cannot be changed after installation.

The backend exposes exactly six bounded queries:

```candid
get_instance : () -> (InstanceInfo) query;
get_pricing : () -> (Pricing) query;
get_latency_summary : () -> (LatencySummary) query;
get_latency_history : (nat64, nat16) -> (vec LatencyHistoryDay) query;
get_demo_result : (nat64) -> (opt DemoResult) query;
preview_subscription : (text) -> (variant { Ok : SubscriptionPreview; Err : text }) query;
```

They expose immutable configuration/profile, pricing, and a bounded local-state-only declaration preview. Preview returns resolved subscriber/subject, scope, endpoints/count, optional raw threshold, and cached alias revision/refresh time, or an error. It performs no awaits, admission, funding verification, writes or pricing mutation. The latency summary supports compact and detailed status views. The history query serves paginated UTC daily aggregates and cadence snapshots. The block-index lookup serves only recent retained demonstration evidence. All three read stable state without inter-canister calls. The acknowledged `poke : () -> ();` update only schedules work. A canonical ICP instance uses its worker allowlist to request normal polling. A generic instance uses its immutable notifier to request paced ICP admission. The sender still uses the full subscriber ABI, which the generic receiver accepts as a surplus Candid argument. Debug inspection remains behind `debug_api`.

The reader recovery candidate also contains exactly two hidden runtime update exports, `<event horizon internal> supervised_poll` and `<event horizon internal> poll_yield`. They are implementation continuations, not supported application methods. `inspect_message` rejects direct ingress to both, and each verifies its caller is the canister itself and checks the active poll generation at runtime. The export audit allows exactly these two names in addition to the six queries and `poke`; it does not relax `poke` authorisation. This candidate remains a draft until the complete safety validation passes.

Each current/frozen public price contains `account_icp`, derived `range_icp`, and `global_icp`. This record extension adds no method and does not alter the export surface.

Native public canister status and logs remain the operational interface. Verify the production Candid/export surface, trust anchors, public visibility settings, and reproducible Wasm hash before controller removal.
