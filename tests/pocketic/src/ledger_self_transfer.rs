// This fixture is the official ICP Ledger release, not the test Ledger mock.
#[test]
#[ignore = "installs the DFINITY ICP Ledger in PocketIC"]
fn official_icp_ledger_records_a_one_e8_self_transfer() -> Result<()> {
    #[derive(CandidType, Deserialize, Debug, PartialEq)]
    struct Tokens {
        e8s: u64,
    }
    #[derive(CandidType, Deserialize, Debug, PartialEq)]
    struct Timestamp {
        timestamp_nanos: u64,
    }
    #[derive(CandidType)]
    struct Transfer {
        to: Vec<u8>,
        amount: Tokens,
        fee: Tokens,
        memo: u64,
        created_at_time: Option<Timestamp>,
    }
    #[derive(CandidType)]
    struct BlockRequest {
        start: u64,
        length: u64,
    }
    #[derive(CandidType, Deserialize, Debug, PartialEq)]
    enum Operation {
        Transfer {
            from: Vec<u8>,
            to: Vec<u8>,
            amount: Tokens,
            fee: Tokens,
            spender: Option<Vec<u8>>,
        },
    }
    #[derive(CandidType, Deserialize)]
    struct Transaction {
        memo: u64,
        created_at_time: Timestamp,
        icrc1_memo: Option<Vec<u8>>,
        operation: Option<Operation>,
    }
    #[derive(CandidType, Deserialize)]
    struct Block {
        transaction: Transaction,
        timestamp: Timestamp,
    }
    #[derive(CandidType, Deserialize)]
    struct Blocks {
        first_block_index: u64,
        blocks: Vec<Block>,
    }
    let pic = PocketIcBuilder::new().with_application_subnet().build();
    let ledger = pic.create_canister();
    let caller = Principal::self_authenticating(b"local stable ledger test");
    let account = legacy_account_id(caller, [0; 32]);
    let balance = 100_000;
    install_official_latency_ledger(&pic, ledger, caller, balance)?;
    let args = || Account { owner: caller, subaccount: None };
    let read = |method, bytes| pic.query_call(ledger, caller, method, bytes)
        .map_err(|error| anyhow!("{method}: {error:?}"));
    let fee: candid::Nat = decode_one(&read("icrc1_fee", candid::encode_args(())?)?)?;
    assert_eq!(fee, 10_000u64);
    let before: candid::Nat = query(&pic, ledger, "icrc1_balance_of", args())?;
    assert_eq!(before, balance);
    let created = pic.get_time().as_nanos_since_unix_epoch();
    let memo = u64::from_be_bytes(*b"EHPROBE1");
    let block_id = pic.update_call(ledger, caller, "transfer", encode_one(Transfer {
        to: account.clone(),
        amount: Tokens { e8s: 1 },
        fee: Tokens { e8s: 10_000 },
        memo,
        created_at_time: Some(Timestamp { timestamp_nanos: created }),
    })?).map_err(|error| anyhow!("transfer: {error:?}"))?;
    let block_id: Result<u64, candid::Reserved> = decode_one(&block_id)?;
    let block_id = block_id.expect("official ledger accepted ordinary self-transfer");
    let blocks: Blocks = query(&pic, ledger, "query_blocks", BlockRequest { start: block_id, length: 1 })?;
    assert_eq!(blocks.first_block_index, block_id);
    assert_eq!(blocks.blocks.len(), 1);
    let block = &blocks.blocks[0];
    assert!(block.timestamp.timestamp_nanos >= created);
    assert_eq!(block.transaction.memo, memo);
    assert_eq!(block.transaction.icrc1_memo, None);
    assert_eq!(block.transaction.created_at_time.timestamp_nanos, created);
    assert_eq!(block.transaction.operation, Some(Operation::Transfer {
        from: account.clone(), to: account,
        amount: Tokens { e8s: 1 }, fee: Tokens { e8s: 10_000 }, spender: None,
    }));
    let after: candid::Nat = query(&pic, ledger, "icrc1_balance_of", args())?;
    assert_eq!(after, balance - 10_000);
    Ok(())
}

fn install_official_latency_ledger(pic: &PocketIc, ledger: Principal, funded: Principal, balance: u64) -> Result<()> {
    #[derive(CandidType)]
    struct Tokens { e8s: u64 }
    #[derive(CandidType)]
    struct Init {
        minting_account: String,
        initial_values: Vec<(String, Tokens)>,
        send_whitelist: Vec<Principal>,
    }
    #[derive(CandidType)]
    enum InitArg { Init(Init) }
    let wasm = include_bytes!("../../fixtures/icp-ledger-51f4be01.wasm.gz");
    assert_eq!(
        format!("{:x}", Sha256::digest(wasm)),
        "51f4be010f23064137defacd627ffbec024c5133210c68ca3b80ab8f257101d6",
    );
    pic.add_cycles(ledger, 10_000_000_000_000);
    let hex = |principal| legacy_account_id(principal, [0; 32]).iter().map(|b| format!("{b:02x}")).collect::<String>();
    pic.install_canister(ledger, wasm.to_vec(), encode_one(InitArg::Init(Init {
        minting_account: hex(Principal::self_authenticating(b"minter")),
        initial_values: vec![(hex(funded), Tokens { e8s: balance })],
        send_whitelist: vec![],
    }))?, None);
    Ok(())
}

#[test]
#[ignore = "uses the live predecessor Wasm, real ICP Ledger and production timers in PocketIC"]
fn native_latency_survives_production_upgrade_and_uses_autonomous_reader() -> Result<()> {
    use std::time::Duration;

    #[derive(CandidType, Deserialize, Debug)]
    struct Distribution {
        count: u64,
        minimum_ns: Option<u64>,
    }
    #[derive(CandidType, Deserialize, Debug)]
    struct Summary {
        default_account: String,
        rolling: Distribution,
        latest_attempt_ns: Option<u64>,
        pending: bool,
    }
    #[derive(CandidType, Deserialize, Debug, PartialEq, Eq)]
    struct Demo {
        block_index: u64,
        block_timestamp_ns: u64,
        processed_at_ns: u64,
        observed_delay_ns: Option<u64>,
    }
    #[derive(CandidType, Deserialize, Debug)]
    struct Day {
        utc_day: u64,
        partial: bool,
    }
    #[derive(CandidType)]
    struct Tokens {
        e8s: u64,
    }
    #[derive(CandidType)]
    struct Transfer {
        to: Vec<u8>,
        amount: Tokens,
        fee: Tokens,
        memo: u64,
    }

    let candidate = wasm(&EVENT_HORIZON_PROD_WASM, "event-horizon", None)?;
    let current_512 = std::env::var_os("EH_CURRENT_512_PREDECESSOR_WASM");
    let existing_latency = std::env::var_os("EH_NATIVE_LATENCY_PREDECESSOR_WASM");
    let (predecessor, reviewed_hash) = if let Some(path) = &current_512 {
        (
            std::fs::read(path)?,
            "8514fd7d1612c367f77398fbab167e40e043e2cc02b01ce4d91af932171485d0",
        )
    } else if let Some(path) = &existing_latency {
        (
            std::fs::read(path)?,
            "1caa1d9530a17a12379924caeaa349b02a8f510fd88368616fcc6f5fbde757fe",
        )
    } else {
        (
            include_bytes!("../../fixtures/event_horizon_965da6b_production.wasm").to_vec(),
            "b861ad08971a2539eb244a8d22a93ae2d527fcefe2c192f88bea6c00f715e9ec",
        )
    };
    assert_eq!(format!("{:x}", Sha256::digest(&predecessor)), reviewed_hash);
    let pic = PocketIcBuilder::new()
        .with_application_subnet()
        .with_nns_subnet()
        .with_initial_time(pocket_ic::Time::from_nanos_since_unix_epoch(1_700_000_000_000_000_000))
        .build();
    let ledger = pic.create_canister_with_id(None, None, Principal::from_text("ryjl3-tyaaa-aaaaa-aaaba-cai")?)
        .map_err(|e| anyhow!(e))?;
    let donor = Principal::self_authenticating(b"local demonstration donor");
    install_official_latency_ledger(&pic, ledger, donor, 2_000_000)?;
    let backend = pic.create_canister();
    let workers = [
        Principal::self_authenticating(b"prepared local worker one"),
        Principal::self_authenticating(b"prepared local worker two"),
    ];
    pic.add_cycles(backend, 40_000_000_000_000);
    pic.install_canister(backend, predecessor, encode_one(WorkerInitArgs {
        observed_ledger: ledger, allowed_poke_callers: Some(workers.to_vec()),
    })?, None);
    let settle = || { for _ in 0..24 { pic.tick(); } };
    settle();
    let stable_size = || {
        pic.canister_status(backend, None)
            .expect("local canister status")
            .memory_metrics
            .stable_memory_size
    };
    let original_stable_size = stable_size();
    let upgrade = || -> Result<()> {
        if current_512.is_some() {
            pic.stop_canister(backend, None)
                .map_err(|error| anyhow!("stop latency backend: {error:?}"))?;
            let status = pic.canister_status(backend, None)
                .map_err(|error| anyhow!("latency backend status: {error:?}"))?;
            assert_eq!(format!("{:?}", status.status), "Stopped");
        }
        pic.upgrade_canister(backend, candidate.clone(), candid::encode_args(())?, None)
            .map_err(|error| anyhow!("latency upgrade: {error:?}"))?;
        if current_512.is_some() {
            pic.start_canister(backend, None)
                .map_err(|error| anyhow!("restart latency backend: {error:?}"))?;
        }
        Ok(())
    };
    if existing_latency.is_none() && current_512.is_none() {
        upgrade()?;
        settle();
    }
    let summary = || query::<_, Summary>(&pic, backend, "get_latency_summary", ());
    let account = legacy_account_id(backend, [0; 32]);
    let hex = account.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let initial = summary()?;
    assert_eq!(initial.default_account, hex);
    assert_eq!(initial.rolling.count, 0);
    assert!(!initial.pending);
    let balance = || query::<_, candid::Nat>(&pic, ledger, "icrc1_balance_of", Account { owner: backend, subaccount: None });
    let donation = pic.update_call(ledger, donor, "transfer", encode_one(Transfer {
        to: account, amount: Tokens { e8s: 400_000 }, fee: Tokens { e8s: 10_000 }, memo: 999,
    })?).map_err(|error| anyhow!("donation: {error:?}"))?;
    let donation: Result<u64, candid::Reserved> = decode_one(&donation)?;
    let donation = donation.expect("funded local donation");

    // Let the reader finish one pass just before hourly maintenance is due.
    // The next Very Fast pass is not due at the point we inspect the intent.
    pic.advance_time(Duration::from_secs(3_599));
    settle();
    let before = pic.cycle_balance(backend);
    pic.advance_time(Duration::from_secs(2));
    // Stop after the ledger commits but before the reader's page commit.
    for _ in 0..24 {
        pic.tick();
        if summary()?.pending && balance()? == 390_000u64 {
            break;
        }
    }
    let hourly_cycles = before.saturating_sub(pic.cycle_balance(backend));
    let outstanding = summary()?;
    assert!(outstanding.pending, "{outstanding:?}");
    assert_eq!(outstanding.rolling.count, 0);
    assert_eq!(balance()?, 390_000u64);
    let demo: Option<Demo> = query(&pic, backend, "get_demo_result", donation)?;
    let demo = demo.context("donation was read by the autonomous timer")?;
    assert_eq!(demo.block_index, donation);
    assert_eq!(demo.observed_delay_ns, demo.processed_at_ns.checked_sub(demo.block_timestamp_ns));
    assert!(query::<_, Option<Demo>>(&pic, backend, "get_demo_result", donation + 1)?.is_none());

    // The upgrade restores the normal poll and funding timers. The restored
    // funding timer must not spend a second fee in the same UTC hour.
    upgrade()?;
    settle();
    let completed = summary()?;
    assert_eq!(completed.latest_attempt_ns, outstanding.latest_attempt_ns);
    assert_eq!(completed.rolling.count, 1);
    assert!(completed.rolling.minimum_ns.unwrap() > 0);
    assert!(!completed.pending);
    assert_eq!(balance()?, 390_000u64);
    assert_eq!(
        query::<_, Option<Demo>>(&pic, backend, "get_demo_result", donation)?,
        Some(demo),
    );
    let days: Vec<Day> = decode_one(&pic.query_call(backend, Principal::anonymous(), "get_latency_history",
        candid::encode_args((0u64, 366u16))?).map_err(|error| anyhow!("history: {error:?}"))?)?;
    assert!(days.last().unwrap().partial);
    assert!(days.last().unwrap().utc_day > 0);
    println!(
        "local cycle balance change before the funding callback settled: {hourly_cycles}; stable memory bytes before and after: {original_stable_size} -> {}",
        stable_size(),
    );
    // Recovery after several missed hours submits once. With no upgrade or
    // worker wake, the normal autonomous poll must process the new block.
    pic.advance_time(Duration::from_secs(3 * 3_600 + 2));
    settle();
    pic.advance_time(Duration::from_secs(15));
    settle();
    assert_eq!(summary()?.rolling.count, 2);
    assert_eq!(balance()?, 380_000u64);
    for worker in workers {
        worker_poke(&pic, backend, worker)?;
    }
    upgrade()?;
    settle();
    assert_eq!(summary()?.rolling.count, 2);
    assert_eq!(balance()?, 380_000u64);
    Ok(())
}

#[test]
#[ignore = "exercises the generic raw ICP reader, archive recovery, and page commit in PocketIC"]
fn native_latency_generic_archive_retry_commits_measurements_once() -> Result<()> {
    #[derive(CandidType, Deserialize, Debug, PartialEq, Eq)]
    enum Scope {
        CanonicalIcp,
        IcpAdmission,
    }
    #[derive(CandidType, Deserialize)]
    struct Summary {
        scope: Scope,
        pending: bool,
        rolling: Distribution,
    }
    #[derive(CandidType, Deserialize)]
    struct Distribution {
        count: u64,
    }
    let env = Env::new_two_ledgers()?;
    env.set_scheduler_liquid_cycles_override(Some(40_000_000_000_000))?;
    update::<_, ()>(&env.pic, env.event_horizon, "debug_start_schedulers", ())?;
    for _ in 0..24 { env.pic.tick(); }
    env.poll()?;
    let read = || query::<_, Summary>(&env.pic, env.event_horizon, "get_latency_summary", ());
    assert_eq!(read()?.scope, Scope::IcpAdmission);
    let funding_cycles = || -> Result<u128> {
        let before = env.pic.cycle_balance(env.event_horizon);
        env.fund()?;
        Ok(before.saturating_sub(env.pic.cycle_balance(env.event_horizon)))
    };
    let dry_cycles = funding_cycles()?;
    let own = account_id(env.event_horizon, [0; 32]);
    let external = account_id(Principal::self_authenticating(b"donor"), [0; 32]);
    let contribution = env.append(external.clone(), own.clone(), 1, Some(b"EHPROBE1".to_vec()))?;
    env.append_observed(external, own, 1, None)?;
    env.set_balance(400_000)?;
    let funded_cycles = funding_cycles()?;
    println!("local settled funding costs (dry / one successful transfer): {dry_cycles} / {funded_cycles} cycles");
    assert!(read()?.pending);
    assert_eq!(env.raw_balance()?, 390_000);
    assert_eq!(env.accepted_with_memo(u64::from_be_bytes(*b"EHPROBE1"))?, 1);
    env.append_account_admission(7, None, 1_000_000_000)?;
    let archive = env.archive(env.ledger, contribution + 3)?;
    env.set_abort_after_staged_admission(true)?;
    env.poll()?;
    let result = || query::<_, Option<candid::Reserved>>(
        &env.pic, env.event_horizon, "get_demo_result", contribution,
    );
    // The contribution and self-transfer commit as a valid prefix before the
    // later admission aborts. The retry must leave both measurements unique.
    assert!(result()?.is_some());
    assert!(!read()?.pending);
    assert_eq!(read()?.rolling.count, 1);
    assert_eq!(env.state()?.admission_next_block, contribution + 2);
    env.set_abort_after_staged_admission(false)?;
    update::<_, ()>(&env.pic, archive, "debug_set_archive_reply_limit", 3u64)?;
    env.poll()?;
    assert!(!read()?.pending);
    assert_eq!(read()?.rolling.count, 1);
    assert!(result()?.is_some());
    assert!(env.subscription(7)?.is_some());
    assert_eq!(env.state()?.admission_next_block, contribution + 3);
    env.fund()?;
    env.poll()?;
    assert_eq!(read()?.rolling.count, 1);
    assert_eq!(env.accepted_with_memo(u64::from_be_bytes(*b"EHPROBE1"))?, 1);
    Ok(())
}

#[test]
#[ignore = "uses the real funding lane and a mock Ledger that can lose a committed reply"]
fn native_latency_lost_reply_allows_funding_and_reserve_recovery() -> Result<()> {
    #[derive(CandidType, Deserialize)]
    struct Summary {
        pending: bool,
        latest_attempt_ns: Option<u64>,
    }
    let env = Env::new_disabled()?;
    env.set_scheduler_liquid_cycles_override(Some(40_000_000_000_000))?;
    update::<_, ()>(&env.pic, env.event_horizon, "debug_start_schedulers", ())?;
    for _ in 0..24 { env.pic.tick(); }
    env.poll()?;
    let summary = || query::<_, Summary>(&env.pic, env.event_horizon, "get_latency_summary", ());
    let attempt_memo = u64::from_be_bytes(*b"EHPROBE1");
    let behavior = |value: LegacyBehavior| {
        update::<_, ()>(&env.pic, env.ledger, "debug_set_legacy_behavior", value)
    };
    env.set_balance(400_000)?;
    behavior(LegacyBehavior::DropResponseAfterAccept)?;
    env.fund()?;
    let attempt = summary()?.latest_attempt_ns;
    assert!(attempt.is_some());
    assert!(summary()?.pending);
    assert_eq!(env.accepted_with_memo(attempt_memo)?, 1);
    assert_eq!(env.raw_balance()?, 390_000);

    behavior(LegacyBehavior::Normal)?;
    env.set_balance(100_000_000)?;
    env.fund()?;
    assert!(summary()?.pending);
    assert_eq!(env.accepted_with_memo(attempt_memo)?, 1);
    assert_eq!(env.raw_balance()?, 1_690_001);
    assert_eq!(query::<_, u64>(&env.pic, env.cmc, "debug_calls", ())?, 1);

    env.set_liquid_cycles_override(Some(0))?;
    env.fund()?;
    assert_eq!(env.raw_balance()?, 10_000, "only the uncertain fee remains held");
    assert_eq!(query::<_, u64>(&env.pic, env.cmc, "debug_calls", ())?, 2);
    env.poll()?;
    assert!(!summary()?.pending);
    assert_eq!(summary()?.latest_attempt_ns, attempt);
    assert_eq!(env.accepted_with_memo(attempt_memo)?, 1);
    Ok(())
}
