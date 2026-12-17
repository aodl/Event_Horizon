#[test]
#[ignore = "requires locally built trial and ordinary Wasms; runs a free CloudEngine subnet"]
fn nano_trial_zero_cycles_autonomous_read_only_and_stopped_upgrade() -> Result<()> {
    use pocket_ic::common::rest::{
        CanisterCyclesCostSchedule, ExtendedSubnetConfigSet, SubnetSpec,
    };
    use pocket_ic::CreateCanisterPlacement;
    use std::time::Duration;

    #[derive(CandidType, Deserialize, Debug, PartialEq, Eq)]
    enum TrialMode {
        Continuous,
        ReserveProtection,
        Economy,
        Standard,
        Fast,
        VeryFast,
    }
    #[derive(CandidType, Deserialize)]
    struct Cadence {
        mode: TrialMode,
    }
    #[derive(CandidType, Deserialize)]
    struct TrialSummary {
        latest_attempt_ns: Option<u64>,
        pending: bool,
        cadence: Cadence,
    }
    #[derive(CandidType, Deserialize)]
    struct Demo {
        block_index: u64,
    }

    let trial_wasm = std::fs::read(std::env::var("EH_TEST_NANO_WASM")?)?;
    let starting_wasm = std::env::var_os("EH_TEST_NANO_BASELINE_WASM")
        .map(std::fs::read).transpose()?.unwrap_or_else(|| trial_wasm.clone());
    let standard_wasm = wasm(&EVENT_HORIZON_PROD_WASM, "event-horizon", None)?;
    let ledger_wasm = wasm(&LEDGER_WASM, "mock-icp-ledger", None)?;
    let historian_wasm = wasm(&HISTORIAN_WASM, "mock-historian", None)?;
    let pic = PocketIcBuilder::new_with_config(ExtendedSubnetConfigSet {
        nns: Some(SubnetSpec::default()),
        application: vec![SubnetSpec::default()],
        cloud_engine: vec![SubnetSpec::default().with_cost_schedule(CanisterCyclesCostSchedule::Free)],
        ..Default::default()
    })
    .build();
    let ledger = Principal::from_text("ryjl3-tyaaa-aaaaa-aaaba-cai")?;
    let historian = Principal::from_text("j5gs6-uiaaa-aaaar-qb5cq-cai")?;
    for (id, module) in [(ledger, ledger_wasm), (historian, historian_wasm)] {
        pic.create_canister_with_id(None, None, id)
            .map_err(|e| anyhow!("{e:?}"))?;
        pic.add_cycles(id, 200_000_000_000_000);
        pic.install_canister(id, module, vec![], None);
    }
    update::<_, ()>(&pic, historian, "debug_alias_fixture", AliasFixture {
        items: vec![CanisterAlias { alias: "D".into(), canister_id: historian }],
        mode: "normal".into(),
        page_size: None,
    })?;

    let engine = pic.topology().get_cloud_engines()[0];
    let trial = pic.create_canister_with_params(
        None,
        CreateCanisterParams {
            cycles: Some(0),
            placement: Some(CreateCanisterPlacement::SubnetId(engine)),
            ..Default::default()
        },
    ).map_err(|e| anyhow!("{e:?}"))?;
    let normal = pic.create_canister_with_params(
        None,
        CreateCanisterParams {
            cycles: Some(800_000_000_000),
            settings: Some(pocket_ic::CanisterSettings {
                freezing_threshold: Some(0u8.into()),
                ..Default::default()
            }),
            placement: Some(CreateCanisterPlacement::SubnetId(pic.topology().get_app_subnets()[0])),
        },
    ).map_err(|e| anyhow!("{e:?}"))?;
    // The ordinary subnet has enough cycles to install and query, but less
    // than the 1 T application-level reserve floor.
    assert_eq!(pic.cycle_balance(trial), 0);
    let init = || encode_one(InitArgs {
        observed_ledger: ledger,
        sns_root: None,
        surplus_canister: None,
    });
    eprintln!("free CloudEngine backend {trial}, ordinary low-reserve backend {normal}");
    pic.install_canister(trial, starting_wasm, init()?, None);
    assert_eq!(pic.cycle_balance(trial), 0);
    pic.install_canister(normal, standard_wasm, init()?, None);
    let preview = || -> Result<bool> {
        let result: Result<SubscriptionPreview, String> =
            query(&pic, trial, "preview_subscription", "D.0")?;
        Ok(result.is_ok_and(|row| row.subscriber == historian))
    };
    wait_for_poke_test(&pic, "trial alias discovery", preview)?;
    let summary = |id| query::<_, TrialSummary>(&pic, id, "get_latency_summary", ());
    assert_eq!(summary(trial)?.cadence.mode, TrialMode::Continuous);
    assert_eq!(summary(normal)?.cadence.mode, TrialMode::ReserveProtection);

    let append = || update::<_, u64>(&pic, ledger, "debug_append_transfer", Append {
        from: account_id(Principal::from_slice(&[42]), [0; 32]),
        to: account_id(trial, [0; 32]),
        amount_e8s: 101_000,
        icrc1_memo: None,
    });
    let demo = |index| query::<_, Option<Demo>>(&pic, trial, "get_demo_result", index);
    // Let the initial empty-ledger poll establish its prospective cursor
    // before adding an observation that should be visible to both local clocks.
    for _ in 0..40 {
        pic.tick();
    }
    let funded_suffix = b"D.0".to_vec();
    update::<_, ()>(&pic, historian, "debug_set_route", SetRoute {
        destination_canister_id: trial,
        memo: funded_suffix.clone(),
        total_e8s: 100_000_000_000,
    })?;
    update::<_, u64>(&pic, ledger, "debug_append_transfer", Append {
        from: account_id(Principal::from_text("acjuz-liaaa-aaaar-qb4qq-cai")?, [0; 32]),
        to: account_id(trial, [0; 32]),
        amount_e8s: 100_000_000,
        icrc1_memo: Some(funded_suffix),
    })?;
    let index = append()?;
    wait_for_poke_test(&pic, "zero-cycle autonomous Ledger commit", || {
        Ok(demo(index)?.is_some_and(|row| row.block_index == index))
    }).with_context(|| {
        let logs = pic.fetch_canister_logs(trial, Principal::anonymous())
            .map(|records| records.into_iter().map(|r| String::from_utf8_lossy(&r.content).into_owned()).collect::<Vec<_>>())
            .map_err(|e| format!("{e:?}"));
        format!("trial logs: {logs:?}")
    })?;
    assert!(pic.update_call(trial, Principal::anonymous(), "poke", candid::encode_args(())?).is_err());

    let original_demo = pic.query_call(trial, Principal::anonymous(), "get_demo_result", encode_one(index)?)
        .map_err(|e| anyhow!("{e:?}"))?;
    let original_config = pic.query_call(trial, Principal::anonymous(), "get_instance", candid::encode_args(())?)
        .map_err(|e| anyhow!("{e:?}"))?;
    pic.stop_canister(trial, None).map_err(|e| anyhow!("{e:?}"))?;
    let later = append()?;
    pic.upgrade_canister(trial, trial_wasm, candid::encode_args(())?, None)
        .map_err(|e| anyhow!("{e:?}"))?;
    pic.start_canister(trial, None).map_err(|e| anyhow!("{e:?}"))?;
    wait_for_poke_test(&pic, "trial catches up after stopped upgrade", || {
        Ok(demo(later)?.is_some() && demo(index)?.is_some())
    })?;
    assert_eq!(pic.query_call(trial, Principal::anonymous(), "get_demo_result", encode_one(index)?)
        .map_err(|e| anyhow!("{e:?}"))?, original_demo);
    assert_eq!(pic.query_call(trial, Principal::anonymous(), "get_instance", candid::encode_args(())?)
        .map_err(|e| anyhow!("{e:?}"))?, original_config);
    let controller = Principal::self_authenticating(b"nano trial diagnostics");
    pic.set_controllers(trial, None, vec![Principal::anonymous(), controller]).map_err(|e| anyhow!("{e:?}"))?;
    let bytes = pic.query_call(trial, controller, "get_poll_diagnostics", candid::encode_args(())?)
        .map_err(|e| anyhow!("{e:?}"))?;
    let diagnostics: DiagnosticSnapshot = decode_one(&bytes)?;
    assert!(diagnostics.epoch_version.is_some());
    assert!(diagnostics.probes.iter().any(|probe| probe.block == later));
    assert!(!diagnostics.probes.iter().any(|probe| probe.block == index));
    pic.advance_time(Duration::from_secs(3_601));
    let after_maintenance = append()?;
    wait_for_poke_test(&pic, "trial survives independent hourly maintenance", || {
        Ok(demo(after_maintenance)?.is_some())
    })?;
    pic.stop_canister(ledger, None)
        .map_err(|e| anyhow!("{e:?}"))?;
    for _ in 0..30 {
        pic.tick();
    }
    pic.start_canister(ledger, None)
        .map_err(|e| anyhow!("{e:?}"))?;
    let recovered = append()?;
    wait_for_poke_test(&pic, "trial recovers after a local Ledger rejection", || {
        Ok(demo(recovered)?.is_some())
    })?;
    let logs = pic
        .fetch_canister_logs(trial, Principal::anonymous())
        .map_err(|e| anyhow!("{e:?}"))?;
    assert!(logs.iter().any(|r| {
        let text = String::from_utf8_lossy(&r.content);
        text.starts_with("HEALTH ")
            && text.contains("mode=Continuous liquid_cycles=0")
            && text.contains("watched_accounts=0 global_subscribers=0")
    }));
    let sample = summary(trial)?;
    assert_eq!(sample.latest_attempt_ns, None);
    assert!(!sample.pending);
    assert_eq!(pic.cycle_balance(trial), 0);
    assert_eq!(query::<_, u64>(&pic, ledger, "debug_accepted_legacy_transfers", ())?, 0);
    Ok(())
}

#[test]
#[ignore = "runs the candidate at zero cycles on a Free CloudEngine subnet"]
fn nano_trial_hourly_native_measurements_and_pending_upgrade() -> Result<()> {
    use pocket_ic::common::rest::{
        CanisterCyclesCostSchedule, ExtendedSubnetConfigSet, SubnetSpec,
    };
    use pocket_ic::CreateCanisterPlacement;
    use std::time::{Duration, UNIX_EPOCH};

    #[derive(CandidType, Deserialize, PartialEq, Eq, Debug)]
    enum SkipReason {
        FundingRecovery,
        BalanceUnavailable,
        FeeUnavailable,
        FeeOutsideBudget,
        InsufficientCycles,
        InsufficientIcp,
        ReaderStarting,
        PendingMeasurement,
    }
    #[derive(CandidType, Deserialize, Debug)]
    struct Skip {
        reason: SkipReason,
    }
    #[derive(CandidType, Deserialize, Debug)]
    struct Distribution {
        count: u64,
        maximum_ns: Option<u64>,
    }
    #[derive(CandidType, Deserialize, Debug)]
    struct Summary {
        last_skip: Option<Skip>,
        latest_attempt_ns: Option<u64>,
        latest_success_ns: Option<u64>,
        pending: bool,
        rolling: Distribution,
    }
    #[derive(CandidType, Deserialize)]
    struct DayMeasurement {
        distribution: Distribution,
    }
    #[derive(CandidType, Deserialize)]
    struct HistoryDay {
        measurement: DayMeasurement,
    }
    #[derive(CandidType, Deserialize)]
    struct BlockTime {
        timestamp_nanos: u64,
    }
    #[derive(CandidType, Deserialize)]
    struct Block {
        timestamp: BlockTime,
    }
    #[derive(CandidType, Deserialize)]
    struct BlockPage {
        first_block_index: u64,
        blocks: Vec<Block>,
    }
    #[derive(CandidType)]
    struct BlockRequest {
        start: u64,
        length: u64,
    }
    #[derive(CandidType)]
    enum ResponseFixture {
        Normal,
        DuplicateResponseAfterAccept,
        DropResponseAfterAccept,
    }

    let trial_wasm = std::fs::read(std::env::var("EH_TEST_NANO_WASM")?)?;
    let pic = PocketIcBuilder::new_with_config(ExtendedSubnetConfigSet {
        nns: Some(SubnetSpec::default()),
        cloud_engine: vec![
            SubnetSpec::default().with_cost_schedule(CanisterCyclesCostSchedule::Free)
        ],
        ..Default::default()
    })
    .build();
    let ledger = Principal::from_text("ryjl3-tyaaa-aaaaa-aaaba-cai")?;
    let historian = Principal::from_text("j5gs6-uiaaa-aaaar-qb5cq-cai")?;
    let cmc = Principal::from_text("rkp4c-7iaaa-aaaaa-aaaca-cai")?;
    for (id, module) in [
        (ledger, wasm(&LEDGER_WASM, "mock-icp-ledger", None)?),
        (historian, wasm(&HISTORIAN_WASM, "mock-historian", None)?),
        (cmc, wasm(&CMC_WASM, "mock-cmc", None)?),
    ] {
        pic.create_canister_with_id(None, None, id)
            .map_err(|e| anyhow!("{e:?}"))?;
        pic.add_cycles(id, 200_000_000_000_000);
        pic.install_canister(id, module, vec![], None);
    }
    let trial = pic
        .create_canister_with_params(
            None,
            CreateCanisterParams {
                cycles: Some(0),
                placement: Some(CreateCanisterPlacement::SubnetId(
                    pic.topology().get_cloud_engines()[0],
                )),
                ..Default::default()
            },
        )
        .map_err(|e| anyhow!("{e:?}"))?;
    let controller = Principal::self_authenticating(b"native measurement diagnostics");
    pic.set_controllers(trial, None, vec![Principal::anonymous(), controller])
        .map_err(|e| anyhow!("{e:?}"))?;
    // Align the fixture away from a UTC-hour boundary before starting timers.
    let next_hour = pic.get_time().as_nanos_since_unix_epoch() / 1_000_000_000 / 3_600 + 1;
    pic.set_time((UNIX_EPOCH + Duration::from_secs(next_hour * 3_600 + 120)).into());
    pic.install_canister(
        trial,
        trial_wasm.clone(),
        encode_one(InitArgs {
            observed_ledger: ledger,
            sns_root: None,
            surplus_canister: None,
        })?,
        None,
    );
    let summary = || query::<_, Summary>(&pic, trial, "get_latency_summary", ());
    let fee = |value: Option<u64>| update::<_, ()>(&pic, ledger, "debug_set_fee", value);
    let fund = |e8s| {
        update::<_, ()>(
            &pic,
            ledger,
            "debug_set_balance",
            SetBalance {
                account: Account {
                    owner: trial,
                    subaccount: None,
                },
                e8s,
            },
        )
    };
    let calls = || query::<_, u64>(&pic, ledger, "debug_legacy_transfer_calls", ());
    let accepted = || query::<_, u64>(&pic, ledger, "debug_accepted_legacy_transfers", ());
    let balance = || {
        query::<_, candid::Nat>(
            &pic,
            ledger,
            "icrc1_balance_of",
            Account {
                owner: trial,
                subaccount: None,
            },
        )
    };
    let chain = || query::<_, u64>(&pic, ledger, "debug_chain_length", ());
    let next_maintenance = || {
        // Keep the virtual clock jumps shorter than ICP's default bounded
        // request lifetime while the Continuous reader has XNet work in flight.
        for _ in 0..20 {
            pic.advance_time(Duration::from_secs(180));
            for _ in 0..8 {
                pic.tick();
            }
        }
        pic.advance_time(Duration::from_secs(1));
    };
    let expect_skip = |reason| -> Result<()> {
        wait_for_poke_test(&pic, "hourly measurement skip", || {
            Ok(summary()?
                .last_skip
                .is_some_and(|skip| skip.reason == reason))
        })
        .with_context(|| {
            let actual = summary()
                .ok()
                .and_then(|value| value.last_skip)
                .map(|skip| skip.reason);
            format!("expected {reason:?}, last recorded skip {actual:?}")
        })
    };
    let snapshot = || -> Result<DiagnosticSnapshot> {
        let bytes = pic
            .query_call(
                trial,
                controller,
                "get_poll_diagnostics",
                candid::encode_args(())?,
            )
            .map_err(|e| anyhow!("{e:?}"))?;
        Ok(decode_one(&bytes)?)
    };
    let check_native_probe = |block, submitted| -> Result<u64> {
        let sample = snapshot()?
            .probes
            .into_iter()
            .find(|probe| probe.block == block)
            .context("missing native diagnostic correlation")?;
        let page: BlockPage = query(
            &pic,
            ledger,
            "query_blocks",
            BlockRequest {
                start: block,
                length: 1,
            },
        )?;
        assert_eq!(page.first_block_index, block);
        assert_eq!(
            sample.ledger_inclusion_ns,
            page.blocks[0].timestamp.timestamp_nanos
        );
        assert_eq!(sample.submitted_ns, Some(submitted));
        assert!(sample.committed_ns >= submitted);
        assert_eq!(sample.poll.observed_next, Some(block + 1));
        let demo: Option<candid::Reserved> = query(&pic, trial, "get_demo_result", block)?;
        assert!(
            demo.is_none(),
            "native self-transfer must not become a demo measurement"
        );
        Ok(sample.committed_ns - submitted)
    };

    for _ in 0..40 {
        pic.tick();
    }
    fund(10_000)?;
    next_maintenance();
    expect_skip(SkipReason::InsufficientIcp)?;
    fund(100_000_000)?;
    assert_eq!(balance()?, candid::Nat::from(100_000_000u64));
    fee(Some(10_001))?;
    next_maintenance();
    expect_skip(SkipReason::FeeOutsideBudget)?;
    fee(None)?;
    next_maintenance();
    expect_skip(SkipReason::FeeUnavailable)?;
    assert_eq!(calls()?, 0);
    assert_eq!(summary()?.latest_attempt_ns, None);

    fee(Some(10_000))?;
    let first_block = chain()?;
    next_maintenance();
    wait_for_poke_test(&pic, "autonomous native measurement", || {
        Ok(summary()?.rolling.count == 1)
    })
    .with_context(|| {
        format!(
            "summary {:?}, ledger calls {:?}, accepted {:?}",
            summary(),
            calls(),
            accepted()
        )
    })?;
    let first = summary()?
        .latest_attempt_ns
        .context("missing first attempt")?;
    assert_eq!(
        summary()?.rolling.maximum_ns,
        Some(check_native_probe(first_block, first)?)
    );
    assert_eq!(calls()?, 1);
    assert_eq!(balance()?, candid::Nat::from(99_990_000u64));

    pic.stop_canister(trial, None)
        .map_err(|e| anyhow!("{e:?}"))?;
    pic.start_canister(trial, None)
        .map_err(|e| anyhow!("{e:?}"))?;
    for _ in 0..30 {
        pic.tick();
    }
    assert_eq!(summary()?.latest_attempt_ns, Some(first));
    assert_eq!(
        calls()?,
        1,
        "a restart in the same UTC hour cannot submit again"
    );

    update::<_, ()>(
        &pic,
        ledger,
        "debug_set_legacy_behavior",
        ResponseFixture::DuplicateResponseAfterAccept,
    )?;
    let duplicate_block = chain()?;
    pic.stop_canister(trial, None)
        .map_err(|e| anyhow!("before missed hours: {e:?}"))?;
    pic.advance_time(Duration::from_secs(3 * 3_600 + 1));
    pic.start_canister(trial, None)
        .map_err(|e| anyhow!("after missed hours: {e:?}"))?;
    wait_for_poke_test(
        &pic,
        "duplicate response reconciled at cursor commit",
        || Ok(summary()?.rolling.count == 2),
    )?;
    assert_eq!(calls()?, 2, "missed hours cannot cause catch-up transfers");
    assert_eq!(accepted()?, 2);
    check_native_probe(
        duplicate_block,
        summary()?
            .latest_attempt_ns
            .context("missing duplicate attempt")?,
    )?;

    let ambiguous_block = chain()?;
    update::<_, ()>(
        &pic,
        ledger,
        "debug_set_query_blocks_reject_starts",
        vec![ambiguous_block],
    )?;
    update::<_, ()>(
        &pic,
        ledger,
        "debug_set_legacy_behavior",
        ResponseFixture::DropResponseAfterAccept,
    )?;
    next_maintenance();
    wait_for_poke_test(
        &pic,
        "accepted but ambiguously acknowledged transfer",
        || Ok(accepted()? == 3 && summary()?.pending),
    )?;
    let pending = summary()?
        .latest_attempt_ns
        .context("missing pending attempt")?;
    let last_success = summary()?.latest_success_ns;
    assert_eq!(
        summary()?.rolling.count,
        2,
        "a reply alone cannot publish a measurement"
    );
    pic.stop_canister(trial, None)
        .map_err(|e| anyhow!("{e:?}"))?;
    pic.upgrade_canister(trial, trial_wasm, candid::encode_args(())?, None)
        .map_err(|e| anyhow!("{e:?}"))?;
    pic.start_canister(trial, None)
        .map_err(|e| anyhow!("{e:?}"))?;
    assert!(summary()?.pending);
    assert_eq!(summary()?.latest_attempt_ns, Some(pending));
    assert_eq!(summary()?.latest_success_ns, last_success);
    assert_eq!(summary()?.rolling.count, 2);
    // Let startup maintenance arm its next hourly tick before moving time.
    for _ in 0..30 {
        pic.tick();
    }
    next_maintenance();
    expect_skip(SkipReason::PendingMeasurement)?;
    assert_eq!(
        calls()?,
        3,
        "outstanding intent precludes another transfer next hour"
    );

    update::<_, ()>(
        &pic,
        ledger,
        "debug_set_legacy_behavior",
        ResponseFixture::Normal,
    )?;
    update::<_, ()>(
        &pic,
        ledger,
        "debug_set_query_blocks_reject_starts",
        Vec::<u64>::new(),
    )?;
    // Unblock the existing recovery timer without invoking an external wake.
    pic.advance_time(Duration::from_secs(61));
    wait_for_poke_test(
        &pic,
        "autonomous reconciliation after stopped upgrade",
        || {
            let value = summary()?;
            Ok(!value.pending && value.rolling.count == 3)
        },
    )?;
    check_native_probe(ambiguous_block, pending)?;
    let native_history = pic
        .query_call(
            trial,
            Principal::anonymous(),
            "get_latency_history",
            candid::encode_args((next_hour / 24, 7u16))?,
        )
        .map_err(|e| anyhow!("{e:?}"))?;
    let history: Vec<HistoryDay> = decode_one(&native_history)?;
    assert_eq!(
        history
            .iter()
            .map(|day| day.measurement.distribution.count)
            .sum::<u64>(),
        3
    );
    assert_eq!(
        calls()?,
        3,
        "only the three measurements ever reach the transfer endpoint"
    );
    assert_eq!(
        balance()?,
        candid::Nat::from(99_970_000u64),
        "principal returns and only fees are debited"
    );
    assert_eq!(query::<_, u64>(&pic, cmc, "debug_calls", ())?, 0);
    assert_eq!(pic.cycle_balance(trial), 0);
    Ok(())
}
