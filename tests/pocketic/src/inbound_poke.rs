fn worker_poke(pic: &PocketIc, backend: Principal, caller: Principal) -> Result<()> {
    let reply = pic
        .update_call(backend, caller, "poke", candid::encode_args(())?)
        .map_err(|error| anyhow!("worker poke: {error}"))?;
    Ok(decode_args(&reply)?)
}

fn wait_for_poke_test(
    pic: &PocketIc,
    description: &str,
    mut ready: impl FnMut() -> Result<bool>,
) -> Result<()> {
    for _ in 0..60 {
        if ready()? {
            return Ok(());
        }
        pic.tick();
    }
    bail!("did not observe {description}")
}

#[derive(CandidType)]
struct WorkerInitArgs {
    observed_ledger: Principal,
    allowed_poke_callers: Option<Vec<Principal>>,
}

#[test]
#[ignore = "runs a pinned historical production Wasm and the candidate in PocketIC"]
fn production_poke_permissions_are_instance_local_and_upgradable() -> Result<()> {
    let candidate = wasm(&EVENT_HORIZON_PROD_WASM, "event-horizon", None)?;
    let old = std::fs::read(
        workspace_root()?.join("tests/fixtures/event_horizon_81c5a0d_production.wasm"),
    )?;
    assert_eq!(
        format!("{:x}", Sha256::digest(&old)),
        "2792706c1100d23da6f9980cf3412d544edf87417c1ea9dad12ea3b661248528"
    );
    let env = Env::with_anchors(
        wasm(&EVENT_HORIZON_WASM, "event-horizon", Some("debug_api"))?,
        8_000_000_000_000,
        false,
        false,
        false,
        true,
    )?;
    let pic = &env.pic;
    let worker = Principal::self_authenticating([1]);
    let other = Principal::self_authenticating([2]);
    let old_arguments = encode_one(InitArgs {
        observed_ledger: env.ledger,
        sns_root: None,
        surplus_canister: None,
    })?;
    let install = |module, args| {
        let id = pic.create_canister();
        pic.add_cycles(id, 8_000_000_000_000);
        pic.install_canister(id, module, args, None);
        id
    };
    let canonical = install(old, old_arguments.clone());
    let upgrade = |argument| {
        pic.upgrade_canister(canonical, candidate.clone(), argument, None)
            .map_err(|error| anyhow!("worker policy upgrade: {error}"))
    };
    let assert_rejected = |id, caller| {
        let reject = pic
            .update_call(id, caller, "poke", candid::encode_args(()).unwrap())
            .expect_err("ingress must be rejected");
        assert_eq!(
            reject.error_code,
            pocket_ic::ErrorCode::CanisterRejectedMessage,
            "{reject}"
        );
    };
    let explicitly_empty = install(
        candidate.clone(),
        encode_one(WorkerInitArgs {
            observed_ledger: env.ledger,
            allowed_poke_callers: Some(vec![]),
        })?,
    );
    let configured = install(
        candidate.clone(),
        encode_one(WorkerInitArgs {
            observed_ledger: env.ledger,
            allowed_poke_callers: Some(vec![other]),
        })?,
    );
    let omitted = install(candidate.clone(), old_arguments);
    upgrade(candid::encode_args(())?)?;
    for id in [canonical, explicitly_empty, omitted] {
        assert_rejected(id, worker);
        assert_rejected(id, Principal::anonymous());
        assert_eq!(
            query::<_, InstanceInfo>(pic, id, "get_instance", ())?.observed_ledger,
            env.ledger
        );
    }
    worker_poke(pic, configured, other)?;
    assert_rejected(configured, worker);

    upgrade(encode_one(Some(vec![worker, env.subscriber]))?)?;
    worker_poke(pic, canonical, worker)?;
    worker_poke(pic, canonical, env.subscriber)?;
    assert_rejected(canonical, other);
    assert_rejected(canonical, Principal::anonymous());
    let forward = |from| {
        update::<_, std::result::Result<(), String>>(pic, from, "debug_forward_poke", canonical)
    };
    assert_eq!(forward(env.subscriber)?, Ok(()));
    assert!(forward(env.subscriber_second)?
        .unwrap_err()
        .contains("unauthorised poke"));

    for args in [
        vec![],
        candid::encode_args(())?,
        encode_one(None::<Vec<Principal>>)?,
    ] {
        upgrade(args)?;
        worker_poke(pic, canonical, worker)?;
    }
    for invalid in [
        encode_one(Some(vec![Principal::anonymous()]))?,
        encode_one(Some(vec![Principal::management_canister()]))?,
        encode_one(Some(vec![worker, worker]))?,
        encode_one(Some(vec![worker; 17]))?,
        encode_one(Some(vec!["not a principal"]))?,
        b"malformed candid".to_vec(),
    ] {
        assert!(
            upgrade(invalid).is_err(),
            "invalid upgrade unexpectedly succeeded"
        );
        worker_poke(pic, canonical, worker)?;
    }
    upgrade(encode_one(Some(vec![other]))?)?;
    assert_rejected(canonical, worker);
    worker_poke(pic, canonical, other)?;
    upgrade(encode_one(Some(Vec::<Principal>::new()))?)?;
    assert_rejected(canonical, other);
    worker_poke(pic, configured, other)?;

    let expected = Sha256::digest(&candidate).to_vec();
    for id in [canonical, configured, explicitly_empty, omitted] {
        assert_eq!(
            pic.canister_status(id, None)
                .map_err(|error| anyhow!("{error}"))?
                .module_hash,
            Some(expected.clone())
        );
    }
    Ok(())
}

fn canonical_worker_environment() -> Result<(Env, [Principal; 2])> {
    let backend = wasm(&EVENT_HORIZON_WASM, "event-horizon", Some("debug_api"))?;
    wasm(&HISTORIAN_WASM, "mock-historian", Some("interleaving_gate"))?;
    let env = Env::new()?;
    let callers = [
        Principal::self_authenticating([3]),
        Principal::self_authenticating([4]),
    ];
    env.pic
        .upgrade_canister(
            env.event_horizon,
            backend,
            encode_one(Some(callers.to_vec()))?,
            None,
        )
        .map_err(|error| anyhow!("test policy upgrade: {error}"))?;
    env.set_scheduler_liquid_cycles_override(Some(2_000_000_000_000))?;
    env.poll()?;
    Ok((env, callers))
}

#[test]
#[ignore = "checks default-disabled ingress and autonomous scheduling in PocketIC"]
fn canonical_disabled_poke_leaves_autonomous_poll_intact() -> Result<()> {
    use std::time::Duration;
    let env = Env::new()?;
    let pic = &env.pic;
    let backend = env.event_horizon;
    env.set_scheduler_liquid_cycles_override(Some(2_000_000_000_000))?;
    update::<_, ()>(pic, backend, "debug_start_schedulers", ())?;
    wait_for_poke_test(pic, "prospective ordinary poll", || {
        Ok(
            env.state()?.observed_bootstrapped
                && env.scheduler_lane_state("poll")? == [false, true],
        )
    })?;
    let before = env.state()?.observed_next_block;
    let late = env.append_legacy_other("mint")?;
    assert_eq!(before, late);
    for caller in [Principal::anonymous(), Principal::self_authenticating([1])] {
        assert!(worker_poke(pic, backend, caller).is_err());
    }
    pic.advance_time(Duration::from_secs(3_599));
    pic.tick();
    assert_eq!(env.scheduler_lane_counts("poll")?, [1, 0]);
    assert_eq!(env.state()?.observed_next_block, before);
    pic.advance_time(Duration::from_secs(2));
    wait_for_poke_test(pic, "ordinary Economy reconciliation", || {
        Ok(env.state()?.observed_next_block == late + 1)
    })?;
    assert_eq!(env.scheduler_lane_counts("poll")?, [2, 0]);
    Ok(())
}

#[derive(Debug, CandidType, Deserialize)]
struct PokeHistorianGate {
    entered: u64,
    waiting: bool,
}

fn poke_historian_gate(env: &Env) -> Result<PokeHistorianGate> {
    query(&env.pic, env.historian, "debug_route_gate_state", ())
}

fn set_poke_historian_gate(env: &Env, hold: bool) -> Result<()> {
    update(&env.pic, env.historian, "debug_route_gate", hold)
}

#[test]
#[ignore = "upgrades a scheduled poll with durable cursor progress and abandoned matching scratch"]
fn upgrade_abandons_incomplete_poll_scratch_and_recovers_from_committed_cursor() -> Result<()> {
    use std::time::Duration;
    let (env, callers) = canonical_worker_environment()?;
    env.admit(7, None, 10 * ICP_E8S)?;
    set_poke_historian_gate(&env, true)?;
    let first = env.append(
        account_id(env.subscriber_second, [0; 32]),
        account_id(env.subscriber, numbered(7)),
        10,
        None,
    )?;
    env.append_account_admission_for(env.subscriber, 8, None, 10 * ICP_E8S)?;
    let gate_entries = poke_historian_gate(&env)?.entered;
    update::<_, ()>(
        &env.pic,
        env.event_horizon,
        "debug_start_schedulers",
        (),
    )?;
    worker_poke(&env.pic, env.event_horizon, callers[0])?;
    wait_for_poke_test(&env.pic, "pending Historian after a committed matching prefix", || {
        let gate = poke_historian_gate(&env)?;
        Ok(gate.entered > gate_entries && gate.waiting)
    }).with_context(|| format!("state={:?} gate={:?} logs={:?}", env.state(), poke_historian_gate(&env), env.public_logs()))?;
    assert_eq!(env.state()?.observed_next_block, first + 1);
    assert_eq!(env.subscriber_observation()?.pokes, 0);

    env.upgrade_same_debug_wasm()?;
    assert_eq!(env.state()?.observed_next_block, first + 1);
    set_poke_historian_gate(&env, false)?;
    update::<_, ()>(&env.pic, env.event_horizon, "debug_start_schedulers", ())?;
    env.pic.advance_time(Duration::from_secs(3_601));
    wait_for_poke_test(&env.pic, "post-upgrade recovery of unfinished admission", || {
        Ok(env.state()?.observed_next_block >= first + 2)
    }).with_context(|| format!("state={:?} gate={:?} logs={:?}", env.state(), poke_historian_gate(&env), env.public_logs()))?;
    assert!(env.subscription(8)?.is_some());
    assert_eq!(env.subscriber_observation()?.pokes, 0);
    Ok(())
}

#[test]
#[ignore = "stops with a held Historian reply before an argument-free upgrade"]
fn stopped_upgrade_drains_held_historian_and_resumes_polling() -> Result<()> {
    use pocket_ic::common::rest::RawEffectivePrincipal;
    use std::time::Duration;

    #[derive(CandidType)]
    struct StopArgs {
        canister_id: Principal,
    }

    let (env, callers) = canonical_worker_environment()?;
    env.admit(7, None, 10 * ICP_E8S)?;
    set_poke_historian_gate(&env, true)?;
    let first = env.append(
        account_id(env.subscriber_second, [0; 32]),
        account_id(env.subscriber, numbered(7)),
        10,
        None,
    )?;
    env.append_account_admission_for(env.subscriber, 8, None, 10 * ICP_E8S)?;
    update::<_, ()>(&env.pic, env.event_horizon, "debug_start_schedulers", ())?;
    worker_poke(&env.pic, env.event_horizon, callers[0])?;
    wait_for_poke_test(&env.pic, "held Historian reply", || {
        Ok(poke_historian_gate(&env)?.entered > 0 && poke_historian_gate(&env)?.waiting)
    })?;
    assert_eq!(env.state()?.observed_next_block, first + 1);

    let controller = env.pic.get_controllers(env.event_horizon)[0];
    let stop = env.pic.submit_call_with_effective_principal(
        Principal::management_canister(),
        RawEffectivePrincipal::CanisterId(env.event_horizon.as_slice().to_vec()),
        controller,
        "stop_canister",
        encode_one(StopArgs { canister_id: env.event_horizon })?,
    ).map_err(|error| anyhow!("submit stop: {error:?}"))?;
    wait_for_poke_test(&env.pic, "stopping status", || {
        let status = env.pic.canister_status(env.event_horizon, Some(controller))
            .map_err(|error| anyhow!("status while stopping: {error:?}"))?;
        Ok(format!("{:?}", status.status) == "Stopping")
    })?;
    for _ in 0..3 {
        env.pic.tick();
    }
    let held_status = env.pic.canister_status(env.event_horizon, Some(controller))
        .map_err(|error| anyhow!("status with held reply: {error:?}"))?;
    assert_eq!(format!("{:?}", held_status.status), "Stopping");
    set_poke_historian_gate(&env, false)?;
    wait_for_poke_test(&env.pic, "fully stopped status", || {
        let status = env.pic.canister_status(env.event_horizon, Some(controller))
            .map_err(|error| anyhow!("status while draining: {error:?}"))?;
        Ok(format!("{:?}", status.status) == "Stopped")
    })?;
    env.pic.await_call_no_ticks(stop).map_err(|error| anyhow!("stop response: {error:?}"))?;

    env.upgrade_same_debug_wasm()?;
    env.pic.start_canister(env.event_horizon, Some(controller))
        .map_err(|error| anyhow!("restart: {error:?}"))?;
    update::<_, ()>(&env.pic, env.event_horizon, "debug_start_schedulers", ())?;
    assert!(env.state()?.observed_next_block > first);
    assert!(env.subscription(7)?.is_some());
    let later = env.append(
        account_id(env.subscriber_second, [0; 32]),
        account_id(env.subscriber, numbered(7)),
        11,
        None,
    )?;
    env.pic.advance_time(Duration::from_secs(3_601));
    wait_for_poke_test(&env.pic, "post-upgrade autonomous progress", || {
        Ok(env.state()?.observed_next_block > later)
    })?;
    assert!(env.subscription(8)?.is_some());
    let logs = env.public_logs()?;
    assert!(!logs.contains("CallFutureState"), "{logs}");
    assert!(!logs.contains("dlmalloc"), "{logs}");
    Ok(())
}

#[test]
#[ignore = "stops an idle backend before an argument-free upgrade"]
fn stopped_idle_upgrade_preserves_state_and_resumes_polling() -> Result<()> {
    use std::time::Duration;

    let (env, callers) = canonical_worker_environment()?;
    env.admit(7, None, 10 * ICP_E8S)?;
    let before = env.state()?;
    let pricing_before = env.pricing()?;
    let controller = env.pic.get_controllers(env.event_horizon)[0];
    env.pic.stop_canister(env.event_horizon, Some(controller))
        .map_err(|error| anyhow!("stop idle backend: {error:?}"))?;
    let status = env.pic.canister_status(env.event_horizon, Some(controller))
        .map_err(|error| anyhow!("stopped status: {error:?}"))?;
    assert_eq!(format!("{:?}", status.status), "Stopped");
    env.upgrade_same_debug_wasm()?;
    env.pic.start_canister(env.event_horizon, Some(controller))
        .map_err(|error| anyhow!("restart idle backend: {error:?}"))?;
    assert_eq!(env.state()?.observed_next_block, before.observed_next_block);
    assert!(env.subscription(7)?.is_some());
    assert_eq!(env.pricing()?, pricing_before);
    worker_poke(&env.pic, env.event_horizon, callers[0])?;
    update::<_, ()>(&env.pic, env.event_horizon, "debug_start_schedulers", ())?;
    env.price_once()?;
    env.fund()?;
    let later = env.append(
        account_id(env.subscriber_second, [0; 32]),
        account_id(env.subscriber, numbered(7)),
        11,
        None,
    )?;
    env.pic.advance_time(Duration::from_secs(3_601));
    wait_for_poke_test(&env.pic, "idle-upgrade autonomous progress", || {
        Ok(env.state()?.observed_next_block > later)
    })?;
    let logs = env.public_logs()?;
    assert!(!logs.contains("CallFutureState"), "{logs}");
    assert!(!logs.contains("dlmalloc"), "{logs}");
    Ok(())
}

#[test]
#[ignore = "stopped upgrade from the exact deployed 512-block production module"]
fn exact_deployed_predecessor_stopped_upgrade_preserves_public_state() -> Result<()> {
    #[derive(CandidType)]
    struct ProductionInit {
        observed_ledger: Principal,
        sns_root: Option<Principal>,
        surplus_canister: Option<Principal>,
        icp_admission_notifier: Option<Principal>,
        allowed_poke_callers: Option<Vec<Principal>>,
    }

    let predecessor = std::fs::read(std::env::var("EH_PREDECESSOR_BACKEND_WASM")?)?;
    assert_eq!(
        format!("{:x}", Sha256::digest(&predecessor)),
        "8514fd7d1612c367f77398fbab167e40e043e2cc02b01ce4d91af932171485d0"
    );
    let candidate = std::fs::read(std::env::var("EH_CANDIDATE_BACKEND_WASM")?)?;
    let env = Env::with_anchors(
        wasm(&EVENT_HORIZON_WASM, "event-horizon", Some("debug_api"))?,
        200_000_000_000_000,
        false,
        false,
        false,
        true,
    )?;
    let pic = &env.pic;
    let backend = pic.create_canister();
    pic.add_cycles(backend, 200_000_000_000_000);
    let caller = Principal::self_authenticating([44]);
    pic.install_canister(
        backend,
        predecessor,
        encode_one(ProductionInit {
            observed_ledger: env.ledger,
            sns_root: None,
            surplus_canister: None,
            icp_admission_notifier: None,
            allowed_poke_callers: Some(vec![caller]),
        })?,
        None,
    );
    for _ in 0..30 { pic.tick(); }
    let instance_before: InstanceInfo = query(pic, backend, "get_instance", ())?;
    let pricing_before: Pricing = query(pic, backend, "get_pricing", ())?;
    let first = env.append(
        account_id(Principal::from_slice(&[91, 1]), [0; 32]),
        account_id(backend, [0; 32]),
        1,
        None,
    )?;
    worker_poke(pic, backend, caller)?;
    wait_for_poke_test(pic, "pre-upgrade production observation", || {
        Ok(query::<_, Option<candid::Reserved>>(pic, backend, "get_demo_result", first)?.is_some())
    })?;
    let controller = pic.get_controllers(backend)[0];
    pic.stop_canister(backend, Some(controller))
        .map_err(|error| anyhow!("stop predecessor: {error:?}"))?;
    let stopped = pic.canister_status(backend, Some(controller))
        .map_err(|error| anyhow!("predecessor status: {error:?}"))?;
    assert_eq!(format!("{:?}", stopped.status), "Stopped");
    pic.upgrade_canister(backend, candidate, encode_one(())?, Some(controller))
        .map_err(|error| anyhow!("upgrade predecessor: {error:?}"))?;
    pic.start_canister(backend, Some(controller))
        .map_err(|error| anyhow!("restart predecessor: {error:?}"))?;
    assert_eq!(query::<_, InstanceInfo>(pic, backend, "get_instance", ())?, instance_before);
    assert_eq!(query::<_, Pricing>(pic, backend, "get_pricing", ())?, pricing_before);
    assert!(query::<_, Option<candid::Reserved>>(pic, backend, "get_demo_result", first)?.is_some());
    let later = env.append(
        account_id(Principal::from_slice(&[91, 2]), [0; 32]),
        account_id(backend, [0; 32]),
        1,
        None,
    )?;
    worker_poke(pic, backend, caller)?;
    wait_for_poke_test(pic, "post-upgrade production observation", || {
        Ok(query::<_, Option<candid::Reserved>>(pic, backend, "get_demo_result", later)?.is_some())
    })?;
    Ok(())
}

#[test]
#[ignore = "holds an actual scheduled poll beyond its pinned ICP boundary"]
fn canonical_worker_pokes_follow_the_pinned_boundary_without_overlapping() -> Result<()> {
    use std::time::Duration;
    for start_with_poke in [false, true] {
        let (env, callers) = canonical_worker_environment()?;
        let pic = &env.pic;
        let backend = env.event_horizon;
        env.admit(7, None, 10 * ICP_E8S)?;
        update::<_, ()>(pic, backend, "debug_start_schedulers", ())?;
        wait_for_poke_test(pic, "initial Economy scheduler pass", || {
            Ok(env.scheduler_lane_counts("poll")?[0] == 1
                && env.scheduler_lane_state("poll")? == [false, true]
                && env.scheduler_lane_counts("funding")?[0] == 1
                && env.scheduler_lane_state("funding")? == [false, true]
                && env.scheduler_lane_counts("pricing")?[0] == 1
                && env.scheduler_lane_state("pricing")? == [false, true])
        })?;
        assert_eq!(env.state()?.polling_mode, PollingMode::Economy);
        let first = env.state()?.observed_next_block;
        let transfer = |target| {
            env.append(
                account_id(env.subscriber_second, [0; 32]),
                account_id(env.subscriber, numbered(target)),
                10,
                None,
            )
        };
        transfer(7)?;
        env.append_account_admission_for(env.subscriber, 8, None, 10 * ICP_E8S)?;
        set_poke_historian_gate(&env, true)?;
        let before_gate = poke_historian_gate(&env)?.entered;

        if start_with_poke {
            pic.advance_time(Duration::from_secs(3_590));
            let queued = [callers[0], callers[1], callers[0]].map(|caller| {
                pic.submit_call(backend, caller, "poke", candid::encode_args(()).unwrap())
            });
            for message in queued {
                let message = message.map_err(|error| anyhow!("{error}"))?;
                let reply = pic
                    .await_call(message)
                    .map_err(|error| anyhow!("{error}"))?;
                decode_args::<()>(&reply)?;
            }
        } else {
            pic.advance_time(Duration::from_secs(3_601));
        }

        wait_for_poke_test(
            pic,
            "Historian wait after capture of the first poll tip",
            || {
                let gate = poke_historian_gate(&env)?;
                Ok(gate.entered == before_gate + 1 && gate.waiting)
            },
        )?;
        assert_eq!(poke_historian_gate(&env)?.entered, before_gate + 1);
        assert_eq!(env.state()?.observed_next_block, first + 1);
        // The active supervised poll retains a recovery watchdog timer.
        assert_eq!(env.scheduler_lane_state("poll")?, [true, true]);
        let late = first + 2;
        transfer(7)?;
        for worker in [callers[1], callers[0], callers[1]] {
            worker_poke(pic, backend, worker)?;
        }

        if start_with_poke {
            // Cross the superseded Economy deadline with a pending wake and
            // let the ordinary funding lane request rescheduling.
            let minted_before: u64 = query(pic, env.cmc, "debug_calls", ())?;
            env.set_balance(ICP_E8S)?;
            pic.advance_time(Duration::from_secs(11));
            wait_for_poke_test(pic, "funding completion while the wake is pending", || {
                Ok(
                    query::<_, u64>(pic, env.cmc, "debug_calls", ())? == minted_before + 1
                        && env.scheduler_lane_state("funding")? == [false, true],
                )
            })?;
        }
        // The funded window adds the scheduled self-transfer and CMC transfer.
        // Both belong to the follow-up scan, beyond the in-flight pinned tip.
        assert_eq!(
            env.accepted_with_memo(u64::from_be_bytes(*b"EHPROBE1"))?,
            u64::from(start_with_poke)
        );
        let caught_up = late + 1 + 2 * u64::from(start_with_poke);
        assert!(env.scheduler_lane_counts("funding")?[0] >= 1);
        assert!(env.scheduler_lane_counts("pricing")?[0] >= 1);
        assert_eq!(env.scheduler_lane_counts("poll")?, [2, 0]);
        assert_eq!(env.state()?.observed_next_block, first + 1);
        assert_eq!(env.subscriber_observation()?.pokes, 0);

        set_poke_historian_gate(&env, false)?;
        env.wait_for_subscriber(
            "second notification after one immediate follow-up",
            |observation| observation.pokes == 2,
        )?;
        let observation = env.subscriber_observation()?;
        assert_eq!(observation.last_caller, Some(backend));
        assert_eq!(observation.matches.len(), 1);
        assert_eq!(observation.matches[0].target, WatchTarget::Subaccount(7));
        assert_eq!(observation.matches[0].first_block_index, late);
        assert_eq!(env.state()?.observed_next_block, caught_up);
        assert_eq!(env.state()?.admission_next_block, caught_up);
        assert_eq!(env.scheduler_lane_counts("poll")?, [3, 0]);

        wait_for_poke_test(pic, "restored ordinary timer", || {
            Ok(env.scheduler_lane_state("poll")? == [false, true])
        })?;
        transfer(99)?;
        pic.advance_time(Duration::from_secs(3_599));
        pic.tick();
        assert_eq!(env.scheduler_lane_counts("poll")?, [3, 0]);
        pic.advance_time(Duration::from_secs(2));
        wait_for_poke_test(pic, "ordinary follow-on scan", || {
            Ok(env.state()?.observed_next_block > caught_up)
        })?;
        assert_eq!(env.scheduler_lane_counts("poll")?, [4, 0]);
        assert_eq!(env.subscriber_observation()?.pokes, 2);

        // A new idle request is independent of the preceding work and advances
        // the next deadline again.
        transfer(7)?;
        worker_poke(pic, backend, callers[1])?;
        env.wait_for_subscriber("later independent wake", |observation| {
            observation.pokes == 3
        })?;
        assert_eq!(env.scheduler_lane_counts("poll")?, [5, 0]);

        wait_for_poke_test(pic, "settled wake before a sequential request", || {
            Ok(env.scheduler_lane_state("poll")? == [false, true])
        })?;
        transfer(7)?;
        worker_poke(pic, backend, callers[0])?;
        env.wait_for_subscriber("sequential wake with no elapsed cooldown", |observation| {
            observation.pokes == 4
        })?;
        assert_eq!(env.scheduler_lane_counts("poll")?, [6, 0]);
    }
    Ok(())
}

#[test]
#[ignore = "uses real guarded polls and post-await trap cleanup"]
fn canonical_worker_pokes_respect_reserve_and_recover_after_trap() -> Result<()> {
    use std::time::Duration;
    let (env, callers) = canonical_worker_environment()?;
    let pic = &env.pic;
    let backend = env.event_horizon;
    let before = env.state()?.observed_next_block;
    env.set_scheduler_liquid_cycles_override(Some(900_000_000_000))?;
    env.set_balance(ICP_E8S)?;
    update::<_, ()>(pic, backend, "debug_start_schedulers", ())?;
    env.append_legacy_other("mint")?;
    for _ in 0..3 {
        worker_poke(pic, backend, callers[0])?;
    }
    wait_for_poke_test(pic, "funding under Reserve Protection", || {
        Ok(env.accepted_with_memo(1_347_768_404)? == 1
            && env.scheduler_lane_state("funding")? == [false, true])
    })?;
    assert_eq!(env.scheduler_lane_counts("poll")?, [0, 0]);
    assert_eq!(env.state()?.observed_next_block, before);
    assert_eq!(env.state()?.polling_mode, PollingMode::ReserveProtection);

    env.set_scheduler_liquid_cycles_override(Some(2_000_000_000_000))?;
    pic.advance_time(Duration::from_secs(3_601));
    wait_for_poke_test(pic, "ordinary reserve recovery", || {
        Ok(env.state()?.observed_next_block > before
            && env.scheduler_lane_state("poll")? == [false, true])
    })?;
    assert_eq!(env.state()?.polling_mode, PollingMode::Economy);
    assert_eq!(env.scheduler_lane_counts("poll")?, [1, 0]);

    env.append_account_admission_for(env.subscriber, 7, None, 10 * ICP_E8S)?;
    set_poke_historian_gate(&env, true)?;
    env.arm_scheduler_trap("poll")?;
    worker_poke(pic, backend, callers[0])?;
    wait_for_poke_test(pic, "poke-initiated scan waiting on Historian", || {
        let gate = poke_historian_gate(&env)?;
        Ok(gate.entered == 1 && gate.waiting)
    })?;
    worker_poke(pic, backend, callers[1])?;
    set_poke_historian_gate(&env, false)?;
    wait_for_poke_test(pic, "trap cleanup and delayed recovery timer", || {
        Ok(env.scheduler_lane_state("poll")? == [false, true])
    })?;
    assert!(env.public_logs()?.contains("forced poll scheduler trap"));
    assert_eq!(env.scheduler_lane_counts("poll")?, [2, 0]);
    pic.advance_time(Duration::from_secs(10));
    pic.tick();
    assert_eq!(env.scheduler_lane_counts("poll")?, [2, 0]);

    let restart_cursor = env.state()?.observed_next_block;
    env.append_legacy_other("mint")?;
    worker_poke(pic, backend, callers[1])?;
    wait_for_poke_test(pic, "legitimate wake after lane recovery", || {
        Ok(env.state()?.observed_next_block > restart_cursor
            && env.scheduler_lane_state("poll")? == [false, true])
    })?;
    assert_eq!(env.scheduler_lane_counts("poll")?, [3, 0]);
    Ok(())
}

#[test]
#[ignore = "exhausts a real replicated backend callback instruction budget"]
fn legacy_page_instruction_exhaustion_resumes_from_committed_prefix() -> Result<()> {
    use std::time::Duration;
    let env = Env::new()?;
    let pic = &env.pic;
    let backend = env.event_horizon;
    env.price_once()?;
    env.poll()?;
    let first = env.state()?.observed_next_block;
    env.append_ledger_batch(DebugBatchKind::Irrelevant, 512)?;
    env.append_account_admission_for(env.subscriber, 7, None, 10 * ICP_E8S)?;
    env.append_ledger_batch(DebugBatchKind::Irrelevant, 510)?;
    let demo_block = env.append(
        account_id(Principal::from_slice(&[91]), [0; 32]),
        account_id(backend, [0; 32]),
        1,
        None,
    )?;
    let demo = || query::<_, Option<candid::Reserved>>(pic, backend, "get_demo_result", demo_block);
    pic.update_call(backend, Principal::anonymous(), "debug_exhaust_legacy_at",
        candid::encode_args((first + 512, 512u64))?).map_err(|e| anyhow!("{e:?}"))?;
    assert!(pic
        .update_call(backend, Principal::anonymous(), "<event horizon internal> supervised_poll", candid::encode_args(())?)
        .is_err());
    env.set_scheduler_liquid_cycles_override(Some(2_000_000_000_000))?;
    update::<_, ()>(pic, backend, "debug_start_schedulers", ())?;
    wait_for_poke_test(pic, "replicated instruction limit and recovery", || {
        Ok(env.public_logs()?.contains("attempted=512 retry_limit=256"))
    })?;
    let logs = env.public_logs()?;
    println!("{logs}");
    assert!(logs.contains("exceeded the limit of 40000000000 instructions"), "{logs}");
    assert_eq!(env.state()?.observed_next_block, first + 512);
    assert_eq!(env.state()?.admission_next_block, first + 512);
    assert!(env.subscription(7)?.is_none());
    assert!(demo()?.is_none());
    assert_eq!(env.scheduler_lane_state("poll")?, [false, true]);
    // The bounded scratch-cleanup pass now uses the existing poll timer too.
    assert!(env.scheduler_lane_counts("poll")?[0] >= 1);
    pic.advance_time(Duration::from_secs(3601));
    wait_for_poke_test(pic, "smaller pages without an external wake", || {
        Ok(env.state()?.observed_next_block == demo_block + 1
            && env.scheduler_lane_state("poll")? == [false, true])
    })?;
    assert_eq!(env.state()?.admission_next_block, demo_block + 1);
    assert_eq!(env.state()?.subscriptions, 1);
    assert!(env.subscription(7)?.is_some());
    assert!(demo()?.is_some());
    assert_eq!(env.scheduler_lane_counts("poll")?[1], 0);
    Ok(())
}

#[test]
#[ignore = "exhausts a real callback, then traps its supervising rejection callback"]
fn orphaned_durable_poll_generation_is_retired_without_an_external_wake() -> Result<()> {
    use std::time::Duration;
    let env = Env::new()?;
    let pic = &env.pic;
    let backend = env.event_horizon;
    env.price_once()?;
    env.poll()?;
    let first = env.state()?.observed_next_block;
    env.append_ledger_batch(DebugBatchKind::Irrelevant, 512)?;
    env.append_ledger_batch(DebugBatchKind::Irrelevant, 512)?;
    pic.update_call(
        backend,
        Principal::anonymous(),
        "debug_exhaust_legacy_at",
        candid::encode_args((first + 512, 512u64))?,
    )
    .map_err(|error| anyhow!("arm actual exhaustion: {error:?}"))?;
    update::<_, ()>(pic, backend, "debug_trap_poll_rejection", ())?;
    env.set_scheduler_liquid_cycles_override(Some(2_000_000_000_000))?;
    update::<_, ()>(pic, backend, "debug_start_schedulers", ())?;
    let recovery_state = || -> Result<(bool, u64, u64, bool)> {
        let bytes = pic
            .query_call(
                backend,
                Principal::anonymous(),
                "debug_recovery_state",
                candid::encode_args(())?,
            )
            .map_err(|error| anyhow!("recovery state: {error:?}"))?;
        Ok(candid::decode_args(&bytes)?)
    };
    wait_for_poke_test(pic, "orphaned active generation", || {
        let recovery = recovery_state()?;
        Ok(recovery.0 && env.scheduler_lane_state("poll")? == [false, true])
    })?;
    assert_eq!(env.state()?.observed_next_block, first + 512);
    pic.advance_time(Duration::from_secs(3_601));
    wait_for_poke_test(pic, "watchdog retires orphaned generation", || {
        let recovery = recovery_state()?;
        Ok(!recovery.0 && recovery.3)
    })?;
    pic.advance_time(Duration::from_secs(3_601));
    wait_for_poke_test(pic, "autonomous retry commits remaining blocks", || {
        Ok(env.state()?.observed_next_block == first + 1_024)
    })?;
    Ok(())
}

#[test]
#[ignore = "genuinely exhausts two minimum-size page callbacks with delayed autonomous retries"]
fn repeated_size_one_exhaustion_never_spins_or_advances_the_cursor() -> Result<()> {
    use std::time::Duration;
    let env = Env::new()?;
    let pic = &env.pic;
    let backend = env.event_horizon;
    env.price_once()?;
    env.poll()?;
    let first = env.state()?.observed_next_block;
    env.append_ledger_batch(DebugBatchKind::Irrelevant, 1)?;
    update::<_, ()>(pic, backend, "debug_set_legacy_recovery_limit", 1u64)?;
    pic.update_call(
        backend,
        Principal::anonymous(),
        "debug_exhaust_legacy_at",
        candid::encode_args((first, 1u64))?,
    )
    .map_err(|error| anyhow!("arm size-one exhaustion: {error:?}"))?;
    env.set_scheduler_liquid_cycles_override(Some(2_000_000_000_000))?;
    update::<_, ()>(pic, backend, "debug_start_schedulers", ())?;
    for failures in 1..=2 {
        wait_for_poke_test(pic, "size-one instruction exhaustion", || {
            Ok(env.public_logs()?.matches("IC0522").count() >= failures)
        })?;
        assert_eq!(env.state()?.observed_next_block, first);
        assert_eq!(env.scheduler_lane_state("poll")?, [false, true]);
        if failures == 1 {
            pic.advance_time(Duration::from_secs(3_601));
        }
    }
    update::<_, ()>(pic, backend, "debug_clear_legacy_exhaustion", ())?;
    pic.advance_time(Duration::from_secs(3_601));
    wait_for_poke_test(pic, "size-one recovery after fault removal", || {
        Ok(env.state()?.observed_next_block == first + 1)
    })?;
    Ok(())
}

#[test]
#[ignore = "compares the exact deployed predecessor with a local production candidate Wasm"]
fn exact_predecessor_and_candidate_cycle_replay() -> Result<()> {
    #[derive(CandidType)]
    struct BenchmarkInit {
        observed_ledger: Principal,
        sns_root: Option<Principal>,
        surplus_canister: Option<Principal>,
        icp_admission_notifier: Option<Principal>,
        allowed_poke_callers: Option<Vec<Principal>>,
    }
    let predecessor = std::fs::read(std::env::var("EH_PREDECESSOR_BACKEND_WASM")?)?;
    assert_eq!(
        format!("{:x}", Sha256::digest(&predecessor)),
        "8514fd7d1612c367f77398fbab167e40e043e2cc02b01ce4d91af932171485d0"
    );
    let candidate = std::fs::read(std::env::var("EH_CANDIDATE_BACKEND_WASM")?)?;
    let debug = wasm(&EVENT_HORIZON_WASM, "event-horizon", Some("debug_api"))?;
    println!("case,implementation,ledger_blocks,net_cycles,subnet_updates,stable_bytes_before,stable_bytes_after");
    for blocks in [0u64, 1, 234, 500, 1_100] {
        if std::env::var("EH_RECOVERY_REPLAY_CASE")
            .ok()
            .is_some_and(|selected| selected != blocks.to_string())
        {
            continue;
        }
        let env = Env::with_anchors(debug.clone(), 200_000_000_000_000, false, false, false, true)?;
        let pic = &env.pic;
        let caller = Principal::from_slice(&[77, 1]);
        let create = || {
            pic.create_canister_with_params(
                None,
                CreateCanisterParams {
                    cycles: Some(4_000_000_000_000),
                    settings: Some(pocket_ic::CanisterSettings {
                        freezing_threshold: Some(0u8.into()),
                        ..Default::default()
                    }),
                    placement: None,
                },
            )
            .map_err(|error| anyhow!("create benchmark backend: {error:?}"))
        };
        let ids = [create()?, create()?];
        for (id, wasm) in ids.into_iter().zip([&predecessor, &candidate]) {
            pic.install_canister(
                id,
                wasm.clone(),
                encode_one(BenchmarkInit {
                    observed_ledger: env.ledger,
                    sns_root: None,
                    surplus_canister: None,
                    icp_admission_notifier: None,
                    allowed_poke_callers: Some(vec![caller]),
                })?,
                None,
            );
        }
        for _ in 0..30 {
            pic.tick();
        }
        env.append_ledger_batch(DebugBatchKind::Irrelevant, blocks)?;
        let mut demo_blocks = Vec::new();
        if blocks > 0 {
            for id in ids {
                demo_blocks.push(env.append(
                    account_id(Principal::from_slice(&[91, 1]), [0; 32]),
                    account_id(id, [0; 32]),
                    1,
                    None,
                )?);
            }
        }
        for (index, id) in ids.into_iter().enumerate() {
            let before = pic.cycle_balance(id);
            let subnet = pic.get_subnet(id).context("benchmark subnet")?;
            let updates_before = pic
                .get_subnet_metrics(subnet)
                .context("benchmark subnet metrics before")?
                .update_transactions_total;
            let stable_before = pic
                .canister_status(id, None)
                .map_err(|error| anyhow!("status before: {error:?}"))?
                .memory_metrics
                .stable_memory_size;
            pic.update_call(id, caller, "poke", candid::encode_args(())?)
                .map_err(|error| anyhow!("benchmark poke: {error:?}"))?;
            // Run the same bounded number of rounds for both modules. A demo
            // result can appear before the candidate's whole poll and
            // notification phase completes, so it is not a stop condition.
            for _ in 0..if blocks == 0 { 12 } else { 80 } {
                pic.tick();
            }
            if blocks > 0 {
                assert!(
                    query::<_, Option<candid::Reserved>>(
                        pic,
                        id,
                        "get_demo_result",
                        demo_blocks[index],
                    )?
                    .is_some(),
                    "{} did not commit the final block in case {blocks}",
                    if index == 0 { "predecessor" } else { "candidate" }
                );
            }
            let stable_after = pic
                .canister_status(id, None)
                .map_err(|error| anyhow!("status after: {error:?}"))?
                .memory_metrics
                .stable_memory_size;
            let updates_after = pic
                .get_subnet_metrics(subnet)
                .context("benchmark subnet metrics after")?
                .update_transactions_total;
            println!(
                "{blocks},{},{},{},{},{},{}",
                if index == 0 { "predecessor" } else { "candidate" },
                blocks + u64::from(blocks > 0) * 2,
                before.saturating_sub(pic.cycle_balance(id)),
                updates_after.saturating_sub(updates_before),
                stable_before,
                stable_after,
            );
        }
    }
    Ok(())
}
