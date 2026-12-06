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
