#[test]
#[ignore = "runs the legacy reader and recovery policy in PocketIC"]
fn legacy_page_limit_restores_only_after_full_live_work() -> Result<()> {
    let env = Env::new()?;
    env.price_once()?;
    env.poll()?;
    let limits = || query::<_, Vec<u64>>(&env.pic, env.event_horizon, "debug_reader_limits", ());
    assert_eq!(limits()?, vec![512, 256]);

    // A short near-tip reply is not an exploration opportunity.
    env.append_ledger_batch(DebugBatchKind::Irrelevant, 234)?;
    env.poll()?;
    assert_eq!(limits()?, vec![512, 256]);

    // Each scan has one full 512-block live reply and one clipped final reply.
    // Only the former counts; the three successes can span ordinary polls.
    for expected in [512, 512] {
        let before = env.state()?.observed_next_block;
        env.append_ledger_batch(DebugBatchKind::Irrelevant, 750)?;
        env.poll()?;
        assert_eq!(env.state()?.observed_next_block, before + 750);
        assert_eq!(limits()?, vec![expected, 256]);
    }
    let before = env.state()?.observed_next_block;
    env.append_ledger_batch(DebugBatchKind::Irrelevant, 750)?;
    env.set_legacy_reject_starts(vec![before])?;
    env.poll()?;
    assert_eq!(env.state()?.observed_next_block, before);
    assert_eq!(limits()?, vec![512, 256]);
    env.set_legacy_reject_starts(vec![])?;
    env.poll()?;
    assert_eq!(env.state()?.observed_next_block, before + 750);
    assert_eq!(limits()?, vec![1024, 256]);

    // Assert the actual requested interval, rather than inferring it from the
    // effective limit or the number of root calls.
    let before = env.state()?.observed_next_block;
    env.append_ledger_batch(DebugBatchKind::Irrelevant, 1_500)?;
    env.poll()?;
    let requests: Vec<(u64, u64)> = query(
        &env.pic,
        env.event_horizon,
        "debug_legacy_query_blocks_requests",
        (),
    )?;
    assert!(requests.contains(&(before, 1_024)), "{requests:?}");
    assert_eq!(env.state()?.observed_next_block, before + 1_500);

    // A genuine interrupted callback halves the active limit. The ordinary
    // scheduler must clear the faulted generation and restore the limit after
    // three full live 512-block requests, without another external poke.
    let before = env.state()?.observed_next_block;
    env.append_ledger_batch(DebugBatchKind::Irrelevant, 2_000)?;
    update_raw(
        &env.pic,
        env.event_horizon,
        "debug_exhaust_legacy_at",
        candid::encode_args((before, 1_024u64))?,
    )?;
    env.set_scheduler_liquid_cycles_override(Some(2_000_000_000_000))?;
    update::<_, ()>(&env.pic, env.event_horizon, "debug_start_schedulers", ())?;
    wait_for_poke_test(&env.pic, "1,024-block callback interruption", || {
        Ok(env.public_logs()?.contains("attempted=1024 retry_limit=512"))
    })?;
    assert_eq!(limits()?, vec![512, 256]);
    update::<_, ()>(&env.pic, env.event_horizon, "debug_clear_legacy_exhaustion", ())?;
    env.pic.advance_time(std::time::Duration::from_secs(3_601));
    wait_for_poke_test(&env.pic, "autonomous 512-to-1,024 restoration", || {
        Ok(env.state()?.observed_next_block == before + 2_000
            && limits()? == vec![1_024, 256])
    })?;

    // An archived full page does not constitute a live exploration result.
    update::<_, ()>(
        &env.pic,
        env.event_horizon,
        "debug_set_legacy_recovery_limit",
        512u64,
    )?;
    let before = env.state()?.observed_next_block;
    env.append_ledger_batch(DebugBatchKind::Irrelevant, 750)?;
    env.archive(env.ledger, before + 512)?;
    env.poll()?;
    assert_eq!(env.state()?.observed_next_block, before + 750);
    assert_eq!(limits()?, vec![512, 256]);

    // A reduced request restores by one step after later successful work.
    update::<_, ()>(
        &env.pic,
        env.event_horizon,
        "debug_set_legacy_recovery_limit",
        128u64,
    )?;
    assert_eq!(limits()?, vec![128, 256]);
    for expected in [128, 128, 256] {
        let before = env.state()?.observed_next_block;
        env.append_ledger_batch(DebugBatchKind::Irrelevant, 130)?;
        env.poll()?;
        assert_eq!(env.state()?.observed_next_block, before + 130);
        assert_eq!(limits()?, vec![expected, 256]);
    }
    let controller = env.pic.get_controllers(env.event_horizon)[0];
    env.pic.stop_canister(env.event_horizon, Some(controller))
        .map_err(|error| anyhow!("stop backend: {error:?}"))?;
    assert_eq!(
        format!("{:?}", env.pic.canister_status(env.event_horizon, Some(controller))
            .map_err(|error| anyhow!("stopped status: {error:?}"))?.status),
        "Stopped"
    );
    env.upgrade_same_debug_wasm()?;
    env.pic.start_canister(env.event_horizon, Some(controller))
        .map_err(|error| anyhow!("restart backend: {error:?}"))?;
    assert_eq!(limits()?, vec![256, 256]);
    for expected in [256, 256, 512] {
        let before = env.state()?.observed_next_block;
        env.append_ledger_batch(DebugBatchKind::Irrelevant, 260)?;
        env.poll()?;
        assert_eq!(env.state()?.observed_next_block, before + 260);
        assert_eq!(limits()?, vec![expected, 256]);
    }
    Ok(())
}

#[test]
#[ignore = "runs the generic ICRC-3 recovery policy in PocketIC"]
fn generic_icrc_limit_restores_but_never_exceeds_256() -> Result<()> {
    let env = Env::new_two_ledgers()?;
    env.poll()?;
    let limits = || query::<_, Vec<u64>>(&env.pic, env.event_horizon, "debug_reader_limits", ());
    assert_eq!(limits()?, vec![512, 256]);
    update::<_, ()>(
        &env.pic,
        env.event_horizon,
        "debug_set_icrc_recovery_limit",
        64u64,
    )?;
    assert_eq!(limits()?, vec![512, 64]);
    for (blocks, expected) in [
        (70, 64), (70, 64), (70, 128),
        (130, 128), (130, 128), (130, 256),
    ] {
        let before = env.state()?.observed_next_block;
        env.append_observed_batch(DebugBatchKind::Irrelevant, blocks)?;
        env.poll()?;
        assert_eq!(env.state()?.observed_next_block, before + blocks);
        assert_eq!(limits()?, vec![512, expected]);
    }
    env.append_observed_batch(DebugBatchKind::Irrelevant, 600)?;
    env.poll()?;
    assert_eq!(limits()?, vec![512, 256]);
    Ok(())
}
