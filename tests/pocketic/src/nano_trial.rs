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
    update::<_, ()>(&pic, ledger, "debug_set_balance", SetBalance {
        account: account_id(trial, [0; 32]),
        e8s: 100_000_000,
    })?;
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
