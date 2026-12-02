# Reproduce the legacy ICP comparison

Use a disposable worktree of `8634b9b3af28d7ff18842630fb2eb03448827644`.
Apply [replay.patch](replay.patch) and copy [legacy_catch_up.rs.txt](legacy_catch_up.rs.txt)
to `tests/pocketic/src/legacy_catch_up.rs`. The patch changes only the
experimental worktree. It temporarily enables debug-only instruction counts
and traces the actual returned block counts and response bytes. Use the
repository's pinned PocketIC 15.0.0 and build the checked-in mocks normally,
or supply the existing frozen fixtures via `EH_OPT_MOCK_DIR`.

For each of 256, 512 and 1,024, set `LEGACY_ICP_PAGE_SIZE` to the selected
value in `canisters/event-horizon/src/config.rs` and run the following from
the worktree root. Set `EH_LEGACY_PAGE` to the same number.

```bash
cargo build --locked --target wasm32-unknown-unknown --release \
  -p event-horizon --features debug_api
export EH_TEST_BACKEND_WASM="$PWD/target/wasm32-unknown-unknown/release/event_horizon.wasm"
export DFX_IDENTITY=codex_local
export POCKET_IC_MUTE_SERVER=1
for case in legacy_icp_catch_up_replay legacy_icp_catch_up_official_calls; do
  cargo test --locked -p event-horizon-pocketic "tests::$case" \
    -- --exact --ignored --nocapture --test-threads=1
done
```

For dense admission, run the same command with
`tests::legacy_icp_catch_up_dense_admissions` and set
`EH_DENSE_ADMISSIONS` to the number of independent Faucet admissions. A
512-block page containing 512 maximum-width ranges exercises 131,072 writes.
Allow a longer-lived PocketIC server on machines that take over ten minutes
to prepare the largest stress cases. The normal processing timer is used for
release regression scenarios.

The response-byte trace includes live suffixes returned by a root reply that
are fetched again after the archive prefix commits. Bytes are raw Candid
payload lengths. Heap figures are the allocated Wasm linear-memory
high-water, which can differ from live heap use. Reported instructions sum
the backend call context across its callbacks and include debug observation
work. Settled cycle deltas include platform charges and fixture calls in the
measured region. PocketIC wall times do not model mainnet consensus or
cross-subnet scheduling.
