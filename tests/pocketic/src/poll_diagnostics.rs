#[derive(CandidType, Deserialize)]
struct DiagnosticRequest {
    returned_blocks: Option<u64>,
    root_chain_length: Option<u64>,
}

#[derive(CandidType, Deserialize)]
struct DiagnosticPoll {
    generation: u64,
    pages: u64,
    committed_blocks: u64,
    continuations: u64,
    observed_next: Option<u64>,
    archive_requests: u64,
    context_instructions: Option<u64>,
    max_sampled_message_instructions: u64,
}

#[derive(CandidType, Deserialize)]
struct DiagnosticActivity {
    poll: DiagnosticPoll,
}

#[derive(CandidType, Deserialize)]
struct DiagnosticProbe {
    block: u64,
    ledger_inclusion_ns: u64,
    submitted_ns: Option<u64>,
    committed_ns: u64,
    poll: DiagnosticPoll,
    root: Option<DiagnosticRequest>,
    preceding_root: Option<DiagnosticRequest>,
}

#[derive(CandidType, Deserialize)]
struct DiagnosticSnapshot {
    epoch_version: Option<u64>,
    recent_polls: Vec<DiagnosticActivity>,
    probes: Vec<DiagnosticProbe>,
}

fn diagnostics(env: &Env, caller: Principal) -> Result<(DiagnosticSnapshot, usize)> {
    let bytes = env.pic.query_call(env.event_horizon, caller, "get_poll_diagnostics", candid::encode_args(())?)
        .map_err(|e| anyhow!("{e:?}"))?;
    Ok((decode_one(&bytes)?, bytes.len()))
}

#[test]
#[ignore = "PocketIC canister access and bounded retention checks"]
fn poll_diagnostics_controller_and_replicated_access() -> Result<()> {
    let relay_wasm = wasm(&INDEX_POKE_WASM, "mock-index-poke", None)?;
    let env = Env::new_unpriced()?;
    let id = env.event_horizon;
    let pic = &env.pic;
    let anonymous = Principal::anonymous();
    let controller = Principal::self_authenticating(b"poll diagnostics controller");
    let other = Principal::self_authenticating(b"poll diagnostics replacement");
    let relay = pic.create_canister();
    pic.add_cycles(relay, 2_000_000_000_000);
    pic.install_canister(relay, relay_wasm, encode_one(id)?, None);
    assert!(diagnostics(&env, anonymous).is_err(), "anonymous must fail even if it is a controller");
    pic.set_controllers(id, None, vec![controller, relay]).map_err(|e| anyhow!("{e:?}"))?;
    assert!(diagnostics(&env, anonymous).is_err());
    assert!(diagnostics(&env, other).is_err());
    assert!(diagnostics(&env, controller)?.0.recent_polls.is_empty());
    assert!(pic.update_call(id, controller, "get_poll_diagnostics", candid::encode_args(())?).is_err());
    let rejection: String = update(pic, relay, "debug_replicated_diagnostics", id)?;
    assert!(rejection.contains("poll diagnostics require a controller query"), "{rejection}");

    env.poll()?;
    let first_empty = diagnostics(&env, controller)?.0;
    let previous = first_empty.recent_polls.last().unwrap().poll.generation;
    let recipient = account_id(id, [0; 32]);
    let external = account_id(other, [0; 32]);
    let first = env.append(external.clone(), recipient.clone(), 1, None)?;
    env.poll()?;
    let (after, _) = diagnostics(&env, controller)?;
    let record = after.probes.last().unwrap();
    assert_eq!(record.block, first);
    assert_eq!(record.submitted_ns, None);
    assert_eq!(record.poll.generation, previous + 1);
    assert_eq!(record.poll.observed_next, Some(first + 1));
    assert_eq!(record.poll.pages, 1);
    assert_eq!(record.poll.committed_blocks, 1);
    assert_eq!(record.root.as_ref().unwrap().returned_blocks, Some(1));
    assert_eq!(record.preceding_root.as_ref().unwrap().root_chain_length, Some(first));
    assert!(record.poll.context_instructions.is_some());

    for _ in 0..40 {
        env.append(external.clone(), recipient.clone(), 1, None)?;
        env.poll()?;
    }
    let (full, size) = diagnostics(&env, controller)?;
    assert!(full.epoch_version.is_some());
    assert_eq!((full.recent_polls.len(), full.probes.len()), (32, 32));
    assert!(size < 64 * 1024, "{size}");
    // Empty polls can evict the entire recent ring without losing the probes.
    for _ in 0..33 { env.poll()?; }
    assert_eq!(diagnostics(&env, controller)?.0.probes.last().unwrap().block, first + 40);
    let cost = |caller| -> Result<(bool, u64, u64, u64)> {
        let bytes = pic.query_call(id, caller, "debug_measure_poll_diagnostics", candid::encode_args(())?)
            .map_err(|e| anyhow!("{e:?}"))?;
        Ok(decode_args(&bytes)?)
    };
    let denied_anonymous = cost(anonymous)?;
    let denied_non_controller = cost(other)?;
    let allowed = cost(controller)?;
    println!("diagnostic query: populated_reply_bytes={size} allowed={allowed:?} anonymous={denied_anonymous:?} non_controller={denied_non_controller:?}");
    assert!(!denied_anonymous.0 && !denied_non_controller.0 && allowed.0);
    assert_eq!(denied_anonymous.3 + denied_non_controller.3, 0);
    assert!(allowed.3 > 0 && allowed.3 < 64 * 1024);
    pic.set_controllers(id, Some(controller), vec![other]).map_err(|e| anyhow!("{e:?}"))?;
    assert!(diagnostics(&env, controller).is_err());
    assert!(diagnostics(&env, other).is_ok());
    Ok(())
}

fn accounted_instructions(pic: &PocketIc, id: Principal) -> Option<u128> {
    use pocket_ic::common::rest::RawEffectivePrincipal;
    #[derive(CandidType)]
    struct Target { canister_id: Principal }
    #[derive(CandidType, Deserialize)]
    struct Counters { instructions: candid::Nat }
    #[derive(CandidType, Deserialize)]
    struct Metrics { cycles_consumed: Counters }
    let reply = pic.query_call_with_effective_principal(
        Principal::management_canister(), RawEffectivePrincipal::CanisterId(id.as_slice().to_vec()),
        Principal::anonymous(), "canister_metrics", encode_one(Target { canister_id: id }).ok()?,
    ).ok()?;
    let result: Metrics = decode_one(&reply).ok()?;
    u128::try_from(result.cycles_consumed.instructions.0).ok()
}

#[test]
#[ignore = "paired local Wasms with identical debug-driven fixtures"]
fn poll_diagnostics_paired_costs() -> Result<()> {
    let baseline = std::fs::read(std::env::var("EH_DIAGNOSTICS_BASELINE_DEBUG")?)?;
    let candidate = std::fs::read(std::env::var("EH_TEST_BACKEND_WASM")?)?;
    let mut final_cursors = Vec::new();
    for (variant, module) in [("baseline", baseline), ("diagnostics", candidate)] {
        let env = Env::with_event_horizon_wasm(module, 200_000_000_000_000)?;
        let id = env.event_horizon;
        let pic = &env.pic;
        let controller = Principal::self_authenticating(b"cost observer");
        pic.set_controllers(id, None, vec![Principal::anonymous(), controller]).map_err(|e| anyhow!("{e:?}"))?;
        env.poll()?;
        for (case, blocks, iterations) in [("empty", 0, 20), ("small", 8, 1), ("catch-up", 1500, 1), ("archive", 20, 1)] {
            let before_cursor: DebugState = query(pic, id, "debug_state", ())?;
            env.append_ledger_batch(DebugBatchKind::Irrelevant, blocks)?;
            if case == "archive" {
                let begin = before_cursor.observed_next_block;
                let archive = env.archive(env.ledger, begin + blocks)?;
                env.set_archive_routes(env.ledger, vec![ArchiveRoute::new(archive, "read_legacy_history", vec![(begin, blocks)])])?;
            }
            let before = pic.canister_status(id, None).map_err(|e| anyhow!("{e:?}"))?;
            let instructions_before = accounted_instructions(pic, id);
            let cycles_before = pic.cycle_balance(id);
            let mut exact_instructions = 0u64;
            for _ in 0..iterations {
                env.poll()?;
                let poll_instructions: u64 = query(pic, id, "debug_last_poll_instructions", ())?;
                exact_instructions += poll_instructions;
            }
            let cycles = cycles_before - pic.cycle_balance(id);
            let instructions = accounted_instructions(pic, id).zip(instructions_before).map(|(end,start)| end-start);
            let after = pic.canister_status(id, None).map_err(|e| anyhow!("{e:?}"))?;
            let cursor: DebugState = query(pic, id, "debug_state", ())?;
            assert_eq!(cursor.observed_next_block, before_cursor.observed_next_block + blocks);
            assert_eq!(after.memory_metrics.stable_memory_size, before.memory_metrics.stable_memory_size);
            let context = if variant == "diagnostics" {
                let (snapshot, _) = diagnostics(&env, controller)?;
                let poll = &snapshot.recent_polls.last().unwrap().poll;
                assert_eq!(poll.committed_blocks, blocks);
                if case == "archive" {
                    assert!(poll.archive_requests > 0);
                }
                (poll.context_instructions, poll.max_sampled_message_instructions, poll.continuations)
            } else { (None, 0, 0) };
            println!("{variant} case={case} polls={iterations} blocks={blocks} exact_instructions={exact_instructions} nominal_instruction_cycles={instructions:?} balance_debit={cycles} stable={}->{} wasm={}->{} sampled={context:?}",
                before.memory_metrics.stable_memory_size, after.memory_metrics.stable_memory_size,
                before.memory_metrics.wasm_memory_size, after.memory_metrics.wasm_memory_size);
            final_cursors.push(cursor.observed_next_block);
        }
    }
    assert_eq!(final_cursors[..4], final_cursors[4..]);
    Ok(())
}
