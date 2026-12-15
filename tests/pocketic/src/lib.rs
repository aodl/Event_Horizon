#![allow(dead_code)]
#[cfg(test)]
mod tests {
    use std::{
        path::{Path, PathBuf},
        process::Command,
        str::FromStr,
        sync::OnceLock,
    };

    use anyhow::{anyhow, bail, Context, Result};
    use candid::{decode_args, decode_one, encode_one, CandidType, Deserialize, Principal};
    use pocket_ic::{CreateCanisterParams, PocketIc, PocketIcBuilder};
    use sha2::{Digest, Sha224, Sha256};

    static LEDGER_WASM: OnceLock<Vec<u8>> = OnceLock::new();
    static ICRC3_LEDGER_WASM: OnceLock<Vec<u8>> = OnceLock::new();
    static HISTORIAN_WASM: OnceLock<Vec<u8>> = OnceLock::new();
    static CMC_WASM: OnceLock<Vec<u8>> = OnceLock::new();
    static SUBSCRIBER_WASM: OnceLock<Vec<u8>> = OnceLock::new();
    static INDEX_POKE_WASM: OnceLock<Vec<u8>> = OnceLock::new();
    static SNS_ROOT_WASM: OnceLock<Vec<u8>> = OnceLock::new();
    static EVENT_HORIZON_WASM: OnceLock<Vec<u8>> = OnceLock::new();
    static EVENT_HORIZON_PROD_WASM: OnceLock<Vec<u8>> = OnceLock::new();
    static FRONTEND_WASM: OnceLock<Vec<u8>> = OnceLock::new();
    const SURPLUS_TRANSFER_MEMO: u64 = u64::from_be_bytes(*b"SURPLUS1");
    const ICP_E8S: u64 = 100_000_000;
    const GLOBAL_BASE_E8S: u64 = 1_000 * ICP_E8S;
    // Success is driven by the observed subscriber condition, not by this number.
    // The ceiling only bounds a failed PocketIC run and leaves enough deterministic
    // rounds for the outbound one-way request and its callee execution.
    const MAX_ONE_WAY_CALLBACK_TICKS: usize = 20;

    fn workspace_root() -> Result<PathBuf> {
        for dir in Path::new(env!("CARGO_MANIFEST_DIR")).ancestors() {
            if dir.join("Cargo.toml").exists() && dir.join("SPEC.md").exists() {
                return Ok(dir.to_path_buf());
            }
        }
        bail!("workspace root not found")
    }

    fn wasm(cache: &OnceLock<Vec<u8>>, package: &str, features: Option<&str>) -> Result<Vec<u8>> {
        if package == "event-horizon" {
            let candidate = match features {
                None => std::env::var_os("EH_TEST_PRODUCTION_WASM"),
                Some("debug_api") => std::env::var_os("EH_TEST_BACKEND_WASM"),
                _ => None,
            };
            if let Some(path) = candidate {
                return std::fs::read(&path)
                    .with_context(|| format!("test backend {}", PathBuf::from(path).display()));
            }
        }
        if package == "mock-historian" && features == Some("interleaving_gate") {
            if let Some(path) = std::env::var_os("EH_TEST_HISTORIAN_GATE_WASM") {
                let bytes = std::fs::read(&path)
                    .with_context(|| format!("historian gate {}", PathBuf::from(path).display()));
                if let Ok(bytes) = &bytes {
                    let _ = cache.set(bytes.clone());
                }
                return bytes;
            }
        }
        // A test that requested the gate first must keep that exact variant
        // when its environment is subsequently installed with features=None.
        if features != Some("interleaving_gate") {
            if let Some(bytes) = cache.get() {
                return Ok(bytes.clone());
            }
        }
        if package.starts_with("mock-") && features != Some("interleaving_gate") {
            if let Some(directory) = std::env::var_os("EH_OPT_MOCK_DIR") {
                let path =
                    PathBuf::from(directory).join(format!("{}.wasm", package.replace('-', "_")));
                return std::fs::read(&path)
                    .with_context(|| format!("frozen fixture {}", path.display()));
            }
        }
        let root = workspace_root()?;
        let mut cmd = Command::new("cargo");
        cmd.args([
            "build",
            "--locked",
            "--target",
            "wasm32-unknown-unknown",
            "--release",
            "-p",
            package,
        ]);
        if let Some(features) = features {
            cmd.args(["--features", features]);
        }
        let status = cmd
            .current_dir(&root)
            .status()
            .with_context(|| format!("build {package}"))?;
        if !status.success() {
            bail!("wasm build failed for {package}")
        }
        let path = root.join(format!(
            "target/wasm32-unknown-unknown/release/{}.wasm",
            package.replace('-', "_")
        ));
        let bytes = std::fs::read(&path).with_context(|| format!("read {}", path.display()))?;
        let _ = cache.set(bytes.clone());
        Ok(bytes)
    }

    fn update<A: CandidType, R: for<'de> Deserialize<'de> + CandidType>(
        pic: &PocketIc,
        id: Principal,
        method: &str,
        arg: A,
    ) -> Result<R> {
        let bytes = pic
            .update_call(id, Principal::anonymous(), method, encode_one(arg)?)
            .map_err(|e| anyhow!("{method}: {e:?}"))?;
        Ok(decode_one(&bytes)?)
    }
    fn query<A: CandidType, R: for<'de> Deserialize<'de> + CandidType>(
        pic: &PocketIc,
        id: Principal,
        method: &str,
        arg: A,
    ) -> Result<R> {
        let bytes = pic
            .query_call(id, Principal::anonymous(), method, encode_one(arg)?)
            .map_err(|e| anyhow!("{method}: {e:?}"))?;
        Ok(decode_one(&bytes)?)
    }

    fn update_raw(pic: &PocketIc, id: Principal, method: &str, bytes: Vec<u8>) -> Result<Vec<u8>> {
        pic.update_call(id, Principal::anonymous(), method, bytes)
            .map_err(|error| anyhow!("{method}: {error:?}"))
    }

    fn legacy_account_id(owner: Principal, subaccount: [u8; 32]) -> Vec<u8> {
        let mut h = Sha224::new();
        h.update(b"\x0Aaccount-id");
        h.update(owner.as_slice());
        h.update(subaccount);
        let hash = h.finalize();
        let mut out = [0u8; 32];
        out[..4].copy_from_slice(&crc32fast::hash(&hash).to_be_bytes());
        out[4..].copy_from_slice(&hash);
        out.to_vec()
    }
    fn account_id(owner: Principal, subaccount: [u8; 32]) -> Account {
        Account {
            owner,
            subaccount: Some(subaccount.to_vec()),
        }
    }
    fn numbered(n: u64) -> [u8; 32] {
        let mut s = [0u8; 32];
        s[24..].copy_from_slice(&n.to_be_bytes());
        s
    }
    fn neuron_staking(controller: Principal, nonce: u64) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update([0x0c]);
        h.update(b"neuron-stake");
        h.update(controller.as_slice());
        h.update(nonce.to_be_bytes());
        h.finalize().into()
    }

    #[derive(CandidType, Deserialize)]
    struct DebugInitArgs {
        observed_ledger: Principal,
        icp_ledger: Principal,
        cmc_canister: Principal,
        historian_canister: Principal,
        faucet_canister: Principal,
        surplus_canister: Option<Principal>,
        sns_root: Option<Principal>,
    }
    #[derive(CandidType, Deserialize)]
    struct InitArgs {
        observed_ledger: Principal,
        sns_root: Option<Principal>,
        surplus_canister: Option<Principal>,
    }
    #[derive(CandidType)]
    struct DebugNotifierInitArgs {
        observed_ledger: Principal,
        icp_ledger: Principal,
        cmc_canister: Principal,
        historian_canister: Principal,
        faucet_canister: Principal,
        surplus_canister: Option<Principal>,
        sns_root: Option<Principal>,
        icp_admission_notifier: Option<Principal>,
    }

    #[derive(CandidType)]
    struct NotifierInitArgs {
        observed_ledger: Principal,
        sns_root: Option<Principal>,
        surplus_canister: Option<Principal>,
        icp_admission_notifier: Option<Principal>,
    }

    #[derive(CandidType, Deserialize)]
    struct SetRoute {
        destination_canister_id: Principal,
        memo: Vec<u8>,
        total_e8s: u64,
    }
    #[derive(CandidType, Deserialize)]
    struct Append {
        from: Account,
        to: Account,
        amount_e8s: u64,
        icrc1_memo: Option<Vec<u8>>,
    }
    #[derive(CandidType, Deserialize)]
    struct AppendNat {
        from: Account,
        to: Account,
        amount: candid::Nat,
        icrc1_memo: Option<Vec<u8>>,
    }
    #[derive(CandidType, Deserialize)]
    struct DebugProfile {
        symbol: String,
        decimals: u8,
        supports_2xfer: bool,
    }
    #[derive(CandidType, Deserialize)]
    struct DebugMintingAccount {
        account: Option<Account>,
    }
    #[derive(CandidType, Deserialize)]
    struct SnsCanisters {
        root: Option<Principal>,
        ledger: Option<Principal>,
        governance: Option<Principal>,
    }
    #[derive(CandidType, Deserialize)]
    struct DebugCapabilities {
        advertises_icrc1: bool,
        advertises_icrc3: bool,
        advertises_1xfer: bool,
    }
    #[derive(CandidType, Deserialize, Debug)]
    struct DebugState {
        admission_bootstrapped: bool,
        admission_next_block: u64,
        observed_bootstrapped: bool,
        observed_next_block: u64,
        polling_mode: PollingMode,
        subscriptions: u64,
        global_subscriptions: u64,
        cmc_state: String,
        surplus_policy: String,
        surplus_destination: Option<Principal>,
        pricing: Pricing,
    }
    #[derive(CandidType, Deserialize)]
    struct DebugCursorArgs {
        admission_bootstrapped: bool,
        admission_next_block: u64,
        observed_bootstrapped: bool,
        observed_next_block: u64,
    }
    #[derive(CandidType, Deserialize)]
    struct DebugSeedSubscribers {
        kind: String,
        start: u64,
        count: u64,
    }
    #[derive(Clone, Copy, CandidType, Deserialize)]
    enum DebugBatchKind {
        Specific,
        Irrelevant,
    }
    #[derive(CandidType, Deserialize)]
    struct DebugAppendBatch {
        kind: DebugBatchKind,
        start: u64,
        count: u64,
    }
    #[derive(CandidType, Deserialize)]
    struct DebugEmptyFirstOverride {
        requested_start: u64,
        first_block_index: u64,
    }
    #[derive(CandidType, Deserialize)]
    struct DebugIcrcDuplicateReply {
        requested_start: u64,
        conflicting: bool,
    }
    #[derive(CandidType, Deserialize, Debug, PartialEq)]
    struct InstanceInfo {
        observed_ledger: Principal,
        observed_profile: Option<ObservedProfile>,
        sns_root: Option<Principal>,
        icp_ledger: Principal,
        surplus_canister: Option<Principal>,
        icp_admission_notifier: Option<Principal>,
    }
    #[derive(CandidType, Deserialize, Debug, PartialEq)]
    struct ObservedProfile {
        symbol: String,
        decimals: u8,
        supports_icrc2_transfer_from: bool,
        neuron_governance: Option<Principal>,
    }
    #[derive(CandidType, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
    struct Price {
        account_icp: u64,
        range_icp: u64,
        global_icp: u64,
    }
    #[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
    struct Pricing {
        initialized: bool,
        current: Price,
        current_effective_at: u64,
        next: Option<Price>,
        next_effective_at: u64,
        next_freeze_at: u64,
        observed_floor_xdr_permyriad: u64,
        floor_observed_at: u64,
        latest_xdr_permyriad: u64,
        latest_observed_at: u64,
        next_carried_forward_due_to_stale_rate: bool,
    }
    #[derive(CandidType, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
    enum PollingMode {
        ReserveProtection,
        Economy,
        Standard,
        Fast,
        VeryFast,
        Continuous,
    }
    #[derive(CandidType, Deserialize, Debug)]
    struct Subscription {
        subscriber: Principal,
        target: WatchTarget,
        minimum_units: candid::Nat,
    }
    #[derive(CandidType, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
    enum WatchTarget {
        #[serde(rename = "subaccount")]
        Subaccount(u64),
        #[serde(rename = "neuron_nonce")]
        NeuronNonce(u64),
    }
    #[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
    struct PokeMatch {
        subject: Principal,
        target: WatchTarget,
        first_block_index: u64,
        max_amount: candid::Nat,
    }
    #[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
    struct PokeNotification {
        global_activity: bool,
        matches: Vec<PokeMatch>,
    }
    fn notification(env: &Env, id: Principal) -> Result<PokeNotification> {
        query(&env.pic, id, "debug_last_notification", ())
    }
    fn targets(matches: &[PokeMatch]) -> Vec<WatchTarget> {
        matches.iter().map(|value| value.target).collect()
    }
    #[derive(CandidType, Deserialize)]
    struct DebugSubscriptionArgs {
        subscriber: Principal,
        target: WatchTarget,
    }
    #[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
    struct Account {
        owner: Principal,
        subaccount: Option<Vec<u8>>,
    }
    #[derive(CandidType, Deserialize)]
    struct SetBalance {
        account: Account,
        e8s: u64,
    }
    #[derive(CandidType, Deserialize)]
    struct HttpRequest {
        method: String,
        url: String,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
        certificate_version: Option<u16>,
    }
    #[derive(CandidType, Deserialize)]
    struct HttpResponse {
        status_code: u16,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
        upgrade: Option<bool>,
    }
    #[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
    enum CmcBehavior {
        Ok,
        Refunded,
        Processing,
        TransactionTooOld,
        InvalidTransaction,
        Other,
    }
    #[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
    enum LegacyBehavior {
        Normal,
        DropResponseAfterAccept,
        BadFee,
        InsufficientFunds,
        TooOld,
        CreatedInFuture,
    }

    struct Env {
        pic: PocketIc,
        ledger: Principal,
        observed_ledger: Principal,
        historian: Principal,
        cmc: Principal,
        subscriber: Principal,
        subscriber_second: Principal,
        event_horizon: Principal,
        faucet: Principal,
        sns_root: Option<Principal>,
    }

    #[derive(Debug)]
    struct SubscriberObservation {
        pokes: u64,
        matches: Vec<PokeMatch>,
        global_activity: bool,
        last_caller: Option<Principal>,
    }

    #[derive(Debug)]
    struct SecondSubscriberObservation {
        pokes: u64,
        last_caller: Option<Principal>,
    }

    #[derive(CandidType)]
    struct ArchiveRoute {
        canister: Principal,
        method: String,
        intervals: Vec<(u64, u64)>,
    }

    impl ArchiveRoute {
        fn new(canister: Principal, method: &str, intervals: Vec<(u64, u64)>) -> Self {
            Self {
                canister,
                method: method.into(),
                intervals,
            }
        }
    }

    impl Env {
        fn new() -> Result<Self> {
            let env = Self::new_unpriced()?;
            env.price_once()?;
            Ok(env)
        }
        fn new_unpriced() -> Result<Self> {
            Self::new_unpriced_with_cycles(200_000_000_000_000)
        }
        fn new_unpriced_with_cycles(event_horizon_cycles: u128) -> Result<Self> {
            Self::with_event_horizon_wasm(
                wasm(&EVENT_HORIZON_WASM, "event-horizon", Some("debug_api"))?,
                event_horizon_cycles,
            )
        }
        fn new_disabled() -> Result<Self> {
            Self::with_event_horizon_wasm_and_surplus(
                wasm(&EVENT_HORIZON_WASM, "event-horizon", Some("debug_api"))?,
                200_000_000_000_000,
                false,
            )
        }
        fn new_two_ledgers() -> Result<Self> {
            let env = Self::with_event_horizon_wasm_and_surplus_mode(
                wasm(&EVENT_HORIZON_WASM, "event-horizon", Some("debug_api"))?,
                200_000_000_000_000,
                true,
                true,
                false,
            )?;
            env.price_once()?;
            Ok(env)
        }
        fn new_two_ledgers_for_capacity() -> Result<Self> {
            let env = Self::with_event_horizon_wasm_and_surplus_mode(
                wasm(&EVENT_HORIZON_WASM, "event-horizon", Some("debug_api"))?,
                2_000_000_000_000_000,
                true,
                true,
                false,
            )?;
            env.price_once()?;
            Ok(env)
        }
        fn new_sns() -> Result<Self> {
            let env = Self::new_sns_unpriced()?;
            env.price_once()?;
            Ok(env)
        }
        fn new_sns_unpriced() -> Result<Self> {
            Self::with_event_horizon_wasm_and_surplus_mode(
                wasm(&EVENT_HORIZON_WASM, "event-horizon", Some("debug_api"))?,
                200_000_000_000_000,
                true,
                true,
                true,
            )
        }
        fn with_event_horizon_wasm(
            event_horizon_wasm: Vec<u8>,
            event_horizon_cycles: u128,
        ) -> Result<Self> {
            Self::with_event_horizon_wasm_and_surplus(
                event_horizon_wasm,
                event_horizon_cycles,
                true,
            )
        }
        fn with_event_horizon_wasm_and_surplus(
            event_horizon_wasm: Vec<u8>,
            event_horizon_cycles: u128,
            surplus_enabled: bool,
        ) -> Result<Self> {
            Self::with_event_horizon_wasm_and_surplus_mode(
                event_horizon_wasm,
                event_horizon_cycles,
                surplus_enabled,
                false,
                false,
            )
        }
        fn with_event_horizon_wasm_and_surplus_mode(
            event_horizon_wasm: Vec<u8>,
            event_horizon_cycles: u128,
            surplus_enabled: bool,
            separate_observed: bool,
            sns: bool,
        ) -> Result<Self> {
            Self::with_anchors(
                event_horizon_wasm,
                event_horizon_cycles,
                surplus_enabled,
                separate_observed,
                sns,
                false,
            )
        }
        fn with_anchors(
            event_horizon_wasm: Vec<u8>,
            event_horizon_cycles: u128,
            surplus_enabled: bool,
            separate_observed: bool,
            sns: bool,
            fixed: bool,
        ) -> Result<Self> {
            Self::with_anchors_at(
                event_horizon_wasm,
                event_horizon_cycles,
                surplus_enabled,
                separate_observed,
                sns,
                fixed,
                None,
            )
        }
        fn with_anchors_at(
            event_horizon_wasm: Vec<u8>,
            event_horizon_cycles: u128,
            surplus_enabled: bool,
            separate_observed: bool,
            sns: bool,
            fixed: bool,
            initial_time: Option<pocket_ic::Time>,
        ) -> Result<Self> {
            // Compile fixtures before starting the server: a cold/rebuilt Wasm
            // can exceed PocketIC's idle TTL, independently of IC execution.
            // Warm both ledgers before a mixed-architecture test creates any instance.
            for (cache, package) in [
                (&LEDGER_WASM, "mock-icp-ledger"),
                (&ICRC3_LEDGER_WASM, "mock-icrc3-ledger"),
                (&HISTORIAN_WASM, "mock-historian"),
                (&CMC_WASM, "mock-cmc"),
                (&SUBSCRIBER_WASM, "mock-subscriber"),
            ] {
                wasm(cache, package, None)?;
            }
            if sns {
                wasm(&SNS_ROOT_WASM, "mock-sns-root", None)?;
            }
            let builder = PocketIcBuilder::new().with_application_subnet();
            let builder = if fixed {
                builder.with_nns_subnet().with_initial_time(
                    pocket_ic::Time::from_nanos_since_unix_epoch(1_700_000_000_000_000_000),
                )
            } else {
                builder
            };
            let builder = if let Some(time) = initial_time {
                builder.with_initial_time(time)
            } else {
                builder
            };
            let pic = builder.build();
            let fixed_canister = |text: &str| -> Result<Principal> {
                pic.create_canister_with_id(None, None, Principal::from_text(text)?)
                    .map_err(|e| anyhow!(e))
            };
            let ledger = if fixed {
                fixed_canister("ryjl3-tyaaa-aaaaa-aaaba-cai")?
            } else {
                pic.create_canister()
            };
            let observed_ledger = if separate_observed {
                pic.create_canister()
            } else {
                ledger
            };
            let historian = if fixed {
                fixed_canister("j5gs6-uiaaa-aaaar-qb5cq-cai")?
            } else {
                pic.create_canister()
            };
            let cmc = if fixed {
                fixed_canister("rkp4c-7iaaa-aaaaa-aaaca-cai")?
            } else {
                pic.create_canister()
            };
            let subscriber = pic.create_canister();
            let subscriber_second = pic.create_canister();
            let sns_root = sns.then(|| pic.create_canister());
            let event_horizon = pic
                .create_canister_with_params(
                    None,
                    CreateCanisterParams {
                        cycles: Some(event_horizon_cycles),
                        settings: fixed.then(|| pocket_ic::CanisterSettings {
                            freezing_threshold: Some(0u8.into()),
                            ..Default::default()
                        }),
                        placement: None,
                    },
                )
                .map_err(|error| anyhow!("create Event Horizon canister: {error}"))?;
            for id in [
                ledger,
                observed_ledger,
                historian,
                cmc,
                subscriber,
                subscriber_second,
            ]
            .into_iter()
            .chain(sns_root)
            {
                pic.add_cycles(id, 200_000_000_000_000);
            }
            if let Some(root) = sns_root {
                pic.install_canister(
                    root,
                    wasm(&SNS_ROOT_WASM, "mock-sns-root", None)?,
                    encode_one(SnsCanisters {
                        root: Some(root),
                        ledger: Some(observed_ledger),
                        governance: Some(cmc),
                    })?,
                    None,
                );
            }
            pic.install_canister(
                ledger,
                wasm(&LEDGER_WASM, "mock-icp-ledger", None)?,
                vec![],
                None,
            );
            if separate_observed {
                pic.install_canister(
                    observed_ledger,
                    wasm(&ICRC3_LEDGER_WASM, "mock-icrc3-ledger", None)?,
                    vec![],
                    None,
                );
                update::<_, ()>(
                    &pic,
                    observed_ledger,
                    "debug_set_profile",
                    DebugProfile {
                        symbol: "IO".into(),
                        decimals: 8,
                        supports_2xfer: true,
                    },
                )?;
                if sns {
                    update::<_, ()>(
                        &pic,
                        observed_ledger,
                        "debug_set_minting_account",
                        DebugMintingAccount {
                            account: Some(account_id(cmc, [0; 32])),
                        },
                    )?;
                }
            }
            pic.install_canister(
                historian,
                wasm(&HISTORIAN_WASM, "mock-historian", None)?,
                vec![],
                None,
            );
            pic.install_canister(cmc, wasm(&CMC_WASM, "mock-cmc", None)?, vec![], None);
            pic.install_canister(
                subscriber,
                wasm(&SUBSCRIBER_WASM, "mock-subscriber", None)?,
                vec![],
                None,
            );
            pic.install_canister(
                subscriber_second,
                wasm(&SUBSCRIBER_WASM, "mock-subscriber", None)?,
                vec![],
                None,
            );
            let faucet = if fixed {
                Principal::from_text("acjuz-liaaa-aaaar-qb4qq-cai")?
            } else {
                Principal::from_slice(&[42])
            };
            pic.install_canister(
                event_horizon,
                event_horizon_wasm,
                encode_one(DebugInitArgs {
                    observed_ledger,
                    icp_ledger: ledger,
                    cmc_canister: cmc,
                    historian_canister: historian,
                    faucet_canister: faucet,
                    surplus_canister: surplus_enabled.then_some(subscriber),
                    sns_root,
                })?,
                None,
            );
            Ok(Self {
                pic,
                ledger,
                observed_ledger,
                historian,
                cmc,
                subscriber,
                subscriber_second,
                event_horizon,
                faucet,
                sns_root,
            })
        }
        fn install_debug_reader(
            &self,
            observed_ledger: Principal,
            notifier: Option<Principal>,
        ) -> Result<Principal> {
            let id = self.pic.create_canister();
            self.pic.add_cycles(id, 200_000_000_000_000);
            self.pic.install_canister(
                id,
                wasm(&EVENT_HORIZON_WASM, "event-horizon", Some("debug_api"))?,
                encode_one(DebugNotifierInitArgs {
                    observed_ledger,
                    icp_ledger: self.ledger,
                    cmc_canister: self.cmc,
                    historian_canister: self.historian,
                    faucet_canister: self.faucet,
                    surplus_canister: None,
                    sns_root: None,
                    icp_admission_notifier: notifier,
                })?,
                None,
            );
            update::<_, ()>(&self.pic, id, "debug_pricing_once", ())?;
            Ok(id)
        }

        fn archive(&self, ledger: Principal, end: u64) -> Result<Principal> {
            let archive = self.pic.create_canister();
            self.pic.add_cycles(archive, 2_000_000_000_000);
            let generic = ledger != self.ledger;
            let (cache, package) = if generic {
                (&ICRC3_LEDGER_WASM, "mock-icrc3-ledger")
            } else {
                (&LEDGER_WASM, "mock-icp-ledger")
            };
            self.pic
                .install_canister(archive, wasm(cache, package, None)?, vec![], None);
            update::<_, ()>(&self.pic, ledger, "debug_copy_to_archive", (archive, end))?;
            Ok(archive)
        }

        fn set_archive_routes(&self, source: Principal, routes: Vec<ArchiveRoute>) -> Result<()> {
            update(&self.pic, source, "debug_set_archive_routes", routes)
        }

        fn poll(&self) -> Result<()> {
            update::<_, ()>(&self.pic, self.event_horizon, "debug_poll_once", ())
        }
        fn subscriber_observation(&self) -> Result<SubscriberObservation> {
            Ok(SubscriberObservation {
                pokes: query(&self.pic, self.subscriber, "debug_pokes", ())?,
                matches: query(&self.pic, self.subscriber, "debug_last_matches", ())?,
                global_activity: notification(self, self.subscriber)?.global_activity,
                last_caller: query(&self.pic, self.subscriber, "debug_last_caller", ())?,
            })
        }
        fn second_subscriber_observation(&self) -> Result<SecondSubscriberObservation> {
            Ok(SecondSubscriberObservation {
                pokes: query(&self.pic, self.subscriber_second, "debug_pokes", ())?,
                last_caller: query(&self.pic, self.subscriber_second, "debug_last_caller", ())?,
            })
        }
        fn wait_for_subscriber<F>(
            &self,
            expected: &str,
            mut ready: F,
        ) -> Result<SubscriberObservation>
        where
            F: FnMut(&SubscriberObservation) -> bool,
        {
            let started = std::time::Instant::now();
            let mut last = self.subscriber_observation()?;
            for ticks in 0..=MAX_ONE_WAY_CALLBACK_TICKS {
                if ready(&last) {
                    return Ok(last);
                }
                if ticks == MAX_ONE_WAY_CALLBACK_TICKS {
                    break;
                }
                self.pic.tick();
                last = self.subscriber_observation()?;
            }
            bail!(
                "one-way subscriber callback did not reach expected condition `{expected}`; \
                 subscriber principal: {} type: PokeNotification; \
                 ticks consumed: {MAX_ONE_WAY_CALLBACK_TICKS}; wall time consumed: {:?}; \
                 last observed subscriber state: {last:?}; Event Horizon state: {:?}",
                self.subscriber,
                started.elapsed(),
                self.state()
            )
        }
        fn wait_for_second_pokes(&self, expected: u64) -> Result<SecondSubscriberObservation> {
            self.wait_for_wakeup_pokes(self.subscriber_second, expected)
        }
        // Counter/caller observations also support receivers that discard payloads,
        // without querying large records under a query's lower instruction budget.
        fn wait_for_wakeup_pokes(
            &self,
            subscriber: Principal,
            expected: u64,
        ) -> Result<SecondSubscriberObservation> {
            let observe = || -> Result<SecondSubscriberObservation> {
                Ok(SecondSubscriberObservation {
                    pokes: query(&self.pic, subscriber, "debug_pokes", ())?,
                    last_caller: query(&self.pic, subscriber, "debug_last_caller", ())?,
                })
            };
            let started = std::time::Instant::now();
            let mut last = observe()?;
            for ticks in 0..=MAX_ONE_WAY_CALLBACK_TICKS {
                if last.pokes == expected {
                    return Ok(last);
                }
                if ticks == MAX_ONE_WAY_CALLBACK_TICKS {
                    break;
                }
                self.pic.tick();
                last = observe()?;
            }
            bail!(
                "one-way callback to {subscriber} did not reach count {expected}; \
                 ticks consumed: {MAX_ONE_WAY_CALLBACK_TICKS}; elapsed: {:?}; \
                 receiver: {last:?}; Event Horizon state: {:?}",
                started.elapsed(),
                self.state()
            )
        }
        fn wait_for_pokes(&self, expected: u64) -> Result<SubscriberObservation> {
            self.wait_for_subscriber(&format!("debug_pokes == {expected}"), |observed| {
                observed.pokes == expected
            })
        }
        fn wait_for_matches(&self, expected: &[PokeMatch]) -> Result<SubscriberObservation> {
            self.wait_for_subscriber(&format!("debug_last_matches == {expected:?}"), |observed| {
                observed.matches == expected
            })
        }
        fn set_abort_after_staged_admission(&self, enabled: bool) -> Result<()> {
            update(
                &self.pic,
                self.event_horizon,
                "debug_set_abort_after_staged_admission",
                enabled,
            )
        }
        fn fund(&self) -> Result<()> {
            update::<_, ()>(&self.pic, self.event_horizon, "debug_funding_once", ())
        }
        fn price_once(&self) -> Result<()> {
            update::<_, ()>(&self.pic, self.event_horizon, "debug_pricing_once", ())
        }
        fn pricing(&self) -> Result<Pricing> {
            query(&self.pic, self.event_horizon, "get_pricing", ())
        }
        fn append(
            &self,
            from: Account,
            to: Account,
            amount: u64,
            memo: Option<Vec<u8>>,
        ) -> Result<u64> {
            update(
                &self.pic,
                self.ledger,
                "debug_append_transfer",
                Append {
                    from,
                    to,
                    amount_e8s: amount,
                    icrc1_memo: memo,
                },
            )
        }
        fn append_observed(
            &self,
            from: Account,
            to: Account,
            amount: u64,
            memo: Option<Vec<u8>>,
        ) -> Result<u64> {
            update(
                &self.pic,
                self.observed_ledger,
                "debug_append_transfer",
                Append {
                    from,
                    to,
                    amount_e8s: amount,
                    icrc1_memo: memo,
                },
            )
        }
        fn append_observed_transfer_from(
            &self,
            from: Account,
            to: Account,
            amount: u64,
        ) -> Result<u64> {
            update(
                &self.pic,
                self.observed_ledger,
                "debug_append_transfer_from",
                Append {
                    from,
                    to,
                    amount_e8s: amount,
                    icrc1_memo: None,
                },
            )
        }
        fn append_observed_nat(
            &self,
            from: Account,
            to: Account,
            amount: candid::Nat,
        ) -> Result<u64> {
            update(
                &self.pic,
                self.observed_ledger,
                "debug_append_nat_transfer",
                AppendNat {
                    from,
                    to,
                    amount,
                    icrc1_memo: None,
                },
            )
        }
        fn append_legacy_other(&self, kind: &str) -> Result<u64> {
            update(
                &self.pic,
                self.ledger,
                "debug_append_legacy_other",
                kind.to_string(),
            )
        }
        fn state(&self) -> Result<DebugState> {
            query(&self.pic, self.event_horizon, "debug_state", ())
        }
        fn set_balance(&self, e8s: u64) -> Result<()> {
            update(
                &self.pic,
                self.ledger,
                "debug_set_balance",
                SetBalance {
                    account: Account {
                        owner: self.event_horizon,
                        subaccount: None,
                    },
                    e8s,
                },
            )
        }
        fn raw_balance(&self) -> Result<u64> {
            let value: candid::Nat = query(
                &self.pic,
                self.ledger,
                "icrc1_balance_of",
                Account {
                    owner: self.event_horizon,
                    subaccount: None,
                },
            )?;
            u64::try_from(value.0).map_err(|_| anyhow!("raw ICP balance does not fit u64"))
        }
        fn set_surplus_level(&self, level: u8) -> Result<()> {
            update(
                &self.pic,
                self.event_horizon,
                "debug_set_surplus_level",
                level,
            )
        }
        fn set_surplus_canister(&self, destination: Option<Principal>) -> Result<()> {
            update(
                &self.pic,
                self.event_horizon,
                "debug_set_surplus_canister",
                destination,
            )
        }
        fn set_liquid_cycles_override(&self, value: Option<u128>) -> Result<()> {
            update(
                &self.pic,
                self.event_horizon,
                "debug_set_liquid_cycles_override",
                value,
            )
        }
        fn arm_scheduler_trap(&self, lane: &str) -> Result<()> {
            update(
                &self.pic,
                self.event_horizon,
                "debug_arm_scheduler_trap",
                lane.to_string(),
            )
        }
        fn set_scheduler_liquid_cycles_override(&self, value: Option<u128>) -> Result<()> {
            update(
                &self.pic,
                self.event_horizon,
                "debug_set_scheduler_liquid_cycles_override",
                value,
            )
        }
        fn scheduler_lane_state(&self, lane: &str) -> Result<Vec<bool>> {
            query(
                &self.pic,
                self.event_horizon,
                "debug_scheduler_lane_state",
                lane.to_string(),
            )
        }
        fn arm_scheduler_overlap(&self, lane: &str) -> Result<()> {
            update(
                &self.pic,
                self.event_horizon,
                "debug_arm_scheduler_overlap",
                lane.to_string(),
            )
        }
        fn scheduler_lane_counts(&self, lane: &str) -> Result<Vec<u64>> {
            query(
                &self.pic,
                self.event_horizon,
                "debug_scheduler_lane_counts",
                lane.to_string(),
            )
        }
        fn seed_subscribers(&self, kind: &str, total: u64) -> Result<()> {
            for start in (0..total).step_by(128) {
                update::<_, ()>(
                    &self.pic,
                    self.event_horizon,
                    "debug_seed_subscribers",
                    DebugSeedSubscribers {
                        kind: kind.to_string(),
                        start,
                        count: (total - start).min(128),
                    },
                )?;
            }
            Ok(())
        }
        fn append_observed_batch(&self, kind: DebugBatchKind, total: u64) -> Result<()> {
            for start in (0..total).step_by(128) {
                update::<_, u64>(
                    &self.pic,
                    self.observed_ledger,
                    "debug_append_batch",
                    DebugAppendBatch {
                        kind,
                        start,
                        count: (total - start).min(128),
                    },
                )?;
            }
            Ok(())
        }
        fn append_ledger_batch(&self, kind: DebugBatchKind, total: u64) -> Result<()> {
            for start in (0..total).step_by(128) {
                update::<_, u64>(
                    &self.pic,
                    self.ledger,
                    "debug_append_batch",
                    DebugAppendBatch {
                        kind,
                        start,
                        count: (total - start).min(128),
                    },
                )?;
            }
            Ok(())
        }
        fn set_empty_first_overrides(&self, values: Vec<DebugEmptyFirstOverride>) -> Result<()> {
            update(
                &self.pic,
                self.ledger,
                "debug_set_empty_first_overrides",
                values,
            )
        }
        fn set_legacy_reject_starts(&self, values: Vec<u64>) -> Result<()> {
            update(
                &self.pic,
                self.ledger,
                "debug_set_query_blocks_reject_starts",
                values,
            )
        }
        fn poke_counts(&self) -> Result<Vec<u64>> {
            query(&self.pic, self.event_horizon, "debug_poke_counts", ())
        }
        fn accepted_with_memo(&self, memo: u64) -> Result<u64> {
            query(
                &self.pic,
                self.ledger,
                "debug_accepted_legacy_transfers_with_memo",
                memo,
            )
        }
        fn accepted_destinations_with_memo(&self, memo: u64) -> Result<Vec<Vec<u8>>> {
            query(
                &self.pic,
                self.ledger,
                "debug_accepted_legacy_destinations_with_memo",
                memo,
            )
        }
        fn set_route(&self, memo: Vec<u8>, total: u64) -> Result<()> {
            update(
                &self.pic,
                self.historian,
                "debug_set_route",
                SetRoute {
                    destination_canister_id: self.event_horizon,
                    memo,
                    total_e8s: total,
                },
            )
        }
        fn subscription(&self, subaccount: u64) -> Result<Option<Subscription>> {
            self.subscription_for(self.subscriber, subaccount)
        }
        fn subscription_for(
            &self,
            subscriber: Principal,
            subaccount: u64,
        ) -> Result<Option<Subscription>> {
            query(
                &self.pic,
                self.event_horizon,
                "debug_subscription",
                DebugSubscriptionArgs {
                    subscriber,
                    target: WatchTarget::Subaccount(subaccount),
                },
            )
        }
        fn target_subscription(&self, target: WatchTarget) -> Result<Option<Subscription>> {
            query(
                &self.pic,
                self.event_horizon,
                "debug_subscription",
                DebugSubscriptionArgs {
                    subscriber: self.subscriber,
                    target,
                },
            )
        }
        fn global_subscription(&self) -> Result<bool> {
            self.global_subscription_for(self.subscriber)
        }
        fn global_subscription_for(&self, subscriber: Principal) -> Result<bool> {
            query(
                &self.pic,
                self.event_horizon,
                "debug_global_subscription",
                subscriber,
            )
        }
        fn set_observed_profile_available(&self, value: bool) -> Result<()> {
            update(
                &self.pic,
                self.observed_ledger,
                "debug_set_profile_available",
                value,
            )
        }
        fn set_observed_capabilities(&self, value: DebugCapabilities) -> Result<()> {
            update(
                &self.pic,
                self.observed_ledger,
                "debug_set_capabilities",
                value,
            )
        }
        fn set_observed_profile(&self, value: DebugProfile) -> Result<()> {
            update(&self.pic, self.observed_ledger, "debug_set_profile", value)
        }
        fn set_cursors(&self, args: DebugCursorArgs) -> Result<()> {
            update(&self.pic, self.event_horizon, "debug_set_cursors", args)
        }
        fn admit_global(&self, total: u64) -> Result<Vec<u8>> {
            self.admit_global_for(self.subscriber, total)
        }
        fn admit_global_for(&self, subscriber: Principal, total: u64) -> Result<Vec<u8>> {
            let memo = self.append_global_admission_for(subscriber, total)?;
            self.poll()?;
            Ok(memo)
        }
        fn append_global_admission(&self, total: u64) -> Result<Vec<u8>> {
            self.append_global_admission_for(self.subscriber, total)
        }
        fn append_global_admission_for(
            &self,
            subscriber: Principal,
            total: u64,
        ) -> Result<Vec<u8>> {
            let memo = subscriber.to_text().replace('-', "").into_bytes();
            self.set_route(memo.clone(), total)?;
            self.append(
                account_id(self.faucet, [0; 32]),
                account_id(self.event_horizon, [0; 32]),
                1,
                Some(memo.clone()),
            )?;
            Ok(memo)
        }
        fn admit(&self, subaccount: u64, threshold: Option<&str>, total: u64) -> Result<Vec<u8>> {
            self.admit_for(self.subscriber, subaccount, threshold, total)
        }
        fn admit_for(
            &self,
            subscriber: Principal,
            subaccount: u64,
            threshold: Option<&str>,
            total: u64,
        ) -> Result<Vec<u8>> {
            let memo =
                self.append_account_admission_for(subscriber, subaccount, threshold, total)?;
            self.poll()?;
            Ok(memo)
        }
        fn admit_neuron(&self, nonce: u64, total: u64) -> Result<Vec<u8>> {
            let compact = self.subscriber.to_text().replace('-', "");
            let memo = format!("{compact}.n{nonce}").into_bytes();
            self.set_route(memo.clone(), total)?;
            self.append(
                account_id(self.faucet, [0; 32]),
                account_id(self.event_horizon, [0; 32]),
                10_000_000,
                Some(memo.clone()),
            )?;
            self.poll()?;
            Ok(memo)
        }
        fn admit_neuron_range(&self, start: u64, end: u64, total: u64) -> Result<Vec<u8>> {
            let compact = self.subscriber.to_text().replace('-', "");
            let memo = format!("{compact}.n{start}-{end}").into_bytes();
            self.set_route(memo.clone(), total)?;
            self.append(
                account_id(self.faucet, [0; 32]),
                account_id(self.event_horizon, [0; 32]),
                10_000_000,
                Some(memo.clone()),
            )?;
            self.poll()?;
            Ok(memo)
        }
        fn set_sns_canisters(&self, value: SnsCanisters) -> Result<()> {
            update(
                &self.pic,
                self.sns_root.expect("SNS Root"),
                "debug_set_canisters",
                value,
            )
        }
        fn set_sns_unavailable(&self, value: bool) -> Result<()> {
            update(
                &self.pic,
                self.sns_root.expect("SNS Root"),
                "debug_set_unavailable",
                value,
            )
        }
        fn set_minting_account(&self, account: Option<Account>) -> Result<()> {
            update(
                &self.pic,
                self.observed_ledger,
                "debug_set_minting_account",
                DebugMintingAccount { account },
            )
        }
        fn public_logs(&self) -> Result<String> {
            Ok(self
                .pic
                .fetch_canister_logs(self.event_horizon, Principal::anonymous())
                .map_err(|error| anyhow!("fetch canister logs: {error:?}"))?
                .into_iter()
                .map(|record| String::from_utf8_lossy(&record.content).into_owned())
                .collect::<Vec<_>>()
                .join("\n"))
        }
        fn append_account_admission(
            &self,
            subaccount: u64,
            threshold: Option<&str>,
            total: u64,
        ) -> Result<Vec<u8>> {
            self.append_account_admission_for(self.subscriber, subaccount, threshold, total)
        }
        fn append_account_admission_for(
            &self,
            subscriber: Principal,
            subaccount: u64,
            threshold: Option<&str>,
            total: u64,
        ) -> Result<Vec<u8>> {
            let compact = subscriber.to_text().replace('-', "");
            let memo = match threshold {
                Some(v) => format!("{compact}.{subaccount}:{v}"),
                None => format!("{compact}.{subaccount}"),
            }
            .into_bytes();
            self.set_route(memo.clone(), total)?;
            self.append(
                account_id(self.faucet, [0; 32]),
                account_id(self.event_horizon, [0; 32]),
                10_000_000,
                Some(memo.clone()),
            )?;
            Ok(memo)
        }
        fn admit_range(
            &self,
            start: u64,
            end: u64,
            threshold: Option<&str>,
            total: u64,
        ) -> Result<Vec<u8>> {
            let compact = self.subscriber.to_text().replace('-', "");
            let memo = match threshold {
                Some(value) => format!("{compact}.{start}-{end}:{value}"),
                None => format!("{compact}.{start}-{end}"),
            }
            .into_bytes();
            self.set_route(memo.clone(), total)?;
            self.append(
                account_id(self.faucet, [0; 32]),
                account_id(self.event_horizon, [0; 32]),
                10_000_000,
                Some(memo.clone()),
            )?;
            self.poll()?;
            Ok(memo)
        }
        fn upgrade_with_debug_wasm(&self, bytes: Vec<u8>) -> Result<()> {
            // Install-code rate limiting is part of replica behavior; advance beyond the
            // short initial-install window before exercising the upgrade path.
            self.pic.advance_time(std::time::Duration::from_secs(300));
            self.pic.tick();
            let controller = self
                .pic
                .get_controllers(self.event_horizon)
                .first()
                .copied()
                .ok_or_else(|| anyhow!("no controller"))?;
            self.pic
                .upgrade_canister(self.event_horizon, bytes, encode_one(())?, Some(controller))
                .map_err(|e| anyhow!("upgrade event horizon: {e:?}"))?;
            Ok(())
        }
        fn upgrade_same_debug_wasm(&self) -> Result<()> {
            self.upgrade_with_debug_wasm(wasm(
                &EVENT_HORIZON_WASM,
                "event-horizon",
                Some("debug_api"),
            )?)
        }
        fn reinstall_with_debug_wasm(&self, bytes: Vec<u8>) -> Result<()> {
            self.pic.advance_time(std::time::Duration::from_secs(300));
            self.pic.tick();
            let controller = self
                .pic
                .get_controllers(self.event_horizon)
                .first()
                .copied()
                .ok_or_else(|| anyhow!("no controller"))?;
            self.pic
                .reinstall_canister(
                    self.event_horizon,
                    bytes,
                    encode_one(DebugInitArgs {
                        observed_ledger: self.observed_ledger,
                        icp_ledger: self.ledger,
                        cmc_canister: self.cmc,
                        historian_canister: self.historian,
                        faucet_canister: self.faucet,
                        surplus_canister: Some(self.subscriber),
                        sns_root: self.sns_root,
                    })?,
                    Some(controller),
                )
                .map_err(|e| anyhow!("reinstall event horizon: {e:?}"))?;
            Ok(())
        }
    }

    #[derive(Clone, Debug, CandidType, Deserialize)]
    struct CanisterAlias {
        alias: String,
        canister_id: Principal,
    }
    #[derive(Clone, Debug, CandidType, Deserialize)]
    struct AliasFixture {
        items: Vec<CanisterAlias>,
        mode: String,
        page_size: Option<u32>,
    }
    #[derive(Clone, Debug, CandidType, Deserialize)]
    struct AliasMetadata {
        revision: Option<Vec<u8>>,
        last_success: Option<u64>,
        last_attempt: Option<u64>,
    }
    #[derive(Clone, Debug, CandidType, Deserialize)]
    struct SubscriptionPreview {
        subscriber: Principal,
        subject: Option<Principal>,
        scope: PreviewScope,
        start: Option<u64>,
        end: Option<u64>,
        target_count: u32,
        minimum_units: Option<candid::Nat>,
        alias_revision: Option<Vec<u8>>,
        aliases_refreshed_at: Option<u64>,
    }
    #[derive(Clone, Debug, CandidType, Deserialize)]
    enum PreviewScope {
        #[serde(rename = "global")]
        Global,
        #[serde(rename = "subaccount")]
        Subaccount,
        #[serde(rename = "neuron_nonce")]
        NeuronNonce,
    }
    fn subject_receiver(env: &Env, id: Principal) -> Result<()> {
        env.pic
            .reinstall_canister(
                id,
                wasm(&SUBSCRIBER_WASM, "mock-subscriber", None)?,
                vec![],
                None,
            )
            .map_err(|e| anyhow!("{e:?}"))?;
        Ok(())
    }
    fn set_aliases(
        env: &Env,
        items: Vec<CanisterAlias>,
        mode: &str,
        page_size: Option<u32>,
    ) -> Result<()> {
        update::<_, ()>(
            &env.pic,
            env.historian,
            "debug_alias_fixture",
            AliasFixture {
                items,
                mode: mode.into(),
                page_size,
            },
        )
    }
    fn refresh_aliases(env: &Env) -> Result<()> {
        update::<_, ()>(&env.pic, env.event_horizon, "debug_refresh_aliases", ())?;
        for _ in 0..12 {
            env.pic.tick();
        }
        Ok(())
    }
    fn preview(env: &Env, s: &str) -> Result<Result<SubscriptionPreview, String>> {
        query(
            &env.pic,
            env.event_horizon,
            "preview_subscription",
            s.to_string(),
        )
    }
    fn fund_suffix(env: &Env, s: &str) -> Result<u64> {
        let memo = s.as_bytes().to_vec();
        env.set_route(memo.clone(), 100_000_000_000_000)?;
        env.append(
            account_id(env.faucet, [0; 32]),
            account_id(env.event_horizon, [0; 32]),
            1,
            Some(memo),
        )
    }
    fn matches_for(env: &Env, id: Principal) -> Result<Vec<PokeMatch>> {
        query(&env.pic, id, "debug_last_matches", ())
    }
    fn poke_count(env: &Env, id: Principal) -> Result<u64> {
        query(&env.pic, id, "debug_pokes", ())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn pre_alias_layout_upgrades_without_rewriting_financial_or_subscription_state() -> Result<()> {
        let baseline = std::fs::read(
            workspace_root()?.join("tests/fixtures/event_horizon_44d83c0_debug.wasm"),
        )?;
        assert_eq!(
            format!("{:x}", Sha256::digest(&baseline)),
            "093a43a8cb52d560829654819b5c4bad42cc955b7c34bafa3f734c416f4643b0"
        );
        let env = Env::with_event_horizon_wasm(baseline, 200_000_000_000_000)?;
        env.price_once()?;
        env.poll()?;
        env.admit(7, Some("0.01"), 1_000_000_000)?;
        env.admit(8, Some("0.02"), 1_000_000_000)?;
        env.admit_global(100_000 * ICP_E8S)?;
        assert!(env.global_subscription()?);
        env.set_balance(100_000_000)?;
        update::<_, ()>(
            &env.pic,
            env.cmc,
            "debug_set_behavior",
            CmcBehavior::Processing,
        )?;
        env.fund()?;
        let old = env.state()?;
        assert!(old.cmc_state.contains("NotifyPending"));
        let pricing = encode_one(env.pricing()?)?;
        let before7 = encode_one(env.subscription(7)?)?;
        let before8 = encode_one(env.subscription(8)?)?;
        env.upgrade_same_debug_wasm()?;
        let upgraded = env.state()?;
        assert_eq!(upgraded.admission_next_block, old.admission_next_block);
        assert_eq!(upgraded.observed_next_block, old.observed_next_block);
        assert_eq!(upgraded.cmc_state, old.cmc_state);
        assert_eq!(upgraded.surplus_policy, old.surplus_policy);
        assert_eq!(encode_one(env.pricing()?)?, pricing);
        assert_eq!(encode_one(env.subscription(7)?)?, before7);
        assert_eq!(encode_one(env.subscription(8)?)?, before8);
        assert!(env.global_subscription()?);
        subject_receiver(&env, env.subscriber)?;
        set_aliases(
            &env,
            vec![
                CanisterAlias {
                    alias: "A".into(),
                    canister_id: env.subscriber,
                },
                CanisterAlias {
                    alias: "B".into(),
                    canister_id: env.cmc,
                },
            ],
            "",
            None,
        )?;
        refresh_aliases(&env)?;
        fund_suffix(&env, "A@B.7:1")?;
        env.poll()?;
        env.upgrade_same_debug_wasm()?;
        assert_eq!(encode_one(env.subscription(7)?)?, before7);
        assert_eq!(preview(&env, "A@B.7")?.unwrap().subject, Some(env.cmc));
        let source = account_id(Principal::from_slice(&[91, 1]), [0; 32]);
        env.append(
            source.clone(),
            account_id(env.cmc, numbered(7)),
            50_000_000,
            None,
        )?;
        let first = env.append(source, account_id(env.cmc, numbered(7)), 200_000_000, None)?;
        env.poll()?;
        for _ in 0..10 {
            env.pic.tick();
        }
        assert_eq!(
            matches_for(&env, env.subscriber)?[0].first_block_index,
            first
        );
        assert!(env.global_subscription()?);
        assert_eq!(env.state()?.cmc_state, old.cmc_state);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn external_shared_account_fanout_1024_and_many_transfers() -> Result<()> {
        #[derive(CandidType)]
        struct Seed {
            subject: Principal,
            start: u64,
            count: u64,
        }
        for generic in [false, true] {
            let env = if generic {
                Env::new_two_ledgers_for_capacity()?
            } else {
                Env::new()?
            };
            env.poll()?;
            let before = env
                .pic
                .canister_status(env.event_horizon, None)
                .map_err(|e| anyhow!("{e:?}"))?;
            for start in (0..1024).step_by(128) {
                update::<_, ()>(
                    &env.pic,
                    env.event_horizon,
                    "debug_seed_external",
                    Seed {
                        subject: env.subscriber,
                        start,
                        count: 128,
                    },
                )?;
            }
            let seeded = env
                .pic
                .canister_status(env.event_horizon, None)
                .map_err(|e| anyhow!("{e:?}"))?;
            let source = account_id(Principal::from_slice(&[91, 1]), [0; 32]);
            for blocks in [1, 32, 256] {
                let start = env.state()?.observed_next_block;
                for _ in 0..blocks {
                    env.append_observed(
                        source.clone(),
                        account_id(env.subscriber, numbered(7)),
                        20,
                        None,
                    )?;
                }
                let counts = env.poke_counts()?;
                let cycles = env.pic.cycle_balance(env.event_horizon);
                env.poll()?;
                for _ in 0..30 {
                    env.pic.tick();
                }
                assert_eq!(env.state()?.observed_next_block, start + blocks);
                assert_eq!(env.poke_counts()?[0] - counts[0], 1024);
                println!("external_shared_fanout generic={generic} watchers=1024 transfers={blocks} cycles={} stable_before={} stable_after_seed={}", cycles.saturating_sub(env.pic.cycle_balance(env.event_horizon)), before.memory_metrics.stable_memory_size, seeded.memory_metrics.stable_memory_size);
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn external_staged_admission_cache_ordering_failure_and_unknown_alias_no_replay() -> Result<()>
    {
        let env = Env::new()?;
        subject_receiver(&env, env.subscriber)?;
        env.poll()?;
        fund_suffix(&env, "A@B.7:1")?;
        env.poll()?; // Unknown aliases consume the payout without admission.
        set_aliases(
            &env,
            vec![
                CanisterAlias {
                    alias: "A".into(),
                    canister_id: env.subscriber,
                },
                CanisterAlias {
                    alias: "B".into(),
                    canister_id: env.cmc,
                },
                CanisterAlias {
                    alias: "H".into(),
                    canister_id: env.event_horizon,
                },
            ],
            "",
            None,
        )?;
        refresh_aliases(&env)?;
        let source = account_id(Principal::from_slice(&[91, 1]), [0; 32]);
        let destination = account_id(env.cmc, numbered(7));
        env.append(source.clone(), destination.clone(), 900_000_000, None)?;
        env.poll()?;
        assert_eq!(
            poke_count(&env, env.subscriber)?,
            0,
            "no replay after alias discovery"
        );
        let before = env.state()?.observed_next_block;
        env.append(source.clone(), destination.clone(), 800_000_000, None)?; // Populate empty cache before admission.
        fund_suffix(&env, "A@B.7:1")?;
        env.append(source.clone(), destination.clone(), 10, None)?;
        let first = env.append(source.clone(), destination.clone(), 200_000_000, None)?;
        env.set_abort_after_staged_admission(true)?;
        env.poll()?;
        // The unrelated block commits before the aborted admission block.
        assert_eq!(env.state()?.observed_next_block, before + 1);
        assert_eq!(poke_count(&env, env.subscriber)?, 0);
        env.set_abort_after_staged_admission(false)?;
        env.poll()?;
        for _ in 0..10 {
            env.pic.tick();
        }
        assert_eq!(
            matches_for(&env, env.subscriber)?,
            vec![PokeMatch {
                subject: env.cmc,
                target: WatchTarget::Subaccount(7),
                first_block_index: first,
                max_amount: 200_000_000u64.into()
            }]
        );
        // A reduction staged after an existing below-threshold transfer changes only later activity.
        env.append(source.clone(), destination.clone(), 5_000_000, None)?;
        fund_suffix(&env, "A@B.7:0.01")?;
        let lower = env.append(source, destination, 2_000_000, None)?;
        env.poll()?;
        for _ in 0..10 {
            env.pic.tick();
        }
        assert_eq!(
            matches_for(&env, env.subscriber)?[0].first_block_index,
            lower
        );
        assert_eq!(
            matches_for(&env, env.subscriber)?[0].max_amount,
            candid::Nat::from(2_000_000u64)
        );
        let before = poke_count(&env, env.subscriber)?;
        fund_suffix(&env, "A@H.0")?;
        env.poll()?;
        for _ in 0..10 {
            env.pic.tick();
        }
        assert_eq!(
            poke_count(&env, env.subscriber)?,
            before,
            "admitting Faucet payout cannot match its own declaration"
        );
        let next = env.append(
            account_id(Principal::from_slice(&[91, 1]), [0; 32]),
            account_id(env.event_horizon, [0; 32]),
            2,
            None,
        )?;
        env.poll()?;
        for _ in 0..10 {
            env.pic.tick();
        }
        assert_eq!(poke_count(&env, env.subscriber)?, before + 1);
        assert_eq!(
            matches_for(&env, env.subscriber)?[0].first_block_index,
            next
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn external_ranges_pages_archives_neurons_and_combined_payload_bound() -> Result<()> {
        for kind in 0..3 {
            let env = match kind {
                0 => Env::new()?,
                1 => Env::new_two_ledgers()?,
                _ => Env::new_sns()?,
            };
            subject_receiver(&env, env.subscriber)?;
            set_aliases(
                &env,
                vec![
                    CanisterAlias {
                        alias: "A".into(),
                        canister_id: env.subscriber,
                    },
                    CanisterAlias {
                        alias: "B".into(),
                        canister_id: env.cmc,
                    },
                ],
                "",
                None,
            )?;
            refresh_aliases(&env)?;
            env.poll()?;
            fund_suffix(&env, "A@B.0-255:1")?;
            fund_suffix(&env, "A.7")?;
            fund_suffix(&env, "A@B.7-8:0.01")?; // Overlapping external range lowers only these relations.
            if kind != 1 {
                fund_suffix(&env, "A@B.n0-2:1")?;
            }
            env.poll()?;
            let source = account_id(Principal::from_slice(&[91, 1]), [0; 32]);
            let archived = env.append_observed(
                source.clone(),
                account_id(env.cmc, numbered(7)),
                900_000_000,
                None,
            )?;
            update::<_, ()>(
                &env.pic,
                env.observed_ledger,
                "debug_set_first_local_block",
                archived + 1,
            )?;
            env.append_observed(source.clone(), account_id(env.cmc, numbered(7)), 1, None)?;
            env.append_observed(
                source.clone(),
                account_id(env.cmc, numbered(7)),
                2_000_000,
                None,
            )?;
            for _ in 0..260 {
                env.append_observed(
                    source.clone(),
                    account_id(Principal::from_slice(&[92, 1]), numbered(0)),
                    1,
                    None,
                )?;
            }
            env.append_observed(
                source.clone(),
                account_id(env.cmc, numbered(7)),
                1_500_000_000,
                None,
            )?;
            let second = env.append_observed(
                source.clone(),
                account_id(env.cmc, numbered(8)),
                300_000_000,
                None,
            )?;
            if kind != 1 {
                let owner = if kind == 0 {
                    Principal::from_text("rrkah-fqaaa-aaaaa-aaaaq-cai")?
                } else {
                    env.cmc
                };
                env.append_observed(
                    source.clone(),
                    account_id(owner, neuron_staking(env.cmc, 1)),
                    1,
                    None,
                )?;
                env.append_observed(
                    source.clone(),
                    account_id(owner, neuron_staking(env.cmc, 1)),
                    400_000_000,
                    None,
                )?;
            }
            env.poll()?;
            for _ in 0..10 {
                env.pic.tick();
            }
            let matches = matches_for(&env, env.subscriber)?;
            assert!(matches.contains(&PokeMatch {
                subject: env.cmc,
                target: WatchTarget::Subaccount(7),
                first_block_index: archived,
                max_amount: 1_500_000_000u64.into()
            }));
            assert!(matches.contains(&PokeMatch {
                subject: env.cmc,
                target: WatchTarget::Subaccount(8),
                first_block_index: second,
                max_amount: 300_000_000u64.into()
            }));
            assert_eq!(matches.len(), if kind == 1 { 2 } else { 3 });
            // Across self and external classes, only the first 256 distinct identities survive.
            env.append_observed(
                source.clone(),
                account_id(env.subscriber, numbered(7)),
                1,
                None,
            )?;
            for n in 0..256 {
                if kind == 0 {
                    env.append_observed(
                        source.clone(),
                        account_id(env.cmc, numbered(n)),
                        200_000_000,
                        None,
                    )?;
                } else {
                    let mut amount = candid::Nat::from(1u8);
                    amount.0 <<= 4096usize;
                    env.append_observed_nat(
                        source.clone(),
                        account_id(env.cmc, numbered(n)),
                        amount + candid::Nat::from(n),
                    )?;
                }
            }
            let counts = env.poke_counts()?;
            let cycles = env.pic.cycle_balance(env.event_horizon);
            env.poll()?;
            for _ in 0..10 {
                env.pic.tick();
            }
            assert_eq!(env.poke_counts()?, vec![counts[0] + 1, counts[1] + 1]);
            let received = notification(&env, env.subscriber)?;
            assert!(!received.global_activity);
            assert_eq!(received.matches.len(), 256);
            assert_eq!(
                received
                    .matches
                    .iter()
                    .filter(|m| m.subject == env.subscriber)
                    .count(),
                1
            );
            assert_eq!(
                received
                    .matches
                    .iter()
                    .filter(|m| m.subject == env.cmc)
                    .count(),
                255
            );
            assert!(received
                .matches
                .windows(2)
                .all(|w| (w[0].subject, w[0].target) < (w[1].subject, w[1].target)));
            assert!(!received
                .matches
                .iter()
                .any(|m| m.subject == env.cmc && m.target == WatchTarget::Subaccount(255)));
            if kind != 0 {
                let mut expected = candid::Nat::from(1u8);
                expected.0 <<= 4096usize;
                let last = received
                    .matches
                    .iter()
                    .find(|m| m.subject == env.cmc && m.target == WatchTarget::Subaccount(254))
                    .unwrap();
                assert_eq!(last.max_amount, expected + candid::Nat::from(254u64));
            }
            let encoded = encode_one(&received)?;
            println!(
                "subject_callback_max kind={kind} entries=256 bytes={} cycles={}",
                encoded.len(),
                cycles.saturating_sub(env.pic.cycle_balance(env.event_horizon))
            );
            env.upgrade_same_debug_wasm()?;
            assert_eq!(preview(&env, "A@B.0-255")?.unwrap().target_count, 256);
        }
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn external_missing_and_trapping_methods_do_not_block_other_recipients() -> Result<()> {
        let env = Env::new()?;
        let trap = env.pic.create_canister();
        env.pic.add_cycles(trap, 200_000_000_000_000);
        env.pic.install_canister(
            trap,
            wasm(&SUBSCRIBER_WASM, "mock-subscriber", None)?,
            vec![],
            None,
        );
        update::<_, ()>(&env.pic, trap, "debug_set_trap", true)?;
        subject_receiver(&env, env.subscriber_second)?;
        set_aliases(
            &env,
            vec![
                CanisterAlias {
                    alias: "A".into(),
                    canister_id: env.subscriber,
                },
                CanisterAlias {
                    alias: "B".into(),
                    canister_id: env.cmc,
                },
                CanisterAlias {
                    alias: "C".into(),
                    canister_id: env.subscriber_second,
                },
                CanisterAlias {
                    alias: "D".into(),
                    canister_id: trap,
                },
            ],
            "",
            None,
        )?;
        refresh_aliases(&env)?;
        env.poll()?;
        fund_suffix(
            &env,
            &format!("{}@B.7", env.ledger.to_text().replace('-', "")),
        )?;
        for suffix in ["A@B.7", "C@B.7", "D@B.7"] {
            fund_suffix(&env, suffix)?;
        }
        env.poll()?;
        let before = env.poke_counts()?[0];
        let index = env.append(
            account_id(Principal::from_slice(&[91, 1]), [0; 32]),
            account_id(env.cmc, numbered(7)),
            10,
            None,
        )?;
        env.poll()?;
        for _ in 0..12 {
            env.pic.tick();
        }
        assert_eq!(env.poke_counts()?[0] - before, 4);
        assert_eq!(poke_count(&env, env.subscriber)?, 1);
        assert_eq!(poke_count(&env, trap)?, 0);
        assert_eq!(poke_count(&env, env.subscriber_second)?, 1);
        assert_eq!(
            matches_for(&env, env.subscriber_second)?[0].first_block_index,
            index
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn alias_refresh_reserve_skip_consumes_day_without_historian_call() -> Result<()> {
        let env = Env::with_event_horizon_wasm(
            wasm(&EVENT_HORIZON_WASM, "event-horizon", Some("debug_api"))?,
            900_000_000_000,
        )?;
        refresh_aliases(&env)?;
        let meta: AliasMetadata = query(&env.pic, env.event_horizon, "debug_alias_metadata", ())?;
        assert!(meta.last_attempt.is_some());
        assert!(meta.last_success.is_none());
        assert_eq!(
            query::<_, u64>(&env.pic, env.historian, "debug_alias_calls", ())?,
            0
        );
        env.pic.add_cycles(env.event_horizon, 200_000_000_000_000);
        refresh_aliases(&env)?;
        assert_eq!(
            query::<_, u64>(&env.pic, env.historian, "debug_alias_calls", ())?,
            0,
            "no same-day reserve retry loop"
        );
        env.pic.advance_time(std::time::Duration::from_secs(86400));
        refresh_aliases(&env)?;
        assert!(preview(&env, "E.7")?.is_ok());
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn aliases_paging_failures_daily_cache_and_upgrade() -> Result<()> {
        let env = Env::new()?;
        refresh_aliases(&env)?;
        env.poll()?;
        let golden: AliasMetadata = query(&env.pic, env.event_horizon, "debug_alias_metadata", ())?;
        assert_eq!(
            golden
                .revision
                .clone()
                .unwrap()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
            "89d9f25601962fb394ad9ebf34aaceccf46b833b9cfd3ed2dc7eb942e9d63625"
        );
        assert_eq!(
            preview(&env, "E.7")?.unwrap().subscriber,
            Principal::from_text("eo6ei-gaaaa-aaaar-qchra-cai")?
        );
        let before: u64 = query(&env.pic, env.historian, "debug_alias_calls", ())?;
        refresh_aliases(&env)?;
        assert_eq!(
            query::<_, u64>(&env.pic, env.historian, "debug_alias_calls", ())?,
            before
        );
        let mut table: Vec<_> = (0..260)
            .map(|n| CanisterAlias {
                alias: format!("A{n:04}"),
                canister_id: env.subscriber,
            })
            .collect();
        table.push(CanisterAlias {
            alias: "E".into(),
            canister_id: Principal::from_text("eo6ei-gaaaa-aaaar-qchra-cai")?,
        });
        set_aliases(&env, table.clone(), "", Some(128))?;
        env.pic.advance_time(std::time::Duration::from_secs(86400));
        refresh_aliases(&env)?;
        assert_eq!(
            preview(&env, "A0259@A0000.0-255:0.01")?
                .unwrap()
                .target_count,
            256
        );
        let accepted: AliasMetadata =
            query(&env.pic, env.event_horizon, "debug_alias_metadata", ())?;
        for mode in [
            "trap",
            "decode",
            "mixed",
            "cursor",
            "empty",
            "unsorted",
            "duplicate",
            "revision",
            "oversize",
            "invalid",
            "principal",
        ] {
            set_aliases(&env, table.clone(), mode, Some(128))?;
            env.pic.advance_time(std::time::Duration::from_secs(86400));
            refresh_aliases(&env)?;
            let after: AliasMetadata =
                query(&env.pic, env.event_horizon, "debug_alias_metadata", ())?;
            assert_eq!(after.revision, accepted.revision, "{mode}");
            assert_eq!(after.last_success, accepted.last_success, "{mode}");
            assert!(preview(&env, "A0259.7")?.is_ok());
            let start = env.state()?.observed_next_block;
            env.append_ledger_batch(DebugBatchKind::Irrelevant, 1)?;
            env.poll()?;
            assert_eq!(
                env.state()?.observed_next_block,
                start + 1,
                "alias failure must not block ordinary polling"
            );
        }
        let mut changed = table.clone();
        changed[0].canister_id = env.cmc;
        for invalid in [changed, table[1..].to_vec()] {
            set_aliases(&env, invalid, "", None)?;
            env.pic.advance_time(std::time::Duration::from_secs(86400));
            refresh_aliases(&env)?;
            assert_eq!(
                query::<_, AliasMetadata>(&env.pic, env.event_horizon, "debug_alias_metadata", ())?
                    .revision,
                accepted.revision
            );
        }
        let cursors = env.state()?;
        env.upgrade_same_debug_wasm()?;
        assert_eq!(
            env.state()?.admission_next_block,
            cursors.admission_next_block
        );
        assert_eq!(
            preview(&env, "A0259.7")?.unwrap().subscriber,
            env.subscriber
        );
        table.insert(
            260,
            CanisterAlias {
                alias: "D".into(),
                canister_id: env.cmc,
            },
        );
        set_aliases(&env, table, "", None)?;
        env.pic.advance_time(std::time::Duration::from_secs(86400));
        refresh_aliases(&env)?;
        assert_eq!(preview(&env, "D.7")?.unwrap().subscriber, env.cmc);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn cross_subject_independent_thresholds_exact_routes_and_callbacks() -> Result<()> {
        for generic in [false, true] {
            let env = if generic {
                Env::new_two_ledgers()?
            } else {
                Env::new()?
            };
            subject_receiver(&env, env.subscriber)?;
            subject_receiver(&env, env.subscriber_second)?;
            subject_receiver(&env, env.cmc)?;
            let a = env.subscriber;
            let b = env.cmc;
            let c = env.subscriber_second;
            set_aliases(
                &env,
                vec![
                    CanisterAlias {
                        alias: "A".into(),
                        canister_id: a,
                    },
                    CanisterAlias {
                        alias: "AA".into(),
                        canister_id: a,
                    },
                    CanisterAlias {
                        alias: "B".into(),
                        canister_id: b,
                    },
                    CanisterAlias {
                        alias: "C".into(),
                        canister_id: c,
                    },
                ],
                "",
                None,
            )?;
            refresh_aliases(&env)?;
            env.poll()?;
            // An alias route and principal-equivalent route are independent endowment evidence.
            let unfunded = format!("{}@B.7", a.to_text().replace('-', ""));
            env.set_route(unfunded.as_bytes().to_vec(), 100_000_000_000_000)?;
            env.append(
                account_id(env.faucet, [0; 32]),
                account_id(env.event_horizon, [0; 32]),
                1,
                Some(b"A@B.7:1".to_vec()),
            )?;
            env.poll()?;
            let source = account_id(Principal::from_slice(&[91, 1]), [0; 32]);
            env.append_observed(
                source.clone(),
                account_id(b, numbered(7)),
                200_000_000,
                None,
            )?;
            env.poll()?;
            assert_eq!(poke_count(&env, a)?, 0);
            for declaration in ["A@B.7:1", "C@B.7:10", "B.7", "B@A.7", "A@C.7", "A.7"] {
                fund_suffix(&env, declaration)?;
            }
            env.poll()?;
            let first_b = env.append_observed(
                source.clone(),
                account_id(b, numbered(7)),
                200_000_000,
                None,
            )?;
            let large_b = env.append_observed(
                source.clone(),
                account_id(b, numbered(7)),
                1_500_000_000,
                None,
            )?;
            let first_c =
                env.append_observed(source.clone(), account_id(c, numbered(7)), 1, None)?;
            let first_self =
                env.append_observed(source.clone(), account_id(a, numbered(7)), 9, None)?;
            env.poll()?;
            for _ in 0..10 {
                env.pic.tick();
            }
            assert_eq!(poke_count(&env, a)?, 1);
            assert_eq!(poke_count(&env, b)?, 1);
            let own_a = PokeMatch {
                subject: a,
                target: WatchTarget::Subaccount(7),
                first_block_index: first_self,
                max_amount: 9u8.into(),
            };
            let own_b = PokeMatch {
                subject: b,
                target: WatchTarget::Subaccount(7),
                first_block_index: first_b,
                max_amount: 1_500_000_000u64.into(),
            };
            let actual = matches_for(&env, a)?;
            assert_eq!(actual.len(), 3);
            assert!(actual.contains(&own_a));
            assert!(actual.contains(&own_b));
            assert!(actual.contains(&PokeMatch {
                subject: c,
                target: WatchTarget::Subaccount(7),
                first_block_index: first_c,
                max_amount: 1u8.into(),
            }));
            assert!(!notification(&env, a)?.global_activity);
            let other = matches_for(&env, b)?;
            assert_eq!(other.len(), 2);
            assert!(other.contains(&own_a));
            assert!(other.contains(&own_b));
            assert_eq!(poke_count(&env, c)?, 1);
            assert_eq!(
                matches_for(&env, c)?,
                vec![PokeMatch {
                    subject: b,
                    target: WatchTarget::Subaccount(7),
                    first_block_index: large_b,
                    max_amount: 1_500_000_000u64.into(),
                }]
            );
            assert!(!notification(&env, c)?.global_activity);
            assert_eq!(
                query::<_, Option<Principal>>(&env.pic, a, "debug_last_caller", ())?,
                Some(env.event_horizon)
            );
            // External-only activity uses the same callback; alias spelling merges only the relation threshold.
            fund_suffix(&env, "AA@B.7:0.01")?;
            env.poll()?;
            let next =
                env.append_observed(source.clone(), account_id(b, numbered(7)), 1_000_000, None)?;
            env.poll()?;
            for _ in 0..10 {
                env.pic.tick();
            }
            assert_eq!(poke_count(&env, a)?, 2);
            assert_eq!(matches_for(&env, a)?[0].first_block_index, next);
            assert_eq!(poke_count(&env, c)?, 1);
            // A@A normalizes to the self store. Global and external activity share one callback.
            fund_suffix(&env, "A@AA.8")?;
            fund_suffix(&env, "A")?;
            env.poll()?;
            let count = query::<_, u64>(&env.pic, a, "debug_pokes", ())?;
            env.append_observed(source.clone(), account_id(b, numbered(7)), 2_000_000, None)?;
            env.poll()?;
            for _ in 0..10 {
                env.pic.tick();
            }
            assert_eq!(query::<_, u64>(&env.pic, a, "debug_pokes", ())?, count + 1);
            assert!(notification(&env, a)?.global_activity);
            assert_eq!(matches_for(&env, a)?.len(), 1);
            let before = env.state()?;
            env.upgrade_same_debug_wasm()?;
            assert_eq!(env.state()?.observed_next_block, before.observed_next_block);
            assert_eq!(preview(&env, "A@B.n0")?.is_ok(), !generic);
        }
        Ok(())
    }

    fn install_index_poke(env: &Env) -> Result<()> {
        env.pic
            .reinstall_canister(
                env.subscriber_second,
                wasm(&INDEX_POKE_WASM, "mock-index-poke", None)?,
                encode_one(env.event_horizon)?,
                None,
            )
            .map_err(|e| anyhow!("install zero-argument Index: {e:?}"))?;
        Ok(())
    }

    fn index_poke_global_wakeup(generic: bool) -> Result<()> {
        let env = if generic {
            Env::new_two_ledgers()?
        } else {
            Env::new()?
        };
        install_index_poke(&env)?;
        let index = env.subscriber_second;
        env.poll()?;
        let before = env.state()?;
        assert!(!env.global_subscription_for(index)?);
        // All funding/Historian admission evidence is on the protocol ICP Ledger.
        env.admit_global_for(index, GLOBAL_BASE_E8S)?;
        assert!(env.global_subscription_for(index)?);
        assert_eq!(
            env.state()?.admission_next_block,
            before.admission_next_block + 1
        );
        assert_eq!(
            poke_count(&env, index)?,
            0,
            "admission alone is not a wake-up"
        );
        let source = account_id(Principal::from_slice(&[91, 1]), [0; 32]);
        let unrelated = account_id(Principal::from_slice(&[92, 1]), numbered(999));
        if generic {
            assert_ne!(env.ledger, env.observed_ledger);
            assert_eq!(env.state()?.observed_next_block, before.observed_next_block);
            let counters = env.poke_counts()?;
            env.append(source.clone(), unrelated.clone(), 1, None)?;
            env.poll()?;
            for _ in 0..MAX_ONE_WAY_CALLBACK_TICKS {
                env.pic.tick();
            }
            assert_eq!(
                env.poke_counts()?,
                counters,
                "ICP-only activity cannot wake a generic Index"
            );
            assert_eq!(poke_count(&env, index)?, 0);
        } else {
            assert_eq!(env.ledger, env.observed_ledger);
        }
        let counters = env.poke_counts()?;
        let observed_start = env.state()?.observed_next_block;
        for amount in 1..=10 {
            env.append_observed(source.clone(), unrelated.clone(), amount, None)?;
        }
        env.poll()?;
        let received = env.wait_for_second_pokes(1)?;
        assert_eq!(received.last_caller, Some(env.event_horizon));
        assert_eq!(env.poke_counts()?, vec![counters[0] + 1, counters[1] + 1]);
        assert_eq!(env.state()?.observed_next_block, observed_start + 10);
        assert_eq!(env.subscriber_observation()?.pokes, 0);
        let counters = env.poke_counts()?;
        env.poll()?;
        for _ in 0..MAX_ONE_WAY_CALLBACK_TICKS {
            env.pic.tick();
        }
        assert_eq!(env.poke_counts()?, counters);
        assert_eq!(poke_count(&env, index)?, 1);
        println!("index_poke_global generic={generic} admitted=true live_blocks=10 attempts=1 received=1 caller={} empty_poll_delta=0", received.last_caller.unwrap());
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn index_poke_global_only_canonical_icp() -> Result<()> {
        index_poke_global_wakeup(false)
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn index_poke_global_only_generic_icrc3() -> Result<()> {
        index_poke_global_wakeup(true)
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn index_poke_ignores_real_mixed_and_maximum_count_envelopes() -> Result<()> {
        let env = Env::new_two_ledgers()?;
        install_index_poke(&env)?;
        let index = env.subscriber_second;
        let mut bytes = [42u8; 29];
        bytes[28] = 1;
        let other_subject = Principal::from_slice(&bytes);
        set_aliases(
            &env,
            vec![
                CanisterAlias {
                    alias: "A".into(),
                    canister_id: env.subscriber,
                },
                CanisterAlias {
                    alias: "B".into(),
                    canister_id: other_subject,
                },
                CanisterAlias {
                    alias: "I".into(),
                    canister_id: index,
                },
            ],
            "",
            None,
        )?;
        refresh_aliases(&env)?;
        env.poll()?;
        // The standard receiver observes exactly the same subject/target identities
        // as the Index: Index-owned accounts plus a second, 29-byte subject.
        for suffix in ["A@I.0-127", "I.0-127", "A@B.0-127", "I@B.0-127"] {
            fund_suffix(&env, suffix)?;
        }
        env.poll()?;
        assert!(env.subscription_for(index, 0)?.is_some());
        let source = account_id(Principal::from_slice(&[91, 1]), [0; 32]);
        for (global_activity, count, bits) in [
            (false, 1u64, 256usize),
            (true, 0, 0),
            (true, 1, 256),
            (true, 64, 32768),
            (true, 256, 4096),
        ] {
            if global_activity && !env.global_subscription_for(index)? {
                env.admit_global_for(index, GLOBAL_BASE_E8S)?;
                env.admit_global_for(env.subscriber, GLOBAL_BASE_E8S)?;
            }
            let before_index = poke_count(&env, index)?;
            let before_record = poke_count(&env, env.subscriber)?;
            let counters = env.poke_counts()?;
            let mut matches = Vec::new();
            if count == 0 {
                env.append_observed(
                    source.clone(),
                    account_id(Principal::from_slice(&[92, 1]), [0; 32]),
                    1,
                    None,
                )?;
            } else {
                let mut base = candid::Nat::from(1u8);
                base.0 <<= bits;
                for n in 0..count {
                    let subject = if n % 2 == 0 { index } else { other_subject };
                    let target = n / 2;
                    let amount = base.clone() + candid::Nat::from(n);
                    let first_block_index = env.append_observed_nat(
                        source.clone(),
                        account_id(subject, numbered(target)),
                        amount.clone(),
                    )?;
                    matches.push(PokeMatch {
                        subject,
                        target: WatchTarget::Subaccount(target),
                        first_block_index,
                        max_amount: amount,
                    });
                }
            }
            matches.sort_by_key(|m| (m.subject, m.target));
            let expected = PokeNotification {
                global_activity,
                matches,
            };
            let encoded = encode_one(&expected)?;
            let cycles_before = env.pic.cycle_balance(index);
            env.poll()?;
            let received = env.wait_for_second_pokes(before_index + 1)?;
            assert_eq!(received.last_caller, Some(env.event_horizon));
            let record = env.wait_for_wakeup_pokes(env.subscriber, before_record + 1)?;
            assert_eq!(record.last_caller, Some(env.event_horizon));
            assert_eq!(
                env.poke_counts()?,
                vec![counters[0] + 2, counters[1] + 2],
                "one oneway per receiver, no alternate method or fallback"
            );
            // Verify the full notification through the independent standard receiver.
            // The Index never reads or decodes these fields, even for large records.
            let digest: Vec<u8> =
                update(&env.pic, env.subscriber, "debug_notification_digest", ())?;
            assert_eq!(digest, Sha256::digest(&encoded).to_vec());
            println!("index_poke_envelope global={global_activity} matches={count} self_matches={} external_matches={} nat_bits={} payload_bytes={} attempts=2 index_delta=1 record_verified=true receiver_cycles={}",
                expected.matches.iter().filter(|m| m.subject == index).count(),
                expected.matches.iter().filter(|m| m.subject != index).count(),
                if count == 0 { 0 } else { bits + 1 }, encoded.len(), cycles_before.saturating_sub(env.pic.cycle_balance(index)));
            env.poll()?;
            for _ in 0..MAX_ONE_WAY_CALLBACK_TICKS {
                env.pic.tick();
            }
            assert_eq!(env.poke_counts()?, vec![counters[0] + 2, counters[1] + 2]);
            assert_eq!(poke_count(&env, index)?, before_index + 1);
        }
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn unified_receiver_decodes_maximum_notifications_with_pinned_cdk_defaults() -> Result<()> {
        let env = Env::new()?;
        // Independent crate, ordinary #[ic_cdk::update], no decode_with or quota override.
        // Exercise actual Wasm entry-point decoding, rather than native Candid alone.
        for global_activity in [false, true] {
            for bits in [256usize, 4096, 32768] {
                let mut amount = candid::Nat::from(1u8);
                amount.0 <<= bits;
                let matches: Vec<_> = (0..256u64)
                    .map(|n| {
                        let mut principal_bytes = [42u8; 29];
                        principal_bytes[..8].copy_from_slice(&n.to_be_bytes());
                        principal_bytes[28] = 1;
                        PokeMatch {
                            subject: Principal::from_slice(&principal_bytes),
                            target: if n % 2 == 0 {
                                WatchTarget::Subaccount(u64::MAX - n)
                            } else {
                                WatchTarget::NeuronNonce(u64::MAX - n)
                            },
                            first_block_index: u64::MAX - n,
                            max_amount: amount.clone() + candid::Nat::from(n),
                        }
                    })
                    .collect();
                let expected = PokeNotification {
                    global_activity,
                    matches,
                };
                let bytes = encode_one(&expected)?;
                assert!(bytes.len() < 2 * 1024 * 1024);
                let cycles = env.pic.cycle_balance(env.subscriber);
                decode_args::<()>(&update_raw(
                    &env.pic,
                    env.subscriber,
                    "poke",
                    bytes.clone(),
                )?)?;
                let receiver_cycles = cycles.saturating_sub(env.pic.cycle_balance(env.subscriber));
                // Compare the complete decoded value through a compact digest under
                // the ordinary update budget, avoiding query re-encoding limits.
                let digest: Vec<u8> =
                    update(&env.pic, env.subscriber, "debug_notification_digest", ())?;
                assert_eq!(digest, Sha256::digest(&bytes).to_vec());
                println!("unified_receiver entries=256 principal_bytes=29 nat_bits={} global={} payload_bytes={} receiver_cycles={}",
                    bits + 1, global_activity, bytes.len(), receiver_cycles);
            }
        }
        let global = PokeNotification {
            global_activity: true,
            matches: vec![],
        };
        decode_args::<()>(&update_raw(
            &env.pic,
            env.subscriber,
            "poke",
            encode_one(&global)?,
        )?)?;
        assert_eq!(notification(&env, env.subscriber)?, global);
        assert_eq!(poke_count(&env, env.subscriber)?, 7);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn first_block_index_spans_pages_thresholds_namespaces_and_upgrade() -> Result<()> {
        for generic in [false, true] {
            let env = if generic {
                Env::new_sns()?
            } else {
                Env::new()?
            };
            env.poll()?;
            let source = account_id(Principal::from_slice(&[91]), [0; 32]);
            let threshold = 100_000_000u64;
            // This genuine incoming transfer predates admission and is excluded.
            let before_admission = env.append_observed(
                source.clone(),
                account_id(env.subscriber, numbered(7)),
                50 * threshold,
                None,
            )?;
            env.admit_range(7, 8, Some("1"), 2_000_000_000)?;
            let memo = format!("{}.n42:1", env.subscriber.to_text().replace('-', "")).into_bytes();
            env.set_route(memo.clone(), 1_000_000_000)?;
            env.append(
                account_id(env.faucet, [0; 32]),
                account_id(env.event_horizon, [0; 32]),
                1,
                Some(memo),
            )?;
            env.poll()?;
            assert!(
                env.target_subscription(WatchTarget::NeuronNonce(42))?
                    .is_some(),
                "generic={generic} state={:?} logs={}",
                env.state()?,
                env.public_logs()?
            );
            if generic {
                // Make admission and observed Ledger namespaces visibly different.
                env.append_ledger_batch(DebugBatchKind::Irrelevant, 19)?;
                env.poll()?;
            }
            let cursor = env.state()?.observed_next_block;
            let before = env.subscriber_observation()?.pokes;
            env.append_observed(
                source.clone(),
                account_id(Principal::from_slice(&[92]), [0; 32]),
                1,
                None,
            )?;
            let below = env.append_observed(
                source.clone(),
                account_id(env.subscriber, numbered(7)),
                threshold - 1,
                None,
            )?;
            let first_seven = env.append_observed(
                source.clone(),
                account_id(env.subscriber, numbered(7)),
                4 * threshold,
                None,
            )?;
            let first_eight = env.append_observed(
                source.clone(),
                account_id(env.subscriber, numbered(8)),
                3 * threshold,
                None,
            )?;
            let governance = if generic {
                env.cmc
            } else {
                Principal::from_text("rrkah-fqaaa-aaaaa-aaaaq-cai")?
            };
            let neuron_account = account_id(governance, neuron_staking(env.subscriber, 42));
            let below_neuron =
                env.append_observed(source.clone(), neuron_account.clone(), threshold - 1, None)?;
            let first_neuron =
                env.append_observed(source.clone(), neuron_account.clone(), 2 * threshold, None)?;
            env.append_observed_batch(DebugBatchKind::Irrelevant, 512)?;
            let largest_seven = env.append_observed(
                source.clone(),
                account_id(env.subscriber, numbered(7)),
                15 * threshold,
                None,
            )?;
            env.append_observed(
                source.clone(),
                account_id(env.subscriber, numbered(7)),
                8 * threshold,
                None,
            )?;
            env.append_observed(
                source.clone(),
                account_id(env.subscriber, numbered(8)),
                2 * threshold,
                None,
            )?;
            env.append_observed(source.clone(), neuron_account, 20 * threshold, None)?;
            assert!(before_admission < first_seven && cursor < first_seven && below < first_seven);
            assert!(below_neuron < first_neuron && first_seven < largest_seven);
            let method = if generic {
                "debug_icrc3_get_blocks_calls"
            } else {
                "debug_legacy_query_blocks_calls"
            };
            let calls_before = query::<_, u64>(&env.pic, env.event_horizon, method, ())?;
            env.poll()?;
            let received = env.wait_for_pokes(before + 1)?;
            assert_eq!(received.pokes, before + 1);
            assert_eq!(received.last_caller, Some(env.event_horizon));
            assert_eq!(
                received.matches,
                vec![
                    PokeMatch {
                        subject: env.subscriber,
                        target: WatchTarget::Subaccount(7),
                        first_block_index: first_seven,
                        max_amount: candid::Nat::from(15 * threshold)
                    },
                    PokeMatch {
                        subject: env.subscriber,
                        target: WatchTarget::Subaccount(8),
                        first_block_index: first_eight,
                        max_amount: candid::Nat::from(3 * threshold)
                    },
                    PokeMatch {
                        subject: env.subscriber,
                        target: WatchTarget::NeuronNonce(42),
                        first_block_index: first_neuron,
                        max_amount: candid::Nat::from(20 * threshold)
                    },
                ]
            );
            assert_eq!(
                query::<_, u64>(&env.pic, env.event_horizon, method, ())? - calls_before,
                if generic { 3 } else { 2 }
            );
            if generic {
                assert_ne!(
                    env.state()?.admission_next_block,
                    env.state()?.observed_next_block
                );
            }
            let committed = env.state()?;
            env.upgrade_same_debug_wasm()?;
            let upgraded = env.state()?;
            assert_eq!(upgraded.observed_next_block, committed.observed_next_block);
            assert_eq!(
                upgraded.admission_next_block,
                committed.admission_next_block
            );
            assert_eq!(upgraded.subscriptions, committed.subscriptions);
            let next_index = env.append_observed(
                source,
                account_id(env.subscriber, numbered(7)),
                threshold,
                None,
            )?;
            env.poll()?;
            let next = env.wait_for_matches(&[PokeMatch {
                subject: env.subscriber,
                target: WatchTarget::Subaccount(7),
                first_block_index: next_index,
                max_amount: candid::Nat::from(threshold),
            }])?;
            assert_eq!(
                next.pokes,
                before + 2,
                "transient aggregates do not survive polls or upgrades"
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn shared_icp_unified_notifications_cover_global_specific_and_coalescing() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;

        env.admit_for(env.subscriber, 7, None, 1_000_000_000)?;
        env.admit_for(env.subscriber_second, 7, None, 1_000_000_000)?;
        assert!(env.subscription_for(env.subscriber, 7)?.is_some());
        assert!(env.subscription_for(env.subscriber_second, 7)?.is_some());

        env.admit_global_for(env.subscriber, GLOBAL_BASE_E8S)?;
        let vector_before_second_global = env.subscriber_observation()?.pokes;
        env.admit_global_for(env.subscriber_second, GLOBAL_BASE_E8S)?;
        env.wait_for_pokes(vector_before_second_global + 1)?;
        assert!(env.global_subscription_for(env.subscriber)?);
        assert!(env.global_subscription_for(env.subscriber_second)?);

        let vector_global_before = env.subscriber_observation()?.pokes;
        let second_global_before = env.second_subscriber_observation()?.pokes;
        let dispatch_global_before = env.poke_counts()?;
        env.append(
            account_id(Principal::from_slice(&[90]), [0; 32]),
            account_id(Principal::from_slice(&[91]), [0; 32]),
            1,
            None,
        )?;
        env.poll()?;
        let vector_global = env.wait_for_pokes(vector_global_before + 1)?;
        let second_global = env.wait_for_second_pokes(second_global_before + 1)?;
        assert_eq!(vector_global.pokes, vector_global_before + 1);
        assert!(vector_global.matches.is_empty());
        assert!(vector_global.global_activity);
        assert!(notification(&env, env.subscriber_second)?.global_activity);
        assert!(notification(&env, env.subscriber_second)?
            .matches
            .is_empty());
        assert_eq!(vector_global.last_caller, Some(env.event_horizon));
        assert_eq!(second_global.last_caller, Some(env.event_horizon));
        assert_eq!(
            env.poke_counts()?,
            vec![dispatch_global_before[0] + 2, dispatch_global_before[1] + 2],
            "one payload-bearing dispatch per intended subscriber"
        );

        let vector_specific_before = vector_global.pokes;
        let second_specific_before = second_global.pokes;
        let dispatch_specific_before = env.poke_counts()?;
        let source = account_id(Principal::from_slice(&[92]), [0; 32]);
        let mut matching_indices = Vec::new();
        for amount in [3, 9] {
            matching_indices.push(env.append(
                source.clone(),
                account_id(env.subscriber, numbered(7)),
                amount,
                None,
            )?);
        }
        for amount in [4, 8] {
            env.append(
                source.clone(),
                account_id(env.subscriber_second, numbered(7)),
                amount,
                None,
            )?;
        }
        env.poll()?;
        let vector_specific = env.wait_for_pokes(vector_specific_before + 1)?;
        let second_specific = env.wait_for_second_pokes(second_specific_before + 1)?;
        assert_eq!(
            vector_specific.matches,
            vec![PokeMatch {
                subject: env.subscriber,
                target: WatchTarget::Subaccount(7),
                first_block_index: matching_indices[0],
                max_amount: candid::Nat::from(9u8),
            }],
            "global activity and specific matches are carried together"
        );
        assert_eq!(vector_specific.last_caller, Some(env.event_horizon));
        assert!(vector_specific.global_activity);
        assert!(notification(&env, env.subscriber_second)?.global_activity);
        assert_eq!(second_specific.last_caller, Some(env.event_horizon));
        assert_eq!(
            env.poke_counts()?,
            vec![
                dispatch_specific_before[0] + 2,
                dispatch_specific_before[1] + 2
            ],
            "multiple transfers coalesce without a signature fallback"
        );

        let no_work_dispatch = env.poke_counts()?;
        env.poll()?;
        for _ in 0..MAX_ONE_WAY_CALLBACK_TICKS {
            env.pic.tick();
        }
        assert_eq!(env.poke_counts()?, no_work_dispatch);
        assert_eq!(
            env.subscriber_observation()?.pokes,
            vector_specific_before + 1
        );
        assert_eq!(
            env.second_subscriber_observation()?.pokes,
            second_specific_before + 1
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn generic_icrc3_specific_activity_executes_both_receivers() -> Result<()> {
        let env = Env::new_two_ledgers()?;
        env.poll()?;
        env.admit_for(env.subscriber, 19, None, 1_000_000_000)?;
        env.admit_for(env.subscriber_second, 19, None, 1_000_000_000)?;

        let vector_before = env.subscriber_observation()?.pokes;
        let second_before = env.second_subscriber_observation()?.pokes;
        let dispatch_before = env.poke_counts()?;
        let source = account_id(Principal::from_slice(&[93]), [0; 32]);
        let mut matching_indices = Vec::new();
        for amount in [5, 13] {
            matching_indices.push(env.append_observed(
                source.clone(),
                account_id(env.subscriber, numbered(19)),
                amount,
                None,
            )?);
            env.append_observed(
                source.clone(),
                account_id(env.subscriber_second, numbered(19)),
                amount - 1,
                None,
            )?;
        }
        env.poll()?;

        let vector = env.wait_for_pokes(vector_before + 1)?;
        let second = env.wait_for_second_pokes(second_before + 1)?;
        assert_eq!(
            vector.matches,
            vec![PokeMatch {
                subject: env.subscriber,
                target: WatchTarget::Subaccount(19),
                first_block_index: matching_indices[0],
                max_amount: candid::Nat::from(13u8),
            }]
        );
        assert_eq!(vector.last_caller, Some(env.event_horizon));
        assert!(!vector.global_activity);
        assert!(!notification(&env, env.subscriber_second)?.global_activity);
        assert_eq!(second.last_caller, Some(env.event_horizon));
        assert_eq!(
            env.poke_counts()?,
            vec![dispatch_before[0] + 2, dispatch_before[1] + 2]
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn admission_and_multi_subaccount_matches_coalesce_to_one_poke() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;
        assert!(env.state()?.observed_bootstrapped);
        env.admit(7, None, 1_000_000_000)?;
        env.admit(8, Some("0.01"), 1_000_000_000)?;
        assert_eq!(
            env.subscription(7)?
                .expect("unfiltered admitted")
                .minimum_units,
            candid::Nat::from(0u8)
        );
        assert_eq!(
            env.subscription(8)?
                .expect("thresholded admitted")
                .minimum_units,
            candid::Nat::from(1_000_000u64)
        );

        let source = account_id(Principal::from_slice(&[9]), [0; 32]);
        let seven_index = env.append(
            source.clone(),
            account_id(env.subscriber, numbered(7)),
            1,
            None,
        )?;
        env.append(
            source.clone(),
            account_id(env.subscriber, numbered(8)),
            999_999,
            None,
        )?;
        let eight_index = env.append(
            source,
            account_id(env.subscriber, numbered(8)),
            1_000_000,
            None,
        )?;
        env.poll()?;
        env.wait_for_pokes(1)?;
        assert_eq!(
            query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?,
            1
        );
        let matches =
            query::<_, Vec<PokeMatch>>(&env.pic, env.subscriber, "debug_last_matches", ())?;
        assert_eq!(
            targets(&matches),
            vec![WatchTarget::Subaccount(7), WatchTarget::Subaccount(8)]
        );
        assert_eq!(matches[0].first_block_index, seven_index);
        assert_eq!(matches[1].first_block_index, eight_index);
        assert_eq!(matches[0].max_amount, candid::Nat::from(1u8));
        assert_eq!(matches[1].max_amount, candid::Nat::from(1_000_000u64));
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn nns_neuron_nonce_uses_governance_owner_and_reports_exact_amount() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;
        let nonce = 1_000_000;
        env.admit_neuron(nonce, 1_000_000_000)?;
        assert!(env
            .target_subscription(WatchTarget::NeuronNonce(nonce))?
            .is_some());
        let governance = Principal::from_text("rrkah-fqaaa-aaaaa-aaaaq-cai")?;
        let matching_index = env.append(
            account_id(Principal::from_slice(&[9]), [0; 32]),
            account_id(governance, neuron_staking(env.subscriber, nonce)),
            2_000_000,
            None,
        )?;
        env.poll()?;
        env.wait_for_matches(&[PokeMatch {
            subject: env.subscriber,
            target: WatchTarget::NeuronNonce(nonce),
            first_block_index: matching_index,
            max_amount: candid::Nat::from(2_000_000u64),
        }])?;
        let matches =
            query::<_, Vec<PokeMatch>>(&env.pic, env.subscriber, "debug_last_matches", ())?;
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].target, WatchTarget::NeuronNonce(nonce));
        assert_eq!(matches[0].max_amount, candid::Nat::from(2_000_000u64));
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn verified_sns_neuron_uses_governance_owner() -> Result<()> {
        let env = Env::new_sns()?;
        env.poll()?;
        let info: InstanceInfo = query(&env.pic, env.event_horizon, "get_instance", ())?;
        assert!(info.sns_root.is_some());
        assert_eq!(
            info.observed_profile.unwrap().neuron_governance,
            Some(env.cmc)
        );
        let nonce = 1_000_000;
        env.admit_neuron(nonce, 1_000_000_000)?;
        let matching_index = env.append_observed(
            account_id(Principal::from_slice(&[9]), [0; 32]),
            account_id(env.cmc, neuron_staking(env.subscriber, nonce)),
            77,
            None,
        )?;
        env.append_observed(
            account_id(Principal::from_slice(&[9]), [0; 32]),
            account_id(env.subscriber, neuron_staking(env.subscriber, nonce)),
            99,
            None,
        )?;
        env.poll()?;
        env.wait_for_matches(&[PokeMatch {
            subject: env.subscriber,
            target: WatchTarget::NeuronNonce(nonce),
            first_block_index: matching_index,
            max_amount: candid::Nat::from(77u8),
        }])?;
        let matches =
            query::<_, Vec<PokeMatch>>(&env.pic, env.subscriber, "debug_last_matches", ())?;
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].target, WatchTarget::NeuronNonce(nonce));
        assert_eq!(matches[0].max_amount, candid::Nat::from(77u8));
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn sns_root_ledger_mismatch_fails_closed_then_recovers() -> Result<()> {
        let env = Env::new_sns_unpriced()?;
        let root = env.sns_root.expect("SNS Root");
        env.set_sns_canisters(SnsCanisters {
            root: Some(root),
            ledger: Some(env.ledger),
            governance: Some(env.cmc),
        })?;
        env.poll()?;
        let info: InstanceInfo = query(&env.pic, env.event_horizon, "get_instance", ())?;
        assert!(info.observed_profile.is_none());
        assert!(!env.state()?.observed_bootstrapped);
        env.admit_neuron(0, 1_000_000_000)?;
        assert!(env
            .target_subscription(WatchTarget::NeuronNonce(0))?
            .is_none());

        env.set_sns_canisters(SnsCanisters {
            root: Some(root),
            ledger: Some(env.observed_ledger),
            governance: Some(env.cmc),
        })?;
        env.poll()?;
        let info: InstanceInfo = query(&env.pic, env.event_horizon, "get_instance", ())?;
        assert_eq!(
            info.observed_profile
                .expect("profile recovers")
                .neuron_governance,
            Some(env.cmc)
        );
        assert!(env.state()?.observed_bootstrapped);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn sns_governance_minting_owner_mismatch_fails_closed() -> Result<()> {
        let env = Env::new_sns_unpriced()?;
        env.set_minting_account(Some(account_id(Principal::from_slice(&[77]), [0; 32])))?;
        env.poll()?;
        let info: InstanceInfo = query(&env.pic, env.event_horizon, "get_instance", ())?;
        assert!(info.observed_profile.is_none());
        assert!(!env.state()?.observed_bootstrapped);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn sns_non_default_minting_subaccount_fails_closed() -> Result<()> {
        let env = Env::new_sns_unpriced()?;
        env.set_minting_account(Some(account_id(env.cmc, numbered(1))))?;
        env.poll()?;
        let info: InstanceInfo = query(&env.pic, env.event_horizon, "get_instance", ())?;
        assert!(info.observed_profile.is_none());
        assert!(!env.state()?.observed_bootstrapped);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn sns_profile_failures_log_once_per_episode_and_recover() -> Result<()> {
        let unavailable = Env::new_sns_unpriced()?;
        unavailable.set_sns_unavailable(true)?;
        for _ in 0..3 {
            unavailable.poll()?;
        }
        assert_eq!(
            unavailable
                .public_logs()?
                .matches("SNS_ROOT_UNAVAILABLE")
                .count(),
            1
        );
        unavailable.set_sns_unavailable(false)?;
        unavailable.poll()?;
        assert!(query::<_, InstanceInfo>(
            &unavailable.pic,
            unavailable.event_horizon,
            "get_instance",
            (),
        )?
        .observed_profile
        .is_some());
        let invalid = Env::new_sns_unpriced()?;
        let root = invalid.sns_root.expect("SNS Root");
        invalid.set_sns_canisters(SnsCanisters {
            root: Some(root),
            ledger: Some(invalid.ledger),
            governance: Some(invalid.cmc),
        })?;
        for _ in 0..3 {
            invalid.poll()?;
        }
        assert_eq!(
            invalid
                .public_logs()?
                .matches("SNS_RELATION_INVALID")
                .count(),
            1
        );
        invalid.set_sns_canisters(SnsCanisters {
            root: Some(root),
            ledger: Some(invalid.observed_ledger),
            governance: Some(invalid.cmc),
        })?;
        invalid.poll()?;
        assert!(
            query::<_, InstanceInfo>(&invalid.pic, invalid.event_horizon, "get_instance", (),)?
                .observed_profile
                .is_some()
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn generic_non_sns_rejects_neuron_but_accepts_ordinary_subscription() -> Result<()> {
        let env = Env::new_two_ledgers()?;
        env.poll()?;
        assert!(
            query::<_, InstanceInfo>(&env.pic, env.event_horizon, "get_instance", ())?
                .observed_profile
                .expect("generic profile")
                .neuron_governance
                .is_none()
        );
        let before = env.state()?.subscriptions;
        env.admit_neuron(0, 1_000_000_000)?;
        assert_eq!(env.state()?.subscriptions, before);
        assert!(env
            .target_subscription(WatchTarget::NeuronNonce(0))?
            .is_none());
        env.admit(256, None, 1_000_000_000)?;
        assert!(env.subscription(256)?.is_some());
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn ordinary_u64_target_256_matches_only_big_endian_account() -> Result<()> {
        let env = Env::new_two_ledgers()?;
        env.poll()?;
        env.admit(256, None, 1_000_000_000)?;
        let source = account_id(Principal::from_slice(&[9]), [0; 32]);
        env.append_observed(
            source.clone(),
            account_id(env.subscriber, [0; 32]),
            99,
            None,
        )?;
        let matching_index = env.append_observed(
            source,
            account_id(env.subscriber, numbered(256)),
            123_456,
            None,
        )?;
        env.poll()?;
        env.wait_for_matches(&[PokeMatch {
            subject: env.subscriber,
            target: WatchTarget::Subaccount(256),
            first_block_index: matching_index,
            max_amount: candid::Nat::from(123_456u64),
        }])?;
        assert_eq!(
            query::<_, Vec<PokeMatch>>(&env.pic, env.subscriber, "debug_last_matches", ())?,
            vec![PokeMatch {
                subject: env.subscriber,
                target: WatchTarget::Subaccount(256),
                first_block_index: matching_index,
                max_amount: candid::Nat::from(123_456u64),
            }]
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn nns_neuron_range_is_prospective_and_reports_deterministic_maxima() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;
        let governance = Principal::from_text("rrkah-fqaaa-aaaaa-aaaaq-cai")?;
        env.append(
            account_id(Principal::from_slice(&[9]), [0; 32]),
            account_id(governance, neuron_staking(env.subscriber, 0)),
            999,
            None,
        )?;
        env.admit_neuron_range(0, 2, 2_000_000_000)?;
        for nonce in 0..=2 {
            assert!(env
                .target_subscription(WatchTarget::NeuronNonce(nonce))?
                .is_some());
        }
        assert_eq!(
            query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?,
            0
        );
        let nonce_two_index = env.append(
            account_id(Principal::from_slice(&[9]), [0; 32]),
            account_id(governance, neuron_staking(env.subscriber, 2)),
            200,
            None,
        )?;
        let nonce_zero_index = env.append(
            account_id(Principal::from_slice(&[9]), [0; 32]),
            account_id(governance, neuron_staking(env.subscriber, 0)),
            100,
            None,
        )?;
        env.poll()?;
        env.wait_for_pokes(1)?;
        assert_eq!(
            query::<_, Vec<PokeMatch>>(&env.pic, env.subscriber, "debug_last_matches", ())?,
            vec![
                PokeMatch {
                    subject: env.subscriber,
                    target: WatchTarget::NeuronNonce(0),
                    first_block_index: nonce_zero_index,
                    max_amount: candid::Nat::from(100u8),
                },
                PokeMatch {
                    subject: env.subscriber,
                    target: WatchTarget::NeuronNonce(2),
                    first_block_index: nonce_two_index,
                    max_amount: candid::Nat::from(200u16),
                },
            ]
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn sns_neuron_range_uses_verified_governance_owner() -> Result<()> {
        let env = Env::new_sns()?;
        env.poll()?;
        env.admit_neuron_range(0, 2, 2_000_000_000)?;
        let info: InstanceInfo = query(&env.pic, env.event_horizon, "get_instance", ())?;
        assert_eq!(
            info.observed_profile
                .expect("verified SNS profile")
                .neuron_governance,
            Some(env.cmc)
        );
        let state = env.state()?;
        assert!(state.admission_bootstrapped);
        assert!(state.observed_bootstrapped);
        for nonce in 0..=2 {
            assert!(env
                .target_subscription(WatchTarget::NeuronNonce(nonce))?
                .is_some());
        }
        let source = account_id(Principal::from_slice(&[9]), [0; 32]);
        let mut matching_indices = Vec::new();
        for (nonce, amount) in [(0, 10), (1, 20), (2, 30)] {
            matching_indices.push(env.append_observed(
                source.clone(),
                account_id(env.cmc, neuron_staking(env.subscriber, nonce)),
                amount,
                None,
            )?);
        }
        env.append_observed(
            source,
            account_id(env.subscriber, neuron_staking(env.subscriber, 1)),
            999,
            None,
        )?;
        env.poll()?;
        let expected = vec![
            PokeMatch {
                subject: env.subscriber,
                target: WatchTarget::NeuronNonce(0),
                first_block_index: matching_indices[0],
                max_amount: candid::Nat::from(10u8),
            },
            PokeMatch {
                subject: env.subscriber,
                target: WatchTarget::NeuronNonce(1),
                first_block_index: matching_indices[1],
                max_amount: candid::Nat::from(20u8),
            },
            PokeMatch {
                subject: env.subscriber,
                target: WatchTarget::NeuronNonce(2),
                first_block_index: matching_indices[2],
                max_amount: candid::Nat::from(30u8),
            },
        ];
        let observed = env.wait_for_matches(&expected)?;
        assert_eq!(
            observed.matches, expected,
            "only verified-governance-owned neuron transfers match"
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn generic_nat_amount_survives_end_to_end_poke() -> Result<()> {
        let env = Env::new_two_ledgers()?;
        env.poll()?;
        env.admit(256, None, 1_000_000_000)?;
        let amount = candid::Nat::from(18_446_744_073_709_551_616u128)
            * candid::Nat::from(1_000_000_000_000_000_000u128);
        let matching_index = env.append_observed_nat(
            account_id(Principal::from_slice(&[9]), [0; 32]),
            account_id(env.subscriber, numbered(256)),
            amount.clone(),
        )?;
        env.poll()?;
        env.wait_for_matches(&[PokeMatch {
            subject: env.subscriber,
            target: WatchTarget::Subaccount(256),
            first_block_index: matching_index,
            max_amount: amount.clone(),
        }])?;
        assert_eq!(
            query::<_, Vec<PokeMatch>>(&env.pic, env.subscriber, "debug_last_matches", ())?,
            vec![PokeMatch {
                subject: env.subscriber,
                target: WatchTarget::Subaccount(256),
                first_block_index: matching_index,
                max_amount: amount,
            }]
        );
        Ok(())
    }

    #[test]
    #[ignore = "replicated ICRC-3 replies with large arbitrary-precision amounts"]
    fn large_generic_nat_replacement_and_notification_do_not_strand_cursor() -> Result<()> {
        let env = Env::new_two_ledgers()?;
        env.poll()?;
        env.admit(7, None, 1_000_000_000)?;
        let source = account_id(Principal::from_slice(&[9]), [0; 32]);
        let target = account_id(env.subscriber, numbered(7));
        // Two real replicated fixture blocks exercise decode, comparison,
        // stable replacement, dispatch encoding, and later cleanup.
        let smaller = candid::Nat(candid::Nat::from(1u8).0 << (8 * 16_000));
        let larger = candid::Nat(candid::Nat::from(1u8).0 << (8 * 32_000));
        println!("large_nat: appending replacement blocks");
        let first = env.append_observed_nat(source.clone(), target.clone(), smaller)?;
        let second = env.append_observed_nat(source.clone(), target.clone(), larger.clone())?;
        println!("large_nat: polling replacement blocks");
        env.poll()?;
        assert_eq!(env.state()?.observed_next_block, second + 1);
        env.wait_for_matches(&[PokeMatch {
            subject: env.subscriber,
            target: WatchTarget::Subaccount(7),
            first_block_index: first,
            max_amount: larger,
        }])?;

        let huge = candid::Nat(candid::Nat::from(1u8).0 << (8 * 40_000));
        println!("large_nat: appending 40,000-byte amount");
        let large_block = env.append_observed_nat(source, target, huge.clone())?;
        let before = env.subscriber_observation()?.pokes;
        println!("large_nat: polling 40,000-byte amount");
        env.poll()?;
        assert_eq!(
            env.state()?.observed_next_block,
            large_block + 1,
            "logs={}",
            env.public_logs()?
        );
        env.wait_for_pokes(before + 1)?;
        assert_eq!(
            query::<_, Vec<PokeMatch>>(&env.pic, env.subscriber, "debug_last_matches", ())?,
            vec![PokeMatch {
                subject: env.subscriber,
                target: WatchTarget::Subaccount(7),
                first_block_index: large_block,
                max_amount: huge,
            }]
        );
        update::<_, bool>(
            &env.pic,
            env.event_horizon,
            "debug_delete_one_scratch_entry",
            (),
        )?;
        let logs = env.public_logs()?;
        assert!(logs.contains("SCRATCH_DELETE_INSTRUCTIONS"));
        println!(
            "{}",
            logs.lines()
                .rfind(|line| line.contains("SCRATCH_DELETE_INSTRUCTIONS"))
                .unwrap()
        );
        env.append_observed(
            account_id(Principal::from_slice(&[9]), [0; 32]),
            account_id(Principal::from_slice(&[8]), [0; 32]),
            1,
            None,
        )?;
        env.poll()?; // Delete the large scratch value before the next scan.
        assert_eq!(env.state()?.observed_next_block, large_block + 2);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn outbound_poke_retains_first_256_specific_targets() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;
        env.admit_range(0, 255, None, 2_000_000_000)?;
        env.admit(256, None, 1_000_000_000)?;
        let source = account_id(Principal::from_slice(&[9]), [0; 32]);
        let before = query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?;
        let mut matching_indices = Vec::new();
        for subaccount in 0..=256 {
            matching_indices.push(env.append(
                source.clone(),
                account_id(env.subscriber, numbered(subaccount)),
                subaccount + 1,
                None,
            )?);
        }
        let cost_before = env.pic.cycle_balance(env.event_horizon);
        env.poll()?;
        env.wait_for_pokes(before + 1)?;
        assert_eq!(
            query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?,
            before + 1
        );
        let matches =
            query::<_, Vec<PokeMatch>>(&env.pic, env.subscriber, "debug_last_matches", ())?;
        println!(
            "maximum_payload targets={} candid_bytes={} backend_cycles={} total_memory={}",
            matches.len(),
            encode_one(&matches)?.len(),
            cost_before.saturating_sub(env.pic.cycle_balance(env.event_horizon)),
            env.pic
                .canister_status(env.event_horizon, None)
                .map_err(|e| anyhow!("status: {e:?}"))?
                .memory_size
        );
        assert_eq!(matches.len(), 256);
        assert_eq!(
            targets(&matches),
            (0..256).map(WatchTarget::Subaccount).collect::<Vec<_>>()
        );
        for (matched, index) in matches.iter().zip(&matching_indices) {
            assert_eq!(matched.first_block_index, *index);
        }
        assert_eq!(matches[255].max_amount, candid::Nat::from(256u16));
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn loosened_threshold_reports_largest_transfer_for_local_prefilter() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;
        env.admit(7, Some("0.01"), 1_000_000_000)?;
        assert_eq!(
            env.subscription(7)?.expect("thresholded").minimum_units,
            candid::Nat::from(1_000_000u64)
        );
        env.admit(7, None, 1_000_000_000)?;
        assert_eq!(
            env.subscription(7)?.expect("loosened").minimum_units,
            candid::Nat::from(0u8)
        );
        let source = account_id(Principal::from_slice(&[9]), [0; 32]);
        let mut matching_indices = Vec::new();
        for amount in [100_000, 2_000_000, 500_000] {
            matching_indices.push(env.append(
                source.clone(),
                account_id(env.subscriber, numbered(7)),
                amount,
                None,
            )?);
        }
        env.poll()?;
        env.wait_for_matches(&[PokeMatch {
            subject: env.subscriber,
            target: WatchTarget::Subaccount(7),
            first_block_index: matching_indices[0],
            max_amount: candid::Nat::from(2_000_000u64),
        }])?;
        assert_eq!(
            query::<_, Vec<PokeMatch>>(&env.pic, env.subscriber, "debug_last_matches", ())?,
            vec![PokeMatch {
                subject: env.subscriber,
                target: WatchTarget::Subaccount(7),
                first_block_index: matching_indices[0],
                max_amount: candid::Nat::from(2_000_000u64),
            }]
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn same_wasm_supports_icp_generic_and_verified_sns_modes() -> Result<()> {
        let env = Env::new_two_ledgers()?;
        env.poll()?; // prospective bootstrap for both logs
        let info: InstanceInfo = query(&env.pic, env.event_horizon, "get_instance", ())?;
        assert_eq!(info.observed_ledger, env.observed_ledger);
        assert_eq!(info.icp_ledger, env.ledger);
        env.admit(7, Some("0.00000001"), 1_000_000_000)?;
        let before = query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?;
        env.append(
            account_id(Principal::from_slice(&[9]), [0; 32]),
            account_id(env.subscriber, numbered(7)),
            1,
            None,
        )?;
        env.poll()?;
        for _ in 0..5 {
            env.pic.tick();
        }
        assert_eq!(
            query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?,
            before,
            "unrelated ICP activity is not observed-token activity"
        );
        let matching_index = env.append_observed(
            account_id(Principal::from_slice(&[9]), [0; 32]),
            account_id(env.subscriber, numbered(7)),
            1,
            None,
        )?;
        env.poll()?;
        env.wait_for_matches(&[PokeMatch {
            subject: env.subscriber,
            target: WatchTarget::Subaccount(7),
            first_block_index: matching_index,
            max_amount: candid::Nat::from(1u8),
        }])?;
        assert_eq!(
            targets(&query::<_, Vec<PokeMatch>>(
                &env.pic,
                env.subscriber,
                "debug_last_matches",
                (),
            )?),
            vec![WatchTarget::Subaccount(7)]
        );

        env.set_balance(100_000_000)?;
        env.fund()?;
        assert_eq!(
            query::<_, u64>(&env.pic, env.ledger, "debug_accepted_legacy_transfers", ())?,
            1,
            "funding calls only the injected ICP ledger"
        );
        assert_eq!(
            query::<_, u64>(
                &env.pic,
                env.observed_ledger,
                "debug_accepted_legacy_transfers",
                ()
            )?,
            0
        );

        let second = env.pic.create_canister();
        env.pic.add_cycles(second, 200_000_000_000_000);
        let bytes = wasm(&EVENT_HORIZON_WASM, "event-horizon", Some("debug_api"))?;
        let hash_a = sha2::Sha256::digest(&bytes);
        let hash_b = sha2::Sha256::digest(&bytes);
        assert_eq!(hash_a, hash_b);
        env.pic.install_canister(
            second,
            bytes,
            encode_one(DebugInitArgs {
                observed_ledger: env.ledger,
                icp_ledger: env.ledger,
                cmc_canister: env.cmc,
                historian_canister: env.historian,
                faucet_canister: env.faucet,
                surplus_canister: None,
                sns_root: None,
            })?,
            None,
        );
        let second_info: InstanceInfo = query(&env.pic, second, "get_instance", ())?;
        assert_eq!(second_info.observed_ledger, env.ledger);
        assert_eq!(second_info.icp_ledger, env.ledger);

        let sns = Env::new_sns()?;
        sns.poll()?;
        let sns_info: InstanceInfo = query(&sns.pic, sns.event_horizon, "get_instance", ())?;
        assert_eq!(sns_info.sns_root, sns.sns_root);
        assert_eq!(
            sns_info
                .observed_profile
                .expect("verified SNS profile")
                .neuron_governance,
            Some(sns.cmc)
        );
        assert_eq!(
            sha2::Sha256::digest(wasm(
                &EVENT_HORIZON_WASM,
                "event-horizon",
                Some("debug_api")
            )?),
            hash_a,
            "all three modes use the same cached backend bytes"
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn icp_instance_uses_one_page_read_for_both_roles() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;
        env.append(
            account_id(Principal::from_slice(&[9]), [0; 32]),
            account_id(Principal::from_slice(&[8]), [0; 32]),
            1,
            None,
        )?;
        let before = query::<_, u64>(
            &env.pic,
            env.event_horizon,
            "debug_legacy_query_blocks_calls",
            (),
        )?;
        env.poll()?;
        let after = query::<_, u64>(
            &env.pic,
            env.event_horizon,
            "debug_legacy_query_blocks_calls",
            (),
        )?;
        assert_eq!(
            after - before,
            1,
            "one legacy query_blocks page feeds admission and observed processing"
        );
        assert_eq!(
            env.state()?.admission_next_block,
            env.state()?.observed_next_block
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn canonical_icp_mock_does_not_expose_icrc3() -> Result<()> {
        let env = Env::new()?;
        let result = env.pic.query_call(
            env.ledger,
            Principal::anonymous(),
            "icrc3_supported_block_types",
            encode_one(())?,
        );
        assert!(
            result.is_err(),
            "canonical ICP fixture must reject ICRC-3 methods"
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn generic_profile_requires_icrc1_icrc3_and_1xfer_but_not_2xfer() -> Result<()> {
        for capabilities in [
            DebugCapabilities {
                advertises_icrc1: false,
                advertises_icrc3: true,
                advertises_1xfer: true,
            },
            DebugCapabilities {
                advertises_icrc1: true,
                advertises_icrc3: false,
                advertises_1xfer: true,
            },
            DebugCapabilities {
                advertises_icrc1: true,
                advertises_icrc3: true,
                advertises_1xfer: false,
            },
        ] {
            let env = Env::new_two_ledgers()?;
            env.set_observed_capabilities(capabilities)?;
            env.poll()?;
            let info: InstanceInfo = query(&env.pic, env.event_horizon, "get_instance", ())?;
            assert!(info.observed_profile.is_none());
            assert!(env.state()?.admission_bootstrapped);
            assert!(!env.state()?.observed_bootstrapped);
        }

        let env = Env::new_two_ledgers()?;
        env.set_observed_profile(DebugProfile {
            symbol: "IO".into(),
            decimals: 18,
            supports_2xfer: false,
        })?;
        env.poll()?;
        let info: InstanceInfo = query(&env.pic, env.event_horizon, "get_instance", ())?;
        let profile = info
            .observed_profile
            .expect("optional 2xfer must not block readiness");
        assert_eq!(profile.symbol, "IO");
        assert_eq!(profile.decimals, 18);
        assert!(!profile.supports_icrc2_transfer_from);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn reserve_protection_does_not_mutate_cursors_or_log_remote_outages() -> Result<()> {
        let wasm = wasm(&EVENT_HORIZON_WASM, "event-horizon", Some("debug_api"))?;
        for separate_observed in [false, true] {
            let env = Env::with_event_horizon_wasm_and_surplus_mode(
                wasm.clone(),
                900_000_000_000,
                false,
                separate_observed,
                false,
            )?;
            let before = env.state()?;
            env.poll()?;
            let after = env.state()?;
            assert_eq!(after.admission_bootstrapped, before.admission_bootstrapped);
            assert_eq!(after.admission_next_block, before.admission_next_block);
            assert_eq!(after.observed_bootstrapped, before.observed_bootstrapped);
            assert_eq!(after.observed_next_block, before.observed_next_block);
            let logs = env
                .pic
                .fetch_canister_logs(env.event_horizon, Principal::anonymous())
                .map_err(|error| anyhow!("fetch canister logs: {error:?}"))?;
            let text = logs
                .into_iter()
                .map(|record| String::from_utf8_lossy(&record.content).into_owned())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(!text.contains("OBSERVED_LEDGER_UNAVAILABLE"), "{text}");
            assert!(!text.contains("ICP_ADMISSION_LEDGER_UNAVAILABLE"), "{text}");
            assert!(!text.contains("SHARED_ICP_LEDGER_UNAVAILABLE"), "{text}");
        }
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn fresh_profile_failure_preserves_prospective_icp_admission_start() -> Result<()> {
        let env = Env::new_two_ledgers()?;
        env.set_observed_profile_available(false)?;
        env.poll()?;
        let parked = env.state()?;
        assert!(parked.admission_bootstrapped);
        assert!(!parked.observed_bootstrapped);

        let compact = env.subscriber.to_text().replace('-', "");
        let memo = format!("{compact}.7:0.00000001").into_bytes();
        env.set_route(memo.clone(), 1_000_000_000)?;
        env.append(
            account_id(env.faucet, [0; 32]),
            account_id(env.event_horizon, [0; 32]),
            1,
            Some(memo),
        )?;
        env.poll()?;
        assert_eq!(
            env.state()?.admission_next_block,
            parked.admission_next_block
        );

        env.set_observed_profile_available(true)?;
        env.poll()?;
        assert!(
            env.subscription(7)?.is_some(),
            "parked payout must be admitted after readiness"
        );
        let matching_index = env.append_observed(
            account_id(Principal::from_slice(&[99]), [0; 32]),
            account_id(env.subscriber, numbered(7)),
            1,
            None,
        )?;
        env.poll()?;
        env.wait_for_matches(&[PokeMatch {
            subject: env.subscriber,
            target: WatchTarget::Subaccount(7),
            first_block_index: matching_index,
            max_amount: candid::Nat::from(1u8),
        }])?;
        assert_eq!(
            query::<_, Vec<PokeMatch>>(&env.pic, env.subscriber, "debug_last_matches", ())?,
            vec![PokeMatch {
                subject: env.subscriber,
                target: WatchTarget::Subaccount(7),
                first_block_index: matching_index,
                max_amount: candid::Nat::from(1u8),
            }]
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn notifier_bootstraps_admission_during_observed_profile_outage() -> Result<()> {
        let env = Env::new_two_ledgers()?;
        let pic = &env.pic;
        let generic = env.install_debug_reader(env.observed_ledger, Some(env.event_horizon))?;
        let poll = || update::<_, ()>(pic, generic, "debug_poll_once", ());
        let state = || query::<_, DebugState>(pic, generic, "debug_state", ());

        env.set_observed_profile_available(false)?;
        poll()?;
        let parked = state()?;
        assert!(parked.admission_bootstrapped);
        assert!(!parked.observed_bootstrapped);

        let memo = format!("{}.7", env.subscriber.to_text().replace('-', "")).into_bytes();
        update::<_, ()>(
            pic,
            env.historian,
            "debug_set_route",
            SetRoute {
                destination_canister_id: generic,
                memo: memo.clone(),
                total_e8s: 1_000_000_000,
            },
        )?;
        env.append(
            account_id(env.faucet, [0; 32]),
            account_id(generic, [0; 32]),
            1,
            Some(memo),
        )?;
        pic.advance_time(std::time::Duration::from_secs(301));
        poll()?;
        assert_eq!(state()?.admission_next_block, parked.admission_next_block);
        assert_eq!(state()?.subscriptions, 0);

        env.set_observed_profile_available(true)?;
        poll()?;
        let recovered = state()?;
        assert!(recovered.observed_bootstrapped);
        assert_eq!(
            recovered.admission_next_block,
            parked.admission_next_block + 1
        );
        assert_eq!(recovered.subscriptions, 1);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn shared_cursor_divergence_fails_closed_without_rewind_or_fetch() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;
        let before_calls = query::<_, u64>(
            &env.pic,
            env.event_horizon,
            "debug_legacy_query_blocks_calls",
            (),
        )?;
        env.set_cursors(DebugCursorArgs {
            admission_bootstrapped: true,
            admission_next_block: 3,
            observed_bootstrapped: true,
            observed_next_block: 4,
        })?;
        env.poll()?;
        let state = env.state()?;
        assert_eq!(
            (state.admission_next_block, state.observed_next_block),
            (3, 4)
        );
        assert_eq!(
            query::<_, u64>(
                &env.pic,
                env.event_horizon,
                "debug_legacy_query_blocks_calls",
                ()
            )?,
            before_calls
        );
        assert_eq!(
            query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?,
            0
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn shared_icp_scan_applies_admission_in_legacy_block_order() -> Result<()> {
        let earlier_transfer = Env::new()?;
        earlier_transfer.poll()?;
        let compact = earlier_transfer.subscriber.to_text().replace('-', "");
        let memo = format!("{compact}.7").into_bytes();
        earlier_transfer.set_route(memo.clone(), 1_000_000_000)?;
        earlier_transfer.append(
            account_id(Principal::from_slice(&[9]), [0; 32]),
            account_id(earlier_transfer.subscriber, numbered(7)),
            1,
            None,
        )?;
        earlier_transfer.append(
            account_id(earlier_transfer.faucet, [0; 32]),
            account_id(earlier_transfer.event_horizon, [0; 32]),
            1,
            Some(memo),
        )?;
        earlier_transfer.poll()?;
        for _ in 0..5 {
            earlier_transfer.pic.tick();
        }
        assert!(earlier_transfer.subscription(7)?.is_some());
        assert_eq!(
            query::<_, u64>(
                &earlier_transfer.pic,
                earlier_transfer.subscriber,
                "debug_pokes",
                ()
            )?,
            0,
            "a transfer before its admission must not match retroactively"
        );

        let later_transfer = Env::new()?;
        later_transfer.poll()?;
        let compact = later_transfer.subscriber.to_text().replace('-', "");
        let memo = format!("{compact}.7").into_bytes();
        later_transfer.set_route(memo.clone(), 1_000_000_000)?;
        later_transfer.append(
            account_id(later_transfer.faucet, [0; 32]),
            account_id(later_transfer.event_horizon, [0; 32]),
            1,
            Some(memo),
        )?;
        let matching_index = later_transfer.append(
            account_id(Principal::from_slice(&[9]), [0; 32]),
            account_id(later_transfer.subscriber, numbered(7)),
            1,
            None,
        )?;
        later_transfer.poll()?;
        later_transfer.wait_for_matches(&[PokeMatch {
            subject: later_transfer.subscriber,
            target: WatchTarget::Subaccount(7),
            first_block_index: matching_index,
            max_amount: candid::Nat::from(1u8),
        }])?;
        assert_eq!(
            query::<_, Vec<PokeMatch>>(
                &later_transfer.pic,
                later_transfer.subscriber,
                "debug_last_matches",
                ()
            )?,
            vec![PokeMatch {
                subject: later_transfer.subscriber,
                target: WatchTarget::Subaccount(7),
                first_block_index: matching_index,
                max_amount: candid::Nat::from(1u8),
            }]
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn transfer_from_global_other_and_malformed_retry_semantics() -> Result<()> {
        let env = Env::new_two_ledgers()?;
        env.poll()?;
        env.admit(7, None, 1_000_000_000)?;
        env.admit_global(GLOBAL_BASE_E8S)?;
        let matching_index = env.append_observed_transfer_from(
            account_id(Principal::from_slice(&[9]), [0; 32]),
            account_id(env.subscriber, numbered(7)),
            1,
        )?;
        env.poll()?;
        env.wait_for_matches(&[PokeMatch {
            subject: env.subscriber,
            target: WatchTarget::Subaccount(7),
            first_block_index: matching_index,
            max_amount: candid::Nat::from(1u8),
        }])?;
        assert_eq!(
            query::<_, Vec<PokeMatch>>(&env.pic, env.subscriber, "debug_last_matches", ())?,
            vec![PokeMatch {
                subject: env.subscriber,
                target: WatchTarget::Subaccount(7),
                first_block_index: matching_index,
                max_amount: candid::Nat::from(1u8),
            }]
        );
        update::<_, u64>(
            &env.pic,
            env.observed_ledger,
            "debug_append_other",
            "3approve".to_string(),
        )?;
        let pokes = query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?;
        env.poll()?;
        env.wait_for_pokes(pokes + 1)?;
        assert!(
            query::<_, Vec<PokeMatch>>(&env.pic, env.subscriber, "debug_last_matches", ())?
                .is_empty()
        );
        let before = env.state()?.observed_next_block;
        update::<_, u64>(
            &env.pic,
            env.observed_ledger,
            "debug_append_malformed_transfer",
            (),
        )?;
        env.poll()?;
        assert_eq!(env.state()?.observed_next_block, before);
        env.poll()?;
        assert_eq!(env.state()?.observed_next_block, before);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn icrc_prefix_cursor_survives_a_late_malformed_block() -> Result<()> {
        for archived in [false, true] {
            let env = Env::new_two_ledgers()?;
            env.poll()?;
            env.admit(7, None, 1_000_000_000)?;
            let source = account_id(Principal::from_slice(&[91]), [0; 32]);
            let matching_index = env.append_observed(
                source.clone(),
                account_id(env.subscriber, numbered(7)),
                1,
                None,
            )?;
            update::<_, u64>(
                &env.pic,
                env.observed_ledger,
                "debug_append_malformed_transfer",
                (),
            )?;
            if archived {
                update::<_, ()>(
                    &env.pic,
                    env.observed_ledger,
                    "debug_set_first_local_block",
                    matching_index + 2,
                )?;
            }
            let before = env.state()?.observed_next_block;
            let pokes = query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?;
            env.poll()?;
            // The valid first block is a committed prefix. Its unfinished
            // notification hint may be abandoned after the later failure.
            assert_eq!(env.state()?.observed_next_block, before + 1);
            assert_eq!(
                query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?,
                pokes
            );

            update::<_, ()>(
                &env.pic,
                env.observed_ledger,
                "debug_repair_last_transfer",
                Append {
                    from: source.clone(),
                    to: account_id(Principal::from_slice(&[92]), [0; 32]),
                    amount_e8s: 1,
                    icrc1_memo: None,
                },
            )?;
            let next_matching_index =
                env.append_observed(source, account_id(env.subscriber, numbered(7)), 1, None)?;
            env.poll()?;
            env.wait_for_pokes(pokes + 1)?;
            assert_eq!(
                query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?,
                pokes + 1
            );
            assert_eq!(
                query::<_, Vec<PokeMatch>>(&env.pic, env.subscriber, "debug_last_matches", ())?,
                vec![PokeMatch {
                    subject: env.subscriber,
                    target: WatchTarget::Subaccount(7),
                    first_block_index: next_matching_index,
                    max_amount: candid::Nat::from(1u8),
                }]
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn archived_non_transfer_activity_pokes_a_global_subscriber() -> Result<()> {
        let env = Env::new_two_ledgers()?;
        env.poll()?;
        env.admit_global(GLOBAL_BASE_E8S)?;
        update::<_, u64>(
            &env.pic,
            env.observed_ledger,
            "debug_append_other",
            "3approve".to_string(),
        )?;
        update::<_, ()>(
            &env.pic,
            env.observed_ledger,
            "debug_set_first_local_block",
            1u64,
        )?;
        let before = env.subscriber_observation()?.pokes;
        env.poll()?;
        let received = env.wait_for_pokes(before + 1)?;
        assert!(received.global_activity);
        assert!(received.matches.is_empty());
        assert_eq!(received.last_caller, Some(env.event_horizon));
        assert_eq!(env.state()?.observed_next_block, 1);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn distinct_ledger_admission_is_not_retroactive_within_a_poll() -> Result<()> {
        let env = Env::new_two_ledgers()?;
        env.poll()?;
        let compact = env.subscriber.to_text().replace('-', "");
        let memo = format!("{compact}.7").into_bytes();
        env.append_observed(
            account_id(Principal::from_slice(&[93]), [0; 32]),
            account_id(env.subscriber, numbered(7)),
            1,
            None,
        )?;
        env.set_route(memo.clone(), 1_000_000_000)?;
        env.append(
            account_id(env.faucet, [0; 32]),
            account_id(env.event_horizon, [0; 32]),
            1,
            Some(memo),
        )?;
        env.poll()?;
        for _ in 0..5 {
            env.pic.tick()
        }
        assert!(env.subscription(7)?.is_some());
        assert_eq!(
            query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?,
            0
        );

        env.append_observed(
            account_id(Principal::from_slice(&[94]), [0; 32]),
            account_id(env.subscriber, numbered(7)),
            1,
            None,
        )?;
        env.poll()?;
        env.wait_for_pokes(1)?;
        assert_eq!(
            query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?,
            1
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn distinct_stream_failures_do_not_suppress_the_other_stream() -> Result<()> {
        let env = Env::new_two_ledgers()?;
        env.poll()?;

        let observed_failure_cursor = env.state()?.observed_next_block;
        let observed_calls_before = query::<_, u64>(
            &env.pic,
            env.event_horizon,
            "debug_icrc3_get_blocks_calls",
            (),
        )?;
        let compact = env.subscriber.to_text().replace('-', "");
        let memo = format!("{compact}.7").into_bytes();
        env.set_route(memo.clone(), 1_000_000_000)?;
        env.append(
            account_id(env.faucet, [0; 32]),
            account_id(env.event_horizon, [0; 32]),
            1,
            Some(memo),
        )?;
        update::<_, u64>(
            &env.pic,
            env.observed_ledger,
            "debug_append_malformed_transfer",
            (),
        )?;
        update::<_, ()>(
            &env.pic,
            env.observed_ledger,
            "debug_set_first_local_block",
            1u64,
        )?;
        env.poll()?;
        assert_eq!(
            env.state()?.observed_next_block,
            observed_failure_cursor,
            "malformed generic transfer must fail at its cursor"
        );
        assert!(
            query::<_, u64>(
                &env.pic,
                env.event_horizon,
                "debug_icrc3_get_blocks_calls",
                (),
            )? > observed_calls_before,
            "the observed request must actually be attempted"
        );
        assert!(env
            .public_logs()?
            .contains("OBSERVED_LEDGER_UNAVAILABLE account is not an array"));
        assert!(
            env.subscription(7)?.is_some(),
            "admission must survive observed failure"
        );

        update::<_, ()>(
            &env.pic,
            env.observed_ledger,
            "debug_repair_last_transfer",
            Append {
                from: account_id(Principal::from_slice(&[96]), [0; 32]),
                to: account_id(Principal::from_slice(&[97]), [0; 32]),
                amount_e8s: 1,
                icrc1_memo: None,
            },
        )?;

        // First recover the observed failure episode, then force a real legacy
        // query rejection at the exact admission cursor.
        env.poll()?;
        let admission_failure_cursor = env.state()?.admission_next_block;
        let admission_calls_before = query::<_, u64>(
            &env.pic,
            env.event_horizon,
            "debug_legacy_query_blocks_calls",
            (),
        )?;
        env.set_legacy_reject_starts(vec![admission_failure_cursor])?;
        let pokes_before = env.subscriber_observation()?.pokes;
        let matching_index = env.append_observed(
            account_id(Principal::from_slice(&[95]), [0; 32]),
            account_id(env.subscriber, numbered(7)),
            1,
            None,
        )?;
        env.poll()?;
        assert_eq!(env.state()?.admission_next_block, admission_failure_cursor);
        assert_eq!(
            query::<_, u64>(
                &env.pic,
                env.event_horizon,
                "debug_legacy_query_blocks_calls",
                (),
            )? - admission_calls_before,
            1,
            "the rejected legacy request must actually be attempted"
        );
        assert!(env
            .public_logs()?
            .contains("ICP_ADMISSION_LEDGER_UNAVAILABLE query_blocks transport"));
        env.wait_for_pokes(pokes_before + 1)?;
        assert_eq!(
            env.subscriber_observation()?.matches,
            vec![PokeMatch {
                subject: env.subscriber,
                target: WatchTarget::Subaccount(7),
                first_block_index: matching_index,
                max_amount: candid::Nat::from(1u8),
            }]
        );

        // Clear the deliberate rejection and complete one successful scan so a
        // later no-progress failure starts a distinct sparse-log episode.
        env.set_legacy_reject_starts(vec![])?;
        env.poll()?;
        let no_progress_cursor = env.state()?.admission_next_block;
        env.append_ledger_batch(DebugBatchKind::Irrelevant, 1)?;
        update::<_, ()>(
            &env.pic,
            env.ledger,
            "debug_set_first_local_block",
            no_progress_cursor + 1,
        )?;
        update::<_, ()>(&env.pic, env.ledger, "debug_suppress_archive_info", true)?;
        let no_progress_calls_before = query::<_, u64>(
            &env.pic,
            env.event_horizon,
            "debug_legacy_query_blocks_calls",
            (),
        )?;
        env.poll()?;
        assert_eq!(env.state()?.admission_next_block, no_progress_cursor);
        assert_eq!(
            query::<_, u64>(
                &env.pic,
                env.event_horizon,
                "debug_legacy_query_blocks_calls",
                (),
            )? - no_progress_calls_before,
            1
        );
        assert!(env
            .public_logs()?
            .contains("ICP_ADMISSION_LEDGER_UNAVAILABLE no blocks or covering archive callback"));
        // Make the same ICP position discoverable, but leave its archive
        // temporarily empty. Generic matching still completes and dispatches.
        env.set_legacy_reject_starts(vec![])?;
        update::<_, ()>(&env.pic, env.ledger, "debug_suppress_archive_info", false)?;
        let archive = env.archive(env.ledger, no_progress_cursor + 1)?;
        update::<_, ()>(&env.pic, archive, "debug_set_archive_reply_limit", 0u64)?;
        let matching_index = env.append_observed(
            account_id(Principal::from_slice(&[95]), [0; 32]),
            account_id(env.subscriber, numbered(7)),
            2,
            None,
        )?;
        env.poll()?;
        assert_eq!(env.state()?.admission_next_block, no_progress_cursor);
        assert_eq!(env.state()?.observed_next_block, matching_index + 1);
        assert_eq!(
            env.wait_for_matches(&[PokeMatch {
                subject: env.subscriber,
                target: WatchTarget::Subaccount(7),
                first_block_index: matching_index,
                max_amount: 2u8.into(),
            }])?
            .last_caller,
            Some(env.event_horizon)
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn admission_requires_faucet_and_complete_ten_icp_historian_evidence() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;
        let compact = env.subscriber.to_text().replace('-', "");
        let memo = format!("{compact}.7").into_bytes();
        env.set_route(memo.clone(), 999_999_999)?;
        env.append(
            account_id(env.faucet, [0; 32]),
            account_id(env.event_horizon, [0; 32]),
            1,
            Some(memo.clone()),
        )?;
        env.poll()?;
        assert!(
            env.subscription(7)?.is_none(),
            "below 10 ICP does not admit"
        );

        env.set_route(memo.clone(), 1_000_000_000)?;
        update::<_, ()>(&env.pic, env.historian, "debug_set_complete", false)?;
        env.append(
            account_id(env.faucet, [0; 32]),
            account_id(env.event_horizon, [0; 32]),
            1,
            Some(memo.clone()),
        )?;
        env.poll()?;
        assert!(
            env.subscription(7)?.is_none(),
            "incomplete Historian does not admit"
        );

        update::<_, ()>(&env.pic, env.historian, "debug_set_complete", true)?;
        update::<_, ()>(&env.pic, env.historian, "debug_set_fault", true)?;
        env.append(
            account_id(env.faucet, [0; 32]),
            account_id(env.event_horizon, [0; 32]),
            1,
            Some(memo.clone()),
        )?;
        env.poll()?;
        assert!(
            env.subscription(7)?.is_none(),
            "faulted Historian does not admit"
        );

        update::<_, ()>(&env.pic, env.historian, "debug_set_fault", false)?;
        let stranger = Principal::from_slice(&[99]);
        env.append(
            account_id(stranger, [0; 32]),
            account_id(env.event_horizon, [0; 32]),
            1,
            Some(memo.clone()),
        )?;
        env.poll()?;
        assert!(
            env.subscription(7)?.is_none(),
            "non-Faucet transfer never admits"
        );

        env.append(
            account_id(env.faucet, [0; 32]),
            account_id(Principal::from_slice(&[77]), [0; 32]),
            1,
            Some(memo.clone()),
        )?;
        env.poll()?;
        assert!(
            env.subscription(7)?.is_none(),
            "payout to the wrong destination never admits"
        );

        env.set_route(memo.clone(), 0)?;
        update::<_, ()>(
            &env.pic,
            env.historian,
            "debug_set_route",
            SetRoute {
                destination_canister_id: Principal::from_slice(&[77]),
                memo: memo.clone(),
                total_e8s: 1_000_000_000,
            },
        )?;
        env.append(
            account_id(env.faucet, [0; 32]),
            account_id(env.event_horizon, [0; 32]),
            1,
            Some(memo.clone()),
        )?;
        env.poll()?;
        assert!(
            env.subscription(7)?.is_none(),
            "Historian evidence for a different destination is not exact"
        );

        env.set_route(memo.clone(), 1_000_000_000)?;
        env.append(
            account_id(env.faucet, [0; 32]),
            account_id(env.event_horizon, [0; 32]),
            1,
            Some(memo),
        )?;
        env.poll()?;
        assert!(
            env.subscription(7)?.is_some(),
            "later perpetual payout admits after evidence recovers"
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn historian_outage_does_not_halt_observation_or_create_admission_retry() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;
        env.admit(7, None, 1_000_000_000)?;
        let compact = env.subscriber.to_text().replace('-', "");
        let memo = format!("{compact}.8").into_bytes();
        env.set_route(memo.clone(), 1_000_000_000)?;
        update::<_, ()>(&env.pic, env.historian, "debug_set_fault", true)?;
        env.append(
            account_id(env.faucet, [0; 32]),
            account_id(env.event_horizon, [0; 32]),
            1,
            Some(memo.clone()),
        )?;
        let matching_index = env.append(
            account_id(Principal::from_slice(&[9]), [0; 32]),
            account_id(env.subscriber, numbered(7)),
            41,
            None,
        )?;
        let pokes_before = env.subscriber_observation()?.pokes;

        env.poll()?;

        env.wait_for_pokes(pokes_before + 1)?;
        assert_eq!(
            env.subscriber_observation()?.matches,
            vec![PokeMatch {
                subject: env.subscriber,
                target: WatchTarget::Subaccount(7),
                first_block_index: matching_index,
                max_amount: candid::Nat::from(41u8),
            }]
        );
        assert!(env.subscription(8)?.is_none());

        update::<_, ()>(&env.pic, env.historian, "debug_set_fault", false)?;
        env.poll()?;
        assert!(
            env.subscription(8)?.is_none(),
            "recovery alone must not create an admission retry"
        );
        env.append(
            account_id(env.faucet, [0; 32]),
            account_id(env.event_horizon, [0; 32]),
            1,
            Some(memo),
        )?;
        env.poll()?;
        assert!(env.subscription(8)?.is_some());
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn range_admission_uses_exact_route_source_and_twenty_icp_tier() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;
        let compact = env.subscriber.to_text().replace('-', "");
        let memo = format!("{compact}.7-18").into_bytes();

        env.admit_range(7, 18, None, 1_999_999_999)?;
        assert_eq!(env.state()?.subscriptions, 0, "range tier rejects N-1 e8s");

        env.set_route(memo.clone(), 2_000_000_000)?;
        env.append(
            account_id(Principal::from_slice(&[99]), [0; 32]),
            account_id(env.event_horizon, [0; 32]),
            1,
            Some(memo.clone()),
        )?;
        env.poll()?;
        assert_eq!(
            env.state()?.subscriptions,
            0,
            "non-Faucet source cannot admit"
        );

        env.append(
            account_id(env.faucet, [0; 32]),
            account_id(env.event_horizon, [0; 32]),
            1,
            Some(memo),
        )?;
        env.poll()?;
        assert_eq!(
            env.state()?.subscriptions,
            12,
            "later cumulative payout admits"
        );

        for invalid in [format!("{compact}.10-9"), format!("{compact}.7-7")] {
            let invalid = invalid.into_bytes();
            env.set_route(invalid.clone(), 10_000_000_000)?;
            env.append(
                account_id(env.faucet, [0; 32]),
                account_id(env.event_horizon, [0; 32]),
                1,
                Some(invalid),
            )?;
            env.poll()?;
        }
        assert_eq!(
            env.state()?.subscriptions,
            12,
            "reverse and degenerate ranges are never normalized or admitted"
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn maximum_range_expands_256_entries_and_remains_healthy() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;
        let status_before = env
            .pic
            .canister_status(env.event_horizon, None)
            .map_err(|error| anyhow!("status before maximum range: {error:?}"))?;
        let cycles_before = env.pic.cycle_balance(env.event_horizon);

        env.admit_range(0, 255, None, 2_000_000_000)?;
        let cycles_after = env.pic.cycle_balance(env.event_horizon);
        let status_after = env
            .pic
            .canister_status(env.event_horizon, None)
            .map_err(|error| anyhow!("status after maximum range: {error:?}"))?;
        assert_eq!(env.state()?.subscriptions, 256);
        for subaccount in 0..=255u8 {
            let subscription = env
                .subscription(subaccount.into())?
                .expect("expanded account exists");
            assert_eq!(
                subscription.target,
                WatchTarget::Subaccount(subaccount.into())
            );
            assert_eq!(subscription.minimum_units, candid::Nat::from(0u8));
        }
        println!(
            "maximum_range_resource cycles_consumed={} stable_memory_before={} stable_memory_after={} total_memory_before={} total_memory_after={}",
            cycles_before.saturating_sub(cycles_after),
            status_before.memory_metrics.stable_memory_size,
            status_after.memory_metrics.stable_memory_size,
            status_before.memory_size,
            status_after.memory_size,
        );

        let source = account_id(Principal::from_slice(&[9]), [0; 32]);
        let mut matching_indices = Vec::new();
        for subaccount in [0, 128, 255] {
            matching_indices.push(env.append(
                source.clone(),
                account_id(env.subscriber, numbered(subaccount)),
                1,
                None,
            )?);
        }
        env.poll()?;
        env.wait_for_pokes(1)?;
        assert_eq!(
            query::<_, Vec<PokeMatch>>(&env.pic, env.subscriber, "debug_last_matches", ())?,
            vec![
                PokeMatch {
                    subject: env.subscriber,
                    target: WatchTarget::Subaccount(0),
                    first_block_index: matching_indices[0],
                    max_amount: candid::Nat::from(1u8)
                },
                PokeMatch {
                    subject: env.subscriber,
                    target: WatchTarget::Subaccount(128),
                    first_block_index: matching_indices[1],
                    max_amount: candid::Nat::from(1u8)
                },
                PokeMatch {
                    subject: env.subscriber,
                    target: WatchTarget::Subaccount(255),
                    first_block_index: matching_indices[2],
                    max_amount: candid::Nat::from(1u8)
                },
            ]
        );

        env.upgrade_same_debug_wasm()?;
        assert_eq!(env.state()?.subscriptions, 256);
        assert!(env.subscription(255)?.is_some());
        Ok(())
    }

    #[test]
    #[ignore = "builds debug Wasm and measures a maximum declaration over a populated stable map"]
    fn maximum_range_publication_with_8192_existing_relations() -> Result<()> {
        let env = Env::new()?;
        env.price_once()?;
        env.poll()?;
        env.seed_subscribers("specific", 8192)?;
        let before = env.pic.cycle_balance(env.event_horizon);
        let status_before = env
            .pic
            .canister_status(env.event_horizon, None)
            .map_err(|error| anyhow!("status before populated admission: {error:?}"))?;
        env.admit_range(0, 255, None, 2_000_000_000)?;
        let status_after = env
            .pic
            .canister_status(env.event_horizon, None)
            .map_err(|error| anyhow!("status after populated admission: {error:?}"))?;
        assert_eq!(env.state()?.subscriptions, 8192 + 256);
        assert!(env.subscription(0)?.is_some());
        assert!(env.subscription(255)?.is_some());
        let logs = env.public_logs()?;
        assert!(
            logs.contains("ADMISSION_COMMIT_INSTRUCTIONS relations=256"),
            "{logs}"
        );
        println!(
            "populated_maximum_range cycles_consumed={} stable_before={} stable_after={} logs={logs}",
            before.saturating_sub(env.pic.cycle_balance(env.event_horizon)),
            status_before.memory_metrics.stable_memory_size,
            status_after.memory_metrics.stable_memory_size,
        );
        Ok(())
    }

    #[test]
    #[ignore = "checks PocketIC rollback of a one-way send in a trapping dispatch message"]
    fn trapped_dispatch_rolls_back_its_message_cursor_and_unsent_hint() -> Result<()> {
        let env = Env::new()?;
        env.price_once()?;
        env.poll()?;
        env.admit(7, None, 2_000_000_000)?;
        let before = env.state()?.observed_next_block;
        let block = env.append(
            account_id(Principal::from_slice(&[9]), [0; 32]),
            account_id(env.subscriber, numbered(7)),
            10,
            None,
        )?;
        assert_eq!(block, before);
        update::<_, ()>(&env.pic, env.event_horizon, "debug_trap_dispatch_once", ())?;
        assert!(env.poll().is_err());
        for _ in 0..10 {
            env.pic.tick();
        }
        // The block and the attempted one-way send were in the same callback
        // execution. Both roll back; the earlier admitted cursor survives.
        assert_eq!(env.state()?.observed_next_block, before);
        assert_eq!(env.subscriber_observation()?.pokes, 0);
        Ok(())
    }

    #[test]
    #[ignore = "genuinely exhausts a generic ICRC-3 reply callback and recovers at 128"]
    fn generic_icrc_instruction_exhaustion_reduces_request_without_changing_256_validation_ceiling(
    ) -> Result<()> {
        let env = Env::new_two_ledgers_for_capacity()?;
        env.poll()?;
        env.append_observed_batch(DebugBatchKind::Irrelevant, 256)?;
        env.pic
            .update_call(
                env.event_horizon,
                Principal::anonymous(),
                "debug_exhaust_icrc_at",
                candid::encode_args((0u64, 256u64))?,
            )
            .map_err(|error| anyhow!("arm ICRC-3 exhaustion: {error:?}"))?;
        env.set_scheduler_liquid_cycles_override(Some(2_000_000_000_000))?;
        update::<_, ()>(&env.pic, env.event_horizon, "debug_start_schedulers", ())?;
        for _ in 0..30 {
            env.pic.tick();
            if env.public_logs()?.contains("attempted=256 retry_limit=128") {
                break;
            }
        }
        let logs = env.public_logs()?;
        assert!(logs.contains("IC0522"), "{logs}");
        assert!(logs.contains("attempted=256 retry_limit=128"), "{logs}");
        println!(
            "generic_reader_recovery={}",
            logs.lines()
                .filter(
                    |line| line.contains("IC0522") || line.contains("READER_ATTEMPT_INTERRUPTED")
                )
                .collect::<Vec<_>>()
                .join(" | ")
        );
        assert_eq!(env.state()?.observed_next_block, 0);
        env.pic.advance_time(std::time::Duration::from_secs(3_601));
        for _ in 0..40 {
            env.pic.tick();
            if env.state()?.observed_next_block == 256 {
                break;
            }
        }
        assert_eq!(env.state()?.observed_next_block, 256);
        Ok(())
    }

    #[test]
    #[ignore = "genuinely exhausts the second watcher continuation after first scratch writes commit"]
    fn watcher_continuation_instruction_exhaustion_discards_old_scratch() -> Result<()> {
        #[derive(CandidType)]
        struct Seed {
            subject: Principal,
            start: u64,
            count: u64,
        }
        let env = Env::new()?;
        env.poll()?;
        update::<_, ()>(
            &env.pic,
            env.event_horizon,
            "debug_seed_external",
            Seed {
                subject: env.subscriber,
                start: 0,
                count: 128,
            },
        )?;
        let first = env.append(
            account_id(Principal::from_slice(&[91, 1]), [0; 32]),
            account_id(env.subscriber, numbered(7)),
            20,
            None,
        )?;
        update::<_, ()>(
            &env.pic,
            env.event_horizon,
            "debug_exhaust_watcher_continuation",
            (),
        )?;
        env.set_scheduler_liquid_cycles_override(Some(2_000_000_000_000))?;
        let id = env.event_horizon;
        let instructions_before = accounted_instructions(&env.pic, id);
        let balance_before = env.pic.cycle_balance(id);
        let status_before = env
            .pic
            .canister_status(id, None)
            .map_err(|e| anyhow!("{e:?}"))?;
        update::<_, ()>(&env.pic, env.event_horizon, "debug_start_schedulers", ())?;
        for _ in 0..40 {
            env.pic.tick();
            if env.public_logs()?.contains("attempted=512 retry_limit=256") {
                break;
            }
        }
        let logs = env.public_logs()?;
        assert!(logs.contains("IC0522"), "{logs}");
        assert!(logs.contains("attempted=512 retry_limit=256"), "{logs}");
        assert_eq!(env.state()?.observed_next_block, first);
        assert_eq!(env.poke_counts()?[0], 0);
        env.pic.advance_time(std::time::Duration::from_secs(3_601));
        for _ in 0..60 {
            env.pic.tick();
            if env.state()?.observed_next_block == first + 1 {
                break;
            }
        }
        assert_eq!(env.state()?.observed_next_block, first + 1);
        assert_eq!(env.poke_counts()?[0], 128);
        let instruction_cycles = accounted_instructions(&env.pic, id)
            .zip(instructions_before)
            .map(|(end, start)| end.saturating_sub(start));
        let status_after = env
            .pic
            .canister_status(id, None)
            .map_err(|e| anyhow!("{e:?}"))?;
        println!("continuation_recovery nominal_instruction_cycles={instruction_cycles:?} balance_debit={} stable={}->{} wasm={}->{}",
            balance_before.saturating_sub(env.pic.cycle_balance(id)),
            status_before.memory_metrics.stable_memory_size, status_after.memory_metrics.stable_memory_size,
            status_before.memory_metrics.wasm_memory_size, status_after.memory_metrics.wasm_memory_size);
        println!(
            "watcher_continuation_recovery={}",
            logs.lines()
                .filter(
                    |line| line.contains("IC0522") || line.contains("READER_ATTEMPT_INTERRUPTED")
                )
                .collect::<Vec<_>>()
                .join(" | ")
        );
        Ok(())
    }

    #[test]
    #[ignore = "genuinely exhausts a bounded scratch cleanup timer and checks autonomous recovery"]
    fn scratch_cleanup_instruction_exhaustion_recovers_without_replaying_notifications(
    ) -> Result<()> {
        let env = Env::new()?;
        env.poll()?;
        env.admit(7, None, 10 * ICP_E8S)?;
        let first = env.append(
            account_id(Principal::from_slice(&[91, 1]), [0; 32]),
            account_id(env.subscriber, numbered(7)),
            20,
            None,
        )?;
        env.poll()?;
        env.wait_for_subscriber("first completed poll", |value| value.pokes == 1)?;
        assert_eq!(env.state()?.observed_next_block, first + 1);
        update::<_, ()>(
            &env.pic,
            env.event_horizon,
            "debug_exhaust_cleanup_once",
            (),
        )?;
        env.set_scheduler_liquid_cycles_override(Some(2_000_000_000_000))?;
        update::<_, ()>(&env.pic, env.event_horizon, "debug_start_schedulers", ())?;
        for _ in 0..30 {
            env.pic.tick();
            if env.public_logs()?.contains("IC0522") {
                break;
            }
        }
        let logs = env.public_logs()?;
        assert!(logs.contains("IC0522"), "{logs}");
        assert_eq!(env.state()?.observed_next_block, first + 1);
        assert_eq!(env.subscriber_observation()?.pokes, 1);
        let next = env.append(
            account_id(Principal::from_slice(&[91, 1]), [0; 32]),
            account_id(env.subscriber, numbered(7)),
            30,
            None,
        )?;
        env.pic.advance_time(std::time::Duration::from_secs(3_601));
        for _ in 0..60 {
            env.pic.tick();
            if env.state()?.observed_next_block == next + 1 {
                break;
            }
        }
        assert_eq!(
            env.state()?.observed_next_block,
            next + 1,
            "lane={:?} counts={:?} logs={}",
            env.scheduler_lane_state("poll")?,
            env.scheduler_lane_counts("poll")?,
            env.public_logs()?
        );
        env.wait_for_subscriber("next completed poll", |value| value.pokes == 2)?;
        Ok(())
    }

    #[test]
    #[ignore = "repeats genuine cleanup instruction exhaustion without growing scratch"]
    fn persistent_cleanup_fault_retries_with_bounded_scratch_and_later_recovers() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;
        env.admit(7, None, 10 * ICP_E8S)?;
        let first = env.append(
            account_id(Principal::from_slice(&[91, 1]), [0; 32]),
            account_id(env.subscriber, numbered(7)),
            20,
            None,
        )?;
        env.poll()?;
        env.wait_for_subscriber("initial notification", |value| value.pokes == 1)?;
        let scratch: Vec<u64> = query(&env.pic, env.event_horizon, "debug_scratch_counts", ())?;
        assert_eq!(scratch, vec![1, 1]);
        update::<_, ()>(
            &env.pic,
            env.event_horizon,
            "debug_exhaust_cleanup_for",
            7_205u64,
        )?;
        env.set_scheduler_liquid_cycles_override(Some(2_000_000_000_000))?;
        update::<_, ()>(&env.pic, env.event_horizon, "debug_start_schedulers", ())?;
        for failures in 1..=2 {
            for _ in 0..40 {
                env.pic.tick();
                if env.public_logs()?.matches("IC0522").count() >= failures {
                    break;
                }
            }
            assert!(env.public_logs()?.matches("IC0522").count() >= failures);
            assert_eq!(env.state()?.observed_next_block, first + 1);
            assert_eq!(
                query::<_, Vec<u64>>(&env.pic, env.event_horizon, "debug_scratch_counts", ())?,
                scratch
            );
            if failures == 1 {
                env.pic.advance_time(std::time::Duration::from_secs(3_601));
            }
        }
        update::<_, ()>(
            &env.pic,
            env.event_horizon,
            "debug_exhaust_cleanup_for",
            0u64,
        )?;
        let next = env.append(
            account_id(Principal::from_slice(&[91, 1]), [0; 32]),
            account_id(env.subscriber, numbered(7)),
            30,
            None,
        )?;
        env.pic.advance_time(std::time::Duration::from_secs(3_601));
        for _ in 0..60 {
            env.pic.tick();
            if env.state()?.observed_next_block == next + 1 {
                break;
            }
        }
        assert_eq!(env.state()?.observed_next_block, next + 1);
        env.wait_for_subscriber("post-cleanup notification", |value| value.pokes == 2)?;
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn capacity_global_fanout_256_and_1024_records() -> Result<()> {
        for subscribers in [256u64, 1_024] {
            let env = Env::new_two_ledgers_for_capacity()?;
            env.poll()?;
            env.seed_subscribers("global", subscribers)?;
            env.append_observed_batch(DebugBatchKind::Irrelevant, 1)?;
            let status_before = env
                .pic
                .canister_status(env.event_horizon, None)
                .map_err(|error| anyhow!("global capacity status before: {error:?}"))?;
            let cycles_before = env.pic.cycle_balance(env.event_horizon);
            env.poll()?;
            let status_after = env
                .pic
                .canister_status(env.event_horizon, None)
                .map_err(|error| anyhow!("global capacity status after: {error:?}"))?;
            let counts = env.poke_counts()?;
            assert_eq!(env.state()?.observed_next_block, 1);
            assert_eq!(counts[0], subscribers);
            assert_eq!(env.state()?.global_subscriptions, subscribers);
            println!(
                "capacity_global subscribers={} attempted_callbacks={} accepted_oneway_calls={} cycles_consumed={} stable_memory_before={} stable_memory_after={} total_memory_before={} total_memory_after={} recipients=synthetic",
                subscribers,
                counts[0],
                counts[1],
                cycles_before.saturating_sub(env.pic.cycle_balance(env.event_horizon)),
                status_before.memory_metrics.stable_memory_size,
                status_after.memory_metrics.stable_memory_size,
                status_before.memory_size,
                status_after.memory_size,
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn global_fanout_reserve_skips_still_attempt_all_recipients() -> Result<()> {
        let env = Env::with_event_horizon_wasm_and_surplus_mode(
            wasm(&EVENT_HORIZON_WASM, "event-horizon", Some("debug_api"))?,
            900_000_000_000,
            false,
            true,
            false,
        )?;
        env.seed_subscribers("global", 1_024)?;
        env.append_observed_batch(DebugBatchKind::Irrelevant, 1)?;
        let before = env.state()?;
        env.poll()?;
        assert_eq!(env.poke_counts()?, vec![0, 0]);
        assert_eq!(env.state()?.observed_next_block, before.observed_next_block);
        assert!(!env.state()?.observed_bootstrapped);

        // Restore ample local funding. A prospective bootstrap still must not
        // produce global wakes; later live activity resumes the full fan-out.
        env.pic.add_cycles(env.event_horizon, 2_000_000_000_000_000);
        env.poll()?;
        assert!(env.state()?.observed_bootstrapped);
        assert_eq!(env.poke_counts()?, vec![0, 0]);
        env.append_observed_batch(DebugBatchKind::Irrelevant, 1)?;
        env.poll()?;
        assert_eq!(env.poke_counts()?, vec![1_024, 1_024]);
        assert_eq!(env.state()?.observed_next_block, 2);
        // These are attempted/accepted sends, not confirmed remote execution.

        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn capacity_specific_fanout_256_and_1024_records() -> Result<()> {
        for subscribers in [256u64, 1_024] {
            let env = Env::new_two_ledgers_for_capacity()?;
            env.poll()?;
            env.seed_subscribers("specific", subscribers)?;
            env.append_observed_batch(DebugBatchKind::Specific, subscribers)?;
            let status_before = env
                .pic
                .canister_status(env.event_horizon, None)
                .map_err(|error| anyhow!("specific capacity status before: {error:?}"))?;
            let cycles_before = env.pic.cycle_balance(env.event_horizon);
            env.poll()?;
            let status_after = env
                .pic
                .canister_status(env.event_horizon, None)
                .map_err(|error| anyhow!("specific capacity status after: {error:?}"))?;
            let counts = env.poke_counts()?;
            assert_eq!(env.state()?.observed_next_block, subscribers);
            assert_eq!(counts[0], subscribers);
            assert_eq!(env.state()?.subscriptions, subscribers);
            println!(
                "capacity_specific subscribers={} blocks={} attempted_callbacks={} accepted_oneway_calls={} cycles_consumed={} stable_memory_before={} stable_memory_after={} total_memory_before={} total_memory_after={} recipients=synthetic",
                subscribers,
                subscribers,
                counts[0],
                counts[1],
                cycles_before.saturating_sub(env.pic.cycle_balance(env.event_horizon)),
                status_before.memory_metrics.stable_memory_size,
                status_after.memory_metrics.stable_memory_size,
                status_before.memory_size,
                status_after.memory_size,
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn capacity_4096_block_backlog_completes_through_scheduler() -> Result<()> {
        let env = Env::new_two_ledgers_for_capacity()?;
        env.poll()?;
        env.append_observed_batch(DebugBatchKind::Irrelevant, 4_096)?;
        let status_before = env
            .pic
            .canister_status(env.event_horizon, None)
            .map_err(|error| anyhow!("backlog status before: {error:?}"))?;
        let cycles_before = env.pic.cycle_balance(env.event_horizon);
        env.set_scheduler_liquid_cycles_override(Some(2_000_000_000_000))?;
        update::<_, ()>(&env.pic, env.event_horizon, "debug_start_schedulers", ())?;
        for _ in 0..100 {
            env.pic.tick();
            if env.state()?.observed_next_block == 4_096 {
                break;
            }
        }
        let status_after = env
            .pic
            .canister_status(env.event_horizon, None)
            .map_err(|error| anyhow!("backlog status after: {error:?}"))?;
        assert_eq!(env.state()?.observed_next_block, 4_096);
        assert_eq!(env.scheduler_lane_state("poll")?, [false, true]);
        println!(
            "capacity_backlog blocks=4096 pages=16 scheduler=true cycles_consumed={} stable_memory_before={} stable_memory_after={} total_memory_before={} total_memory_after={} note=cycles_include_concurrent_funding_and_pricing_scheduler_lanes",
            cycles_before.saturating_sub(env.pic.cycle_balance(env.event_horizon)),
            status_before.memory_metrics.stable_memory_size,
            status_after.memory_metrics.stable_memory_size,
            status_before.memory_size,
            status_after.memory_size,
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn capacity_bounded_large_nat_encoding_survives_end_to_end() -> Result<()> {
        let env = Env::new_two_ledgers_for_capacity()?;
        env.poll()?;
        env.admit(512, None, 1_000_000_000)?;
        let amount = candid::Nat::from_str(&"9".repeat(2_048))?;
        let matching_index = env.append_observed_nat(
            account_id(Principal::from_slice(&[9]), [0; 32]),
            account_id(env.subscriber, numbered(512)),
            amount.clone(),
        )?;
        env.poll()?;
        env.wait_for_matches(&[PokeMatch {
            subject: env.subscriber,
            target: WatchTarget::Subaccount(512),
            first_block_index: matching_index,
            max_amount: amount,
        }])?;
        assert_eq!(env.state()?.observed_next_block, 1);
        println!("capacity_nat decimal_digits=2048 confirmed_mock_delivery=true");
        Ok(())
    }

    #[test]
    #[ignore = "uses a pre-encoded replicated ICRC-3 reply to isolate backend Nat work"]
    fn preencoded_large_nat_reply_reaches_backend_without_mock_encoding_cost() -> Result<()> {
        #[derive(CandidType)]
        struct Request {
            start: candid::Nat,
            length: candid::Nat,
        }
        let bytes: usize = std::env::var("EH_NAT_REPLY_BYTES")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(64_000);
        assert!((1..=1_900_000).contains(&bytes));
        let env = Env::new_two_ledgers_for_capacity()?;
        env.poll()?;
        let watched = std::env::var_os("EH_NAT_NO_WATCHERS").is_none();
        if watched {
            env.admit(512, None, 1_000_000_000)?;
        }
        let marker = candid::Nat::from(123_456_789_123_456_789_123_456_789u128);
        let index = env.append_observed_nat(
            account_id(Principal::from_slice(&[9]), [0; 32]),
            account_id(env.subscriber, numbered(512)),
            marker.clone(),
        )?;
        let raw = env
            .pic
            .query_call(
                env.observed_ledger,
                Principal::anonymous(),
                "icrc3_get_blocks",
                encode_one(vec![Request {
                    start: index.into(),
                    length: 1u8.into(),
                }])?,
            )
            .map_err(|error| anyhow!("get encoded fixture: {error:?}"))?;
        let mut marker_bytes = Vec::new();
        marker.encode(&mut marker_bytes)?;
        let positions: Vec<_> = raw
            .windows(marker_bytes.len())
            .enumerate()
            .filter_map(|(at, window)| (window == marker_bytes).then_some(at))
            .collect();
        assert_eq!(
            positions.len(),
            1,
            "Nat marker must be unique in the encoded reply"
        );
        let mut reply = raw;
        let mut large = vec![0x80; bytes - 1];
        large.push(0x01); // Minimal LEB128 for 2^(7*(bytes-1)).
        reply.splice(positions[0]..positions[0] + marker_bytes.len(), large);
        assert!(reply.len() < 2_000_000);
        update::<_, ()>(
            &env.pic,
            env.observed_ledger,
            "debug_set_raw_icrc_reply",
            Some(reply),
        )?;
        let before = env.pic.cycle_balance(env.event_horizon);
        let outcome = env.poll();
        let state = env.state()?;
        println!(
            "preencoded_nat_bytes={bytes} observed_cursor={} expected_cursor={} backend_cycle_delta={} poll_outcome={}",
            state.observed_next_block,
            index + 1,
            before.saturating_sub(env.pic.cycle_balance(env.event_horizon)),
            if outcome.is_ok() { "ok" } else { "error" }
        );
        outcome?;
        assert_eq!(state.observed_next_block, index + 1);
        // Larger results are checked for cursor progress; querying the full
        // receiver payload through PocketIC can exhaust the simulator host.
        if watched && bytes <= 512_000 {
            let mut exact_amount = candid::Nat::from(1u8);
            exact_amount.0 <<= 7 * (bytes - 1);
            env.wait_for_matches(&[PokeMatch {
                subject: env.subscriber,
                target: WatchTarget::Subaccount(512),
                first_block_index: index,
                max_amount: exact_amount,
            }])?;
        }
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn range_matching_overlap_coalescing_and_global_precedence_hold() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;
        env.admit_global(GLOBAL_BASE_E8S)?;
        env.admit_range(7, 18, Some("0.1"), 2_000_000_000)?;
        let source = account_id(Principal::from_slice(&[9]), [0; 32]);
        let before = query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?;

        let mut first_indices = Vec::new();
        for (subaccount, amount) in [
            (6, 100_000_000),
            (7, 9_999_999),
            (11, 10_000_000),
            (18, 100_000_000),
            (19, 100_000_000),
        ] {
            first_indices.push(env.append(
                source.clone(),
                account_id(env.subscriber, numbered(subaccount)),
                amount,
                None,
            )?);
        }
        env.poll()?;
        env.wait_for_pokes(before + 1)?;
        assert_eq!(
            query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?,
            before + 1
        );
        assert_eq!(
            query::<_, Vec<PokeMatch>>(&env.pic, env.subscriber, "debug_last_matches", ())?,
            vec![
                PokeMatch {
                    subject: env.subscriber,
                    target: WatchTarget::Subaccount(11),
                    first_block_index: first_indices[2],
                    max_amount: candid::Nat::from(10_000_000u64)
                },
                PokeMatch {
                    subject: env.subscriber,
                    target: WatchTarget::Subaccount(18),
                    first_block_index: first_indices[3],
                    max_amount: candid::Nat::from(100_000_000u64)
                },
            ],
            "only actual qualifying range accounts are sent"
        );

        env.append(
            source.clone(),
            account_id(Principal::from_slice(&[88]), [0; 32]),
            1,
            None,
        )?;
        env.poll()?;
        env.wait_for_pokes(before + 2)?;
        assert!(
            query::<_, Vec<PokeMatch>>(&env.pic, env.subscriber, "debug_last_matches", ())?
                .is_empty(),
            "unrelated activity yields no specific matches"
        );

        env.admit(7, Some("1"), 1_000_000_000)?;
        assert_eq!(
            env.subscription(7)?.unwrap().minimum_units,
            candid::Nat::from(10_000_000u64)
        );
        env.admit(7, None, 1_000_000_000)?;
        assert_eq!(
            env.subscription(7)?.unwrap().minimum_units,
            candid::Nat::from(0u8)
        );
        let mut later_indices = Vec::new();
        for subaccount in [18, 7, 11, 7] {
            later_indices.push(env.append(
                source.clone(),
                account_id(env.subscriber, numbered(subaccount)),
                1,
                None,
            )?);
        }
        let pokes_before = query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?;
        env.poll()?;
        env.wait_for_pokes(pokes_before + 1)?;
        assert_eq!(
            query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?,
            pokes_before + 1
        );
        assert_eq!(
            query::<_, Vec<PokeMatch>>(&env.pic, env.subscriber, "debug_last_matches", ())?,
            vec![PokeMatch {
                subject: env.subscriber,
                target: WatchTarget::Subaccount(7),
                first_block_index: later_indices[1],
                max_amount: candid::Nat::from(1u8),
            }],
            "only account 7 is unfiltered; thresholded range accounts remain filtered"
        );

        let reverse = Env::new()?;
        reverse.poll()?;
        reverse.admit_range(5, 10, Some("0.1"), 2_000_000_000)?;
        reverse.admit(7, Some("1"), 1_000_000_000)?;
        assert_eq!(
            reverse.subscription(7)?.unwrap().minimum_units,
            candid::Nat::from(10_000_000u64)
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn icp_mint_burn_and_approve_are_global_only_activity() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;
        env.admit(7, None, 1_000_000_000)?;
        env.admit_global(GLOBAL_BASE_E8S)?;
        for kind in ["mint", "burn", "approve"] {
            let before = query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?;
            env.append_legacy_other(kind)?;
            env.poll()?;
            env.wait_for_pokes(before + 1)?;
            assert_eq!(
                query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?,
                before + 1,
                "{kind} must count as one global activity"
            );
            assert!(
                query::<_, Vec<PokeMatch>>(&env.pic, env.subscriber, "debug_last_matches", ())?
                    .is_empty(),
                "{kind} must not match a specific watched account"
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn shared_global_admission_block_does_not_self_wake() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;
        let before = query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?;
        env.append_global_admission(GLOBAL_BASE_E8S)?;
        env.poll()?;
        for _ in 0..5 {
            env.pic.tick();
        }
        assert!(env.global_subscription()?);
        assert_eq!(
            query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?,
            before,
            "the admission block is not activity for its newly admitted global subscriber"
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn shared_global_admission_matches_later_same_poll_activity() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;
        let before = query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?;
        env.append_global_admission(GLOBAL_BASE_E8S)?;
        env.append(
            account_id(Principal::from_slice(&[9]), [0; 32]),
            account_id(Principal::from_slice(&[8]), [0; 32]),
            1,
            None,
        )?;
        env.poll()?;
        env.wait_for_pokes(before + 1)?;
        assert!(env.global_subscription()?);
        assert_eq!(
            query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?,
            before + 1
        );
        assert!(
            query::<_, Vec<PokeMatch>>(&env.pic, env.subscriber, "debug_last_matches", ())?
                .is_empty()
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn shared_global_activity_before_admission_is_not_retroactive() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;
        let before = query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?;
        env.append(
            account_id(Principal::from_slice(&[9]), [0; 32]),
            account_id(Principal::from_slice(&[8]), [0; 32]),
            1,
            None,
        )?;
        env.append_global_admission(GLOBAL_BASE_E8S)?;
        env.poll()?;
        for _ in 0..5 {
            env.pic.tick();
        }
        assert!(env.global_subscription()?);
        assert_eq!(
            query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?,
            before,
            "neither earlier activity nor the admission block wakes the new subscriber"
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn specific_payload_survives_global_admission_after_relevant_activity() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;
        env.admit(7, None, 1_000_000_000)?;
        let before = env.subscriber_observation()?.pokes;
        let counts = env.poke_counts()?;
        let matching_index = env.append(
            account_id(Principal::from_slice(&[9]), [0; 32]),
            account_id(env.subscriber, numbered(7)),
            23,
            None,
        )?;
        env.append_global_admission(GLOBAL_BASE_E8S)?;
        env.poll()?;
        let received = env.wait_for_pokes(before + 1)?;
        assert!(env.global_subscription()?);
        assert_eq!(received.pokes, before + 1);
        assert_eq!(received.last_caller, Some(env.event_horizon));
        assert_eq!(
            received.matches,
            vec![PokeMatch {
                subject: env.subscriber,
                target: WatchTarget::Subaccount(7),
                first_block_index: matching_index,
                max_amount: candid::Nat::from(23u8),
            }]
        );
        assert_eq!(env.poke_counts()?, vec![counts[0] + 1, counts[1] + 1]);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn trapping_global_receiver_does_not_prevent_specific_only_delivery() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;
        env.admit_global(GLOBAL_BASE_E8S)?;
        env.admit_for(env.subscriber_second, 7, None, 1_000_000_000)?;
        // Drain the earlier global wake before enabling the receiver trap.
        for _ in 0..MAX_ONE_WAY_CALLBACK_TICKS {
            env.pic.tick();
        }
        let global_before = env.subscriber_observation()?.pokes;
        let specific_before = env.second_subscriber_observation()?.pokes;
        let counts = env.poke_counts()?;
        update::<_, ()>(&env.pic, env.subscriber, "debug_set_trap", true)?;
        env.append(
            account_id(Principal::from_slice(&[9]), [0; 32]),
            account_id(env.subscriber_second, numbered(7)),
            13,
            None,
        )?;
        env.poll()?;
        let received = env.wait_for_second_pokes(specific_before + 1)?;
        assert_eq!(received.pokes, specific_before + 1);
        assert_eq!(received.last_caller, Some(env.event_horizon));
        assert_eq!(env.poke_counts()?, vec![counts[0] + 2, counts[1] + 2]);
        for _ in 0..MAX_ONE_WAY_CALLBACK_TICKS {
            env.pic.tick();
        }
        assert_eq!(env.subscriber_observation()?.pokes, global_before);
        // Receiver results establish isolation and compatibility, not relative
        // execution order between these two different canisters.
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn existing_shared_global_many_blocks_coalesce_to_one_poke() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;
        env.admit_global(GLOBAL_BASE_E8S)?;
        let before = query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?;
        for destination in [7u8, 8, 9, 10] {
            env.append(
                account_id(Principal::from_slice(&[6]), [0; 32]),
                account_id(Principal::from_slice(&[destination]), [0; 32]),
                1,
                None,
            )?;
        }
        env.poll()?;
        env.wait_for_pokes(before + 1)?;
        assert_eq!(
            query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?,
            before + 1
        );
        assert!(
            query::<_, Vec<PokeMatch>>(&env.pic, env.subscriber, "debug_last_matches", ())?
                .is_empty()
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn staged_account_admission_is_not_durable_before_shared_cursor_commit() -> Result<()> {
        for archived in [false, true] {
            let env = Env::new()?;
            env.poll()?;
            let before = env.state()?;
            let pokes_before = query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?;
            let source = account_id(Principal::from_slice(&[91]), [0; 32]);

            env.append(
                source.clone(),
                account_id(env.subscriber, numbered(7)),
                1,
                None,
            )?;
            env.append_account_admission(7, None, 1_000_000_000)?;
            let matching_index =
                env.append(source, account_id(env.subscriber, numbered(7)), 1, None)?;

            if archived {
                env.archive(env.ledger, matching_index + 1)?;
            }
            env.set_abort_after_staged_admission(true)?;
            env.poll()?;
            assert!(env.subscription(7)?.is_none());
            let failed = env.state()?;
            // The first transfer is a committed prefix; the admission block
            // itself remains uncommitted and must be retried as a whole.
            assert_eq!(failed.admission_next_block, before.admission_next_block + 1);
            assert_eq!(failed.observed_next_block, before.observed_next_block + 1);
            assert_eq!(
                query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?,
                pokes_before
            );

            env.set_abort_after_staged_admission(false)?;
            env.poll()?;
            env.wait_for_pokes(pokes_before + 1)?;
            assert!(env.subscription(7)?.is_some());
            assert_eq!(
                query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?,
                pokes_before + 1,
                "only the transfer after staged admission may match"
            );
            assert_eq!(
                query::<_, Vec<PokeMatch>>(&env.pic, env.subscriber, "debug_last_matches", ())?,
                vec![PokeMatch {
                    subject: env.subscriber,
                    target: WatchTarget::Subaccount(7),
                    first_block_index: matching_index,
                    max_amount: candid::Nat::from(1u8),
                }]
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn staged_global_admission_is_not_durable_before_shared_cursor_commit() -> Result<()> {
        for archived in [false, true] {
            let env = Env::new()?;
            env.poll()?;
            let before = env.state()?;
            let pokes_before = query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?;
            let source = account_id(Principal::from_slice(&[92]), [0; 32]);
            let unrelated = account_id(Principal::from_slice(&[93]), [0; 32]);

            env.append(source.clone(), unrelated.clone(), 1, None)?;
            env.append_global_admission(GLOBAL_BASE_E8S)?;
            let last = env.append(source, unrelated, 1, None)?;

            if archived {
                env.archive(env.ledger, last + 1)?;
            }
            env.set_abort_after_staged_admission(true)?;
            env.poll()?;
            assert!(!env.global_subscription()?);
            let failed = env.state()?;
            assert_eq!(failed.admission_next_block, before.admission_next_block + 1);
            assert_eq!(failed.observed_next_block, before.observed_next_block + 1);
            assert_eq!(
                query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?,
                pokes_before
            );

            env.set_abort_after_staged_admission(false)?;
            env.poll()?;
            env.wait_for_pokes(pokes_before + 1)?;
            assert!(env.global_subscription()?);
            assert_eq!(
                query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?,
                pokes_before + 1,
                "only activity after the global admission may wake it"
            );
            assert!(query::<_, Vec<PokeMatch>>(
                &env.pic,
                env.subscriber,
                "debug_last_matches",
                ()
            )?
            .is_empty());
        }
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn staged_distinct_admission_is_not_durable_before_admission_cursor_commit() -> Result<()> {
        for archived in [false, true] {
            let env = Env::new_two_ledgers()?;
            env.poll()?;
            let before = env.state()?;
            env.append_account_admission(7, None, 1_000_000_000)?;

            if archived {
                env.archive(env.ledger, before.admission_next_block + 1)?;
            }
            env.set_abort_after_staged_admission(true)?;
            env.poll()?;
            assert!(env.subscription(7)?.is_none());
            let failed = env.state()?;
            assert_eq!(failed.admission_next_block, before.admission_next_block);
            assert_eq!(failed.observed_next_block, before.observed_next_block);

            env.set_abort_after_staged_admission(false)?;
            env.poll()?;
            assert!(env.subscription(7)?.is_some());
            assert!(env.state()?.admission_next_block > before.admission_next_block);
        }
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn global_admission_uses_exact_cumulative_historian_total() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;

        // The mock Historian reports the exact cumulative total for the route at
        // each Faucet payout opportunity: 600, then 600 + 399, then 600 + 400 ICP.
        env.admit_global(600 * ICP_E8S)?;
        assert!(!env.global_subscription()?);

        env.admit_global((600 + 399) * ICP_E8S)?;
        assert!(
            !env.global_subscription()?,
            "600 ICP plus 399 ICP remains insufficient"
        );

        env.admit_global((600 + 400) * ICP_E8S)?;
        assert!(
            env.global_subscription()?,
            "the cumulative 1,000 ICP route total meets the boundary"
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn global_admission_and_mixed_notification_are_enforced() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;

        env.admit_global(GLOBAL_BASE_E8S - 1)?;
        assert!(
            !env.global_subscription()?,
            "global price is enforced separately"
        );

        let global_memo = env.subscriber.to_text().replace('-', "").into_bytes();
        env.set_route(global_memo.clone(), GLOBAL_BASE_E8S)?;
        env.append(
            account_id(Principal::from_slice(&[99]), [0; 32]),
            account_id(env.event_horizon, [0; 32]),
            1,
            Some(global_memo),
        )?;
        env.poll()?;
        assert!(
            !env.global_subscription()?,
            "a forged non-Faucet transfer cannot admit"
        );

        env.admit_global(GLOBAL_BASE_E8S)?;
        assert!(env.global_subscription()?);
        env.admit(7, None, 1_000_000_000)?;

        let before = query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?;
        env.poll()?;
        for _ in 0..3 {
            env.pic.tick();
        }
        assert_eq!(
            query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?,
            before,
            "an empty poll produces no global poke"
        );

        let source = account_id(Principal::from_slice(&[9]), [0; 32]);
        let unrelated = account_id(Principal::from_slice(&[8]), [0; 32]);
        env.append(source.clone(), unrelated.clone(), 1, None)?;
        env.append(source.clone(), unrelated, 1, None)?;
        env.poll()?;
        env.wait_for_pokes(before + 1)?;
        assert_eq!(
            query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?,
            before + 1,
            "many transactions coalesce into one global poke"
        );
        assert!(
            query::<_, Vec<PokeMatch>>(&env.pic, env.subscriber, "debug_last_matches", ())?
                .is_empty()
        );

        env.append(
            source.clone(),
            account_id(Principal::from_slice(&[6]), [0; 32]),
            1,
            None,
        )?;
        let matching_index =
            env.append(source, account_id(env.subscriber, numbered(7)), 1, None)?;
        env.poll()?;
        env.wait_for_pokes(before + 2)?;
        assert_eq!(
            query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?,
            before + 2
        );
        assert_eq!(
            query::<_, Vec<PokeMatch>>(&env.pic, env.subscriber, "debug_last_matches", ())?,
            vec![PokeMatch {
                subject: env.subscriber,
                target: WatchTarget::Subaccount(7),
                first_block_index: matching_index,
                max_amount: candid::Nat::from(1u8),
            }],
            "qualifying specific matches remain present alongside global activity"
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn pricing_initialization_failure_recovery_freeze_and_activation() -> Result<()> {
        let env = Env::new_unpriced()?;
        update::<_, ()>(&env.pic, env.cmc, "debug_set_pricing_fail", true)?;
        env.price_once()?;
        assert!(!env.pricing()?.initialized);

        env.pic.advance_time(std::time::Duration::from_secs(86_400));
        update::<_, ()>(&env.pic, env.cmc, "debug_set_pricing_fail", false)?;
        update::<_, ()>(&env.pic, env.cmc, "debug_set_rate", 10_000u64)?;
        env.price_once()?;
        let initialized = env.pricing()?;
        assert_eq!(
            initialized.current,
            Price {
                account_icp: 10,
                range_icp: 20,
                global_icp: 1_000
            }
        );
        update::<_, ()>(&env.pic, env.cmc, "debug_set_rate", 30_000u64)?;
        env.price_once()?;
        assert_eq!(
            env.pricing()?.latest_xdr_permyriad,
            10_000,
            "only one successful observation is stored per UTC date"
        );

        // Move to a daily observation before the currently prepared freeze. If launch
        // occurred in the final week, activate that carried epoch first.
        let mut pricing = initialized;
        let mut now = env.pic.get_time().as_nanos_since_unix_epoch() / 1_000_000_000;
        if pricing.next_freeze_at <= now + 86_400 {
            env.pic.advance_time(std::time::Duration::from_secs(
                pricing.next_effective_at - now,
            ));
            env.price_once()?;
            pricing = env.pricing()?;
            now = env.pic.get_time().as_nanos_since_unix_epoch() / 1_000_000_000;
        }
        let observation_at = pricing.next_freeze_at - 86_400;
        env.pic
            .advance_time(std::time::Duration::from_secs(observation_at - now));
        update::<_, ()>(&env.pic, env.cmc, "debug_set_rate", 20_000u64)?;
        env.price_once()?;

        env.pic.advance_time(std::time::Duration::from_secs(86_400));
        env.price_once()?;
        let frozen = env.pricing()?;
        assert_eq!(
            frozen.next,
            Some(Price {
                account_icp: 5,
                range_icp: 10,
                global_icp: 500
            })
        );
        assert!(!frozen.next_carried_forward_due_to_stale_rate);

        update::<_, ()>(&env.pic, env.cmc, "debug_set_rate", 50_000u64)?;
        env.pic.advance_time(std::time::Duration::from_secs(86_400));
        env.price_once()?;
        assert_eq!(
            env.pricing()?.next,
            frozen.next,
            "the announced price is immutable"
        );

        let now = env.pic.get_time().as_nanos_since_unix_epoch() / 1_000_000_000;
        env.pic.advance_time(std::time::Duration::from_secs(
            frozen.next_effective_at - now,
        ));
        env.price_once()?;
        assert_eq!(env.pricing()?.current, frozen.next.unwrap());

        env.poll()?;
        env.admit(7, None, 499_999_999)?;
        assert!(
            env.subscription(7)?.is_none(),
            "N-1 e8s does not meet the dynamic price"
        );
        env.admit(7, None, 500_000_000)?;
        assert!(
            env.subscription(7)?.is_some(),
            "N e8s meets the dynamic price"
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn stale_rate_at_freeze_carries_current_prices_forward() -> Result<()> {
        let env = Env::new_unpriced()?;
        let original_timestamp = env.pic.get_time().as_nanos_since_unix_epoch() / 1_000_000_000;
        update::<_, ()>(
            &env.pic,
            env.cmc,
            "debug_set_rate_timestamp",
            original_timestamp,
        )?;
        env.price_once()?;
        let first = env.pricing()?;

        // Reach the following epoch so its freeze is more than seven days after
        // the deliberately fixed CMC observation timestamp.
        let mut now = original_timestamp;
        env.pic.advance_time(std::time::Duration::from_secs(
            first.next_effective_at - now,
        ));
        env.price_once()?;
        let preparing = env.pricing()?;
        now = env.pic.get_time().as_nanos_since_unix_epoch() / 1_000_000_000;
        env.pic.advance_time(std::time::Duration::from_secs(
            preparing.next_freeze_at - now,
        ));
        env.price_once()?;
        let frozen = env.pricing()?;
        assert_eq!(frozen.next, Some(frozen.current));
        assert!(frozen.next_carried_forward_due_to_stale_rate);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn pricing_observation_skips_the_day_before_spending_into_reserve() -> Result<()> {
        let env = Env::new_unpriced_with_cycles(1_030_000_000_000)?;
        env.price_once()?;
        assert_eq!(
            query::<_, u64>(&env.pic, env.cmc, "debug_pricing_calls", ())?,
            0,
            "the CMC rate call must not be issued when its cost would encroach on reserve"
        );
        assert!(!env.pricing()?.initialized);

        env.pic.add_cycles(env.event_horizon, 200_000_000_000_000);
        env.price_once()?;
        assert_eq!(
            query::<_, u64>(&env.pic, env.cmc, "debug_pricing_calls", ())?,
            0,
            "a reserve skip consumes the day's single observation opportunity"
        );

        env.pic.advance_time(std::time::Duration::from_secs(86_400));
        env.price_once()?;
        assert_eq!(
            query::<_, u64>(&env.pic, env.cmc, "debug_pricing_calls", ())?,
            1
        );
        assert!(env.pricing()?.initialized);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn subscriber_trap_does_not_hold_reader_cursor() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;
        env.admit(7, None, 1_000_000_000)?;
        update::<_, ()>(&env.pic, env.subscriber, "debug_set_trap", true)?;
        let source = account_id(Principal::from_slice(&[9]), [0; 32]);
        env.append(
            source.clone(),
            account_id(env.subscriber, numbered(7)),
            1,
            None,
        )?;
        env.poll()?;
        for _ in 0..5 {
            env.pic.tick();
        }
        let after_failed = env.state()?.observed_next_block;
        update::<_, ()>(&env.pic, env.subscriber, "debug_set_trap", false)?;
        env.append(source, account_id(env.subscriber, numbered(7)), 1, None)?;
        env.poll()?;
        env.wait_for_pokes(1)?;
        assert!(
            env.state()?.observed_next_block > after_failed,
            "reader continues after disposable poke failure"
        );
        assert_eq!(
            query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?,
            1,
            "only successful poke commits in trap mock"
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn legacy_archive_ranges_are_bounded_and_failures_hold_the_next_prefix() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;
        env.admit_global(GLOBAL_BASE_E8S)?;
        let start = env.state()?.observed_next_block;
        env.append_ledger_batch(DebugBatchKind::Irrelevant, 5)?;
        let first = env.archive(env.ledger, start + 2)?;
        let second = env.archive(env.ledger, start + 4)?;
        for (archive, floor) in [(first, start), (second, start + 2)] {
            update::<_, ()>(
                &env.pic,
                archive,
                "debug_set_archive_window",
                (floor, floor + 2),
            )?;
        }
        update::<_, ()>(&env.pic, first, "debug_set_archive_reply_limit", 1u64)?;
        let routes = |method| {
            vec![
                ArchiveRoute::new(second, method, vec![(start + 2, 2)]),
                ArchiveRoute::new(first, "read_legacy_history", vec![(start, 2)]),
            ]
        };
        let before = env.subscriber_observation()?.pokes;

        for method in ["archive_wrong_wire", "no_such_archive_method"] {
            env.set_archive_routes(env.ledger, routes(method))?;
            env.poll()?;
            assert_eq!(env.state()?.observed_next_block, start + 2);
            assert_eq!(env.subscriber_observation()?.pokes, before);
        }
        env.set_archive_routes(env.ledger, routes("read_legacy_history"))?;
        for error in [Some(true), Some(false)] {
            update::<_, ()>(&env.pic, second, "debug_set_archive_error", error)?;
            env.poll()?;
            assert_eq!(env.state()?.observed_next_block, start + 2);
            assert_eq!(env.state()?.admission_next_block, start + 2);
            assert_eq!(env.subscriber_observation()?.pokes, before);
        }
        update::<_, ()>(&env.pic, second, "debug_set_archive_error", None::<bool>)?;
        env.set_archive_routes(env.ledger, routes("wait_for_legacy_history"))?;
        update::<_, ()>(&env.pic, second, "debug_hold_archive", true)?;
        let poll = env
            .pic
            .submit_call(
                env.event_horizon,
                Principal::anonymous(),
                "debug_poll_once",
                encode_one(())?,
            )
            .map_err(|e| anyhow!("{e:?}"))?;
        let mut entered = false;
        for _ in 0..20 {
            env.pic.tick();
            entered = query(&env.pic, second, "debug_archive_entered", ())?;
            if entered {
                break;
            }
        }
        assert!(entered, "archive must hold the in-flight request");
        env.pic.advance_time(std::time::Duration::from_secs(301));
        env.pic.await_call(poll).map_err(|e| anyhow!("{e:?}"))?;
        assert_eq!(env.state()?.observed_next_block, start + 2);
        assert_eq!(env.subscriber_observation()?.pokes, before);
        update::<_, ()>(&env.pic, second, "debug_hold_archive", false)?;
        env.set_archive_routes(env.ledger, routes("read_legacy_history"))?;

        env.poll()?;
        assert_eq!(env.state()?.observed_next_block, start + 5);
        assert_eq!(env.state()?.admission_next_block, start + 5);
        assert!(env.wait_for_pokes(before + 1)?.global_activity);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn shared_icp_multi_page_archive_catch_up_ignores_empty_first_index() -> Result<()> {
        const PAGE: u64 = 512;
        let env = Env::new()?;
        env.poll()?;
        env.admit(7, None, 1_000_000_000)?;
        let start = env.state()?.observed_next_block;
        assert_eq!(env.state()?.admission_next_block, start);

        env.append_observed_batch(DebugBatchKind::Irrelevant, 3 * PAGE)?;
        let live = env.append(
            account_id(Principal::from_slice(&[8]), [0; 32]),
            account_id(env.subscriber, numbered(7)),
            17,
            None,
        )?;
        assert_eq!(live, start + 3 * PAGE);
        update::<_, ()>(&env.pic, env.ledger, "debug_set_first_local_block", live)?;
        let calls_before = query::<_, u64>(
            &env.pic,
            env.event_horizon,
            "debug_legacy_query_blocks_calls",
            (),
        )?;
        let pokes_before = query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?;

        env.poll()?;

        let state = env.state()?;
        assert_eq!(state.admission_next_block, live + 1);
        assert_eq!(state.observed_next_block, live + 1);
        assert_eq!(state.admission_next_block, state.observed_next_block);
        assert_eq!(
            query::<_, u64>(
                &env.pic,
                env.event_horizon,
                "debug_legacy_query_blocks_calls",
                (),
            )? - calls_before,
            4,
            "one poll must traverse three archive-only pages and the live tail"
        );
        env.wait_for_pokes(pokes_before + 1)?;
        assert_eq!(
            query::<_, Vec<PokeMatch>>(&env.pic, env.subscriber, "debug_last_matches", ())?,
            vec![PokeMatch {
                subject: env.subscriber,
                target: WatchTarget::Subaccount(7),
                first_block_index: live,
                max_amount: candid::Nat::from(17u8),
            }]
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn shared_icp_empty_pages_ignore_all_valid_first_index_variations() -> Result<()> {
        const PAGE: u64 = 512;
        let env = Env::new()?;
        env.poll()?;
        env.append_ledger_batch(DebugBatchKind::Irrelevant, 4 * PAGE)?;
        update::<_, ()>(
            &env.pic,
            env.ledger,
            "debug_set_first_local_block",
            4 * PAGE,
        )?;
        env.set_empty_first_overrides(vec![
            DebugEmptyFirstOverride {
                requested_start: 0,
                first_block_index: 0,
            },
            DebugEmptyFirstOverride {
                requested_start: PAGE,
                first_block_index: 2 * PAGE,
            },
            DebugEmptyFirstOverride {
                requested_start: 2 * PAGE,
                first_block_index: 4 * PAGE,
            },
            DebugEmptyFirstOverride {
                requested_start: 3 * PAGE,
                first_block_index: u64::MAX,
            },
        ])?;
        let calls_before = query::<_, u64>(
            &env.pic,
            env.event_horizon,
            "debug_legacy_query_blocks_calls",
            (),
        )?;
        let poke_counts = env.poke_counts()?;

        env.poll()?;

        let state = env.state()?;
        assert_eq!(state.admission_next_block, 4 * PAGE);
        assert_eq!(state.observed_next_block, 4 * PAGE);
        assert_eq!(
            query::<_, u64>(
                &env.pic,
                env.event_horizon,
                "debug_legacy_query_blocks_calls",
                (),
            )? - calls_before,
            4
        );
        assert_eq!(env.poke_counts()?, poke_counts);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn shared_icp_archive_admits_and_matches_only_later_activity() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;
        let source = account_id(Principal::from_slice(&[93]), [0; 32]);
        let target = account_id(env.subscriber, numbered(7));
        env.append(source.clone(), target.clone(), 99, None)?;
        env.append_account_admission(7, None, 1_000_000_000)?;
        let first = env.append(source.clone(), target.clone(), 5, None)?;
        let last = env.append(source, target, 17, None)?;
        let archive = env.archive(env.ledger, last + 1)?;
        update::<_, ()>(&env.pic, archive, "debug_set_archive_reply_limit", 3u64)?;
        let before = env.subscriber_observation()?.pokes;

        env.poll()?;

        assert!(
            env.subscription(7)?.is_some(),
            "archived ICP payout must admit"
        );
        let observation = env.wait_for_pokes(before + 1)?;
        assert_eq!(observation.last_caller, Some(env.event_horizon));
        assert_eq!(
            observation.matches,
            vec![PokeMatch {
                subject: env.subscriber,
                target: WatchTarget::Subaccount(7),
                first_block_index: first,
                max_amount: 17u8.into(),
            }]
        );
        assert_eq!(env.state()?.observed_next_block, last + 1);
        assert_eq!(env.state()?.admission_next_block, last + 1);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn separate_icp_admission_recovers_archived_payout() -> Result<()> {
        let env = Env::new_two_ledgers()?;
        env.poll()?;
        let source = account_id(Principal::from_slice(&[93]), [0; 32]);
        let target = account_id(env.subscriber, numbered(7));
        env.append_observed(source.clone(), target.clone(), 3, None)?;
        env.append_account_admission(7, None, 1_000_000_000)?;
        env.archive(env.ledger, 1)?;
        let before = env.poke_counts()?;

        env.poll()?;

        assert!(
            env.subscription(7)?.is_some(),
            "archived admission payout must admit"
        );
        assert_eq!(env.state()?.admission_next_block, 1);
        assert_eq!(env.state()?.observed_next_block, 1);
        assert_eq!(env.poke_counts()?, before);

        let matching_index = env.append_observed(source, target, 5, None)?;
        env.poll()?;
        let observation = env.wait_for_matches(&[PokeMatch {
            subject: env.subscriber,
            target: WatchTarget::Subaccount(7),
            first_block_index: matching_index,
            max_amount: 5u8.into(),
        }])?;
        assert_eq!(observation.last_caller, Some(env.event_horizon));
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn generic_icrc3_recovers_archived_first_match_before_live_maximum() -> Result<()> {
        let env = Env::new_two_ledgers()?;
        env.poll()?;
        env.admit(7, None, 1_000_000_000)?;
        env.append_observed_batch(DebugBatchKind::Irrelevant, 256)?;
        env.poll()?;
        let source = account_id(Principal::from_slice(&[8]), [0; 32]);
        let target = account_id(env.subscriber, numbered(7));
        let first = env.append_observed(source.clone(), target.clone(), 3, None)?;
        let maximum = "18446744073709551616".parse::<candid::Nat>()?;
        let live = env.append_observed_nat(source, target, maximum.clone())?;
        env.archive(env.observed_ledger, live)?;
        let admission_before = env.state()?.admission_next_block;
        let pokes_before = env.subscriber_observation()?.pokes;

        env.poll()?;

        assert_eq!(env.state()?.observed_next_block, live + 1);
        assert_eq!(env.state()?.admission_next_block, admission_before);
        let observation = env.wait_for_pokes(pokes_before + 1)?;
        assert_eq!(observation.last_caller, Some(env.event_horizon));
        assert_eq!(
            observation.matches,
            vec![PokeMatch {
                subject: env.subscriber,
                target: WatchTarget::Subaccount(7),
                first_block_index: first,
                max_amount: maximum,
            }]
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn generic_icrc3_recovers_archive_between_root_local_blocks() -> Result<()> {
        for available in [true, false] {
            let env = Env::new_two_ledgers()?;
            let ledger = env.observed_ledger;
            env.append_observed_batch(DebugBatchKind::Irrelevant, 100)?;
            env.poll()?;
            env.admit(7, None, 1_000_000_000)?;

            let source = account_id(Principal::from_slice(&[8]), [0; 32]);
            let target = account_id(env.subscriber, numbered(7));
            assert_eq!(
                env.append_observed(source.clone(), target.clone(), 5, None)?,
                100
            );
            assert_eq!(
                env.append_observed(source.clone(), target.clone(), 17, None)?,
                101
            );
            assert_eq!(env.append_observed(source, target, 11, None)?, 102);
            let archive = env.archive(ledger, 102)?;
            update::<_, ()>(&env.pic, ledger, "debug_set_first_local_block", 0u64)?;
            update::<_, ()>(
                &env.pic,
                ledger,
                "debug_set_archive_missing_index",
                Some(101u64),
            )?;
            env.set_archive_routes(
                ledger,
                vec![ArchiveRoute::new(
                    archive,
                    "record_icrc_archive_request",
                    vec![(101, 1)],
                )],
            )?;
            if !available {
                update::<_, ()>(&env.pic, archive, "debug_set_archive_reply_limit", 0u64)?;
            }
            let requests =
                || query::<_, Vec<(u64, u64)>>(&env.pic, archive, "debug_archive_requests", ());
            let pokes = env.subscriber_observation()?.pokes;

            env.poll()?;

            if !available {
                assert_eq!(
                    env.state()?.observed_next_block,
                    101,
                    "commit block 100 and stop at the unavailable block 101"
                );
                assert_eq!(requests()?, vec![(101, 1)]);
                assert_eq!(env.subscriber_observation()?.pokes, pokes);

                update::<_, ()>(&env.pic, archive, "debug_set_archive_reply_limit", 256u64)?;
                env.poll()?;
            }
            assert_eq!(env.state()?.observed_next_block, 103);
            assert_eq!(requests()?, vec![(101, 1); if available { 1 } else { 2 }]);
            let recovered = env.wait_for_pokes(pokes + 1)?;
            assert_eq!(
                recovered.matches,
                vec![PokeMatch {
                    subject: env.subscriber,
                    target: WatchTarget::Subaccount(7),
                    first_block_index: if available { 100 } else { 101 },
                    max_amount: 17u8.into(),
                }]
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn generic_icrc3_routes_disjoint_ranges_with_bounded_redirects() -> Result<()> {
        let env = Env::new_two_ledgers()?;
        let ledger = env.observed_ledger;
        // The root exposes an archive route even before bootstrap. A zero-length
        // read must still establish the prospective tip without calling it.
        env.append_observed_batch(DebugBatchKind::Irrelevant, 1)?;
        let relay = env.archive(ledger, 1)?;
        let method = "record_icrc_archive_request";
        let requests =
            |archive| query::<_, Vec<(u64, u64)>>(&env.pic, archive, "debug_archive_requests", ());
        let calls = |archive| Ok::<_, anyhow::Error>(requests(archive)?.len());
        env.set_archive_routes(ledger, vec![ArchiveRoute::new(relay, method, vec![(0, 1)])])?;
        env.poll()?;
        assert_eq!(env.state()?.observed_next_block, 1);
        assert_eq!(calls(relay)?, 0);

        env.admit_global(GLOBAL_BASE_E8S)?;
        env.append_observed_batch(DebugBatchKind::Irrelevant, 4)?;
        env.poll()?;
        assert_eq!(env.state()?.observed_next_block, 5);
        assert_eq!(calls(relay)?, 0, "root-local pages use no archive call");
        let live_only = env.wait_for_pokes(1)?;
        assert!(live_only.global_activity);

        env.append_observed_batch(DebugBatchKind::Irrelevant, 7)?;
        let archive = env.archive(ledger, 11)?;
        // The first group describes a later segment. The second group has two
        // disjoint arguments. Its first interval deliberately starts below c.
        env.set_archive_routes(
            ledger,
            vec![
                ArchiveRoute::new(archive, method, vec![(7, 2)]),
                ArchiveRoute::new(relay, method, vec![(4, 3), (9, 2)]),
            ],
        )?;
        env.set_archive_routes(relay, vec![ArchiveRoute::new(relay, method, vec![(0, 11)])])?;
        update::<_, ()>(&env.pic, relay, "debug_set_archive_window", (5u64, 7u64))?;

        env.poll()?;

        assert_eq!(calls(relay)?, 16);
        assert_eq!(calls(archive)?, 0);
        assert_eq!(env.state()?.observed_next_block, 5);
        assert_eq!(env.subscriber_observation()?.pokes, live_only.pokes);
        assert!(env
            .public_logs()?
            .contains("archive callback limit reached"));

        // The same root route now resolves through another principal with a
        // broader referral. A one-block reply requires fresh root discovery.
        env.set_archive_routes(
            relay,
            vec![ArchiveRoute::new(archive, method, vec![(0, 11)])],
        )?;
        update::<_, ()>(&env.pic, relay, "debug_set_archive_window", (5u64, 11u64))?;
        update::<_, ()>(&env.pic, archive, "debug_set_archive_reply_limit", 1u64)?;
        env.poll()?;
        assert_eq!(env.state()?.observed_next_block, 12);
        assert_eq!(calls(relay)?, 20);
        assert_eq!(
            requests(archive)?,
            vec![(5, 2), (6, 1), (7, 2), (8, 1), (9, 2), (10, 1)]
        );
        let recovered = env.wait_for_pokes(live_only.pokes + 1)?;
        assert!(recovered.global_activity);
        assert_eq!(recovered.last_caller, Some(env.event_horizon));
        env.append_observed_batch(DebugBatchKind::Irrelevant, 4)?;
        let archive = env.archive(ledger, 15)?;
        env.set_archive_routes(
            ledger,
            vec![ArchiveRoute::new(archive, method, vec![(12, 3)])],
        )?;
        update::<_, ()>(
            &env.pic,
            archive,
            "debug_set_archive_missing_index",
            Some(13u64),
        )?;
        env.poll()?;
        // Block 12 committed; the missing block 13 remains the next cursor.
        assert_eq!(env.state()?.observed_next_block, 13);
        assert_eq!(env.subscriber_observation()?.pokes, recovered.pokes);
        assert!(env
            .public_logs()?
            .contains("unexplained hole cursor=13 block=14"));
        update::<_, ()>(
            &env.pic,
            archive,
            "debug_set_archive_missing_index",
            None::<u64>,
        )?;
        env.poll()?;
        assert_eq!(env.state()?.observed_next_block, 16);
        assert!(env.wait_for_pokes(recovered.pokes + 1)?.global_activity);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn unavailable_archive_holds_cursor_and_live_suffix_until_recovery() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;
        env.admit(7, None, 1_000_000_000)?;
        let source = account_id(Principal::from_slice(&[93]), [0; 32]);
        let target = account_id(env.subscriber, numbered(7));
        let first = env.append(source.clone(), target.clone(), 5, None)?;
        let live = env.append(source, target, 17, None)?;
        let archive = env.archive(env.ledger, live)?;
        let before = env.poke_counts()?;
        update::<_, ()>(&env.pic, archive, "debug_set_archive_reply_limit", 0u64)?;

        env.poll()?;

        assert_eq!(env.state()?.observed_next_block, first);
        assert_eq!(env.state()?.admission_next_block, first);
        assert_eq!(env.poke_counts()?, before);
        update::<_, ()>(&env.pic, archive, "debug_set_archive_reply_limit", 1u64)?;
        env.poll()?;
        env.wait_for_matches(&[PokeMatch {
            subject: env.subscriber,
            target: WatchTarget::Subaccount(7),
            first_block_index: first,
            max_amount: 17u8.into(),
        }])?;
        assert_eq!(env.state()?.observed_next_block, live + 1);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn economy_scheduler_releases_lane_on_archive_failure_then_catches_up() -> Result<()> {
        const PAGE: u64 = 512;
        let env = Env::new()?;
        env.poll()?;
        env.admit(7, None, 1_000_000_000)?;
        let start = env.state()?.observed_next_block;
        env.append_ledger_batch(DebugBatchKind::Irrelevant, 3 * PAGE)?;
        let live = env.append(
            account_id(Principal::from_slice(&[8]), [0; 32]),
            account_id(env.subscriber, numbered(7)),
            29,
            None,
        )?;
        assert_eq!(live, start + 3 * PAGE);
        let archive = env.archive(env.ledger, live)?;
        update::<_, ()>(&env.pic, archive, "debug_set_archive_reply_limit", 0u64)?;
        env.set_scheduler_liquid_cycles_override(Some(2_000_000_000_000))?;
        let calls_before = query::<_, u64>(
            &env.pic,
            env.event_horizon,
            "debug_legacy_query_blocks_calls",
            (),
        )?;
        let starts_before = env.scheduler_lane_counts("poll")?[0];
        update::<_, ()>(&env.pic, env.event_horizon, "debug_start_schedulers", ())?;
        for _ in 0..40 {
            env.pic.tick();
            if env.public_logs()?.contains("invalid archive block count") {
                break;
            }
        }
        assert_eq!(env.state()?.observed_next_block, start);
        assert_eq!(env.scheduler_lane_state("poll")?, [false, true]);
        assert_eq!(env.scheduler_lane_counts("poll")?[0] - starts_before, 1);
        assert!(env.public_logs()?.contains("invalid archive block count"));
        assert_eq!(env.subscriber_observation()?.pokes, 0);
        update::<_, ()>(&env.pic, archive, "debug_set_archive_reply_limit", PAGE)?;
        env.pic.advance_time(std::time::Duration::from_secs(3601));
        for _ in 0..100 {
            env.pic.tick();
            if env.state()?.observed_next_block == live + 1 {
                break;
            }
        }

        assert_eq!(env.state()?.polling_mode, PollingMode::Economy);
        assert_eq!(env.state()?.observed_next_block, live + 1);
        assert_eq!(env.state()?.admission_next_block, live + 1);
        assert_eq!(env.scheduler_lane_counts("poll")?[0] - starts_before, 2);
        assert_eq!(
            query::<_, u64>(
                &env.pic,
                env.event_horizon,
                "debug_legacy_query_blocks_calls",
                (),
            )? - calls_before,
            5,
            "one failed root page followed by a complete scheduled catch-up"
        );
        assert_eq!(env.scheduler_lane_state("poll")?, [false, true]);
        env.wait_for_matches(&[PokeMatch {
            subject: env.subscriber,
            target: WatchTarget::Subaccount(7),
            first_block_index: live,
            max_amount: candid::Nat::from(29u8),
        }])?;
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn invalid_icrc_envelope_fails_before_archive_retrieval() -> Result<()> {
        let env = Env::new_two_ledgers()?;
        env.poll()?;
        env.append_observed_batch(DebugBatchKind::Irrelevant, 256)?;
        let archive = env.archive(env.observed_ledger, 256)?;
        env.set_archive_routes(
            env.observed_ledger,
            vec![ArchiveRoute::new(
                archive,
                "record_icrc_archive_request",
                vec![(0, 256)],
            )],
        )?;
        let requests =
            || query::<_, Vec<(u64, u64)>>(&env.pic, archive, "debug_archive_requests", ());
        update::<_, ()>(
            &env.pic,
            env.observed_ledger,
            "debug_set_icrc_excess_live_starts",
            vec![0u64],
        )?;
        let poke_counts = env.poke_counts()?;

        env.poll()?;

        assert_eq!(
            env.state()?.observed_next_block,
            0,
            "structurally invalid block vector must be rejected before archive retrieval"
        );
        assert!(env
            .public_logs()?
            .contains("OBSERVED_LEDGER_UNAVAILABLE excessive blocks"));
        assert_eq!(env.poke_counts()?, poke_counts);
        assert!(requests()?.is_empty());

        update::<_, ()>(
            &env.pic,
            env.observed_ledger,
            "debug_set_icrc_excess_live_starts",
            Vec::<u64>::new(),
        )?;
        env.poll()?;
        assert_eq!(env.state()?.observed_next_block, 256);
        assert_eq!(requests()?, vec![(0, 256)]);
        assert_eq!(env.poke_counts()?, poke_counts);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn valid_icrc_archive_prefix_survives_malformed_live_suffix() -> Result<()> {
        let env = Env::new_two_ledgers()?;
        env.poll()?;
        env.append_observed_batch(DebugBatchKind::Irrelevant, 128)?;
        update::<_, u64>(
            &env.pic,
            env.observed_ledger,
            "debug_append_malformed_transfer",
            (),
        )?;
        update::<_, ()>(
            &env.pic,
            env.observed_ledger,
            "debug_set_first_local_block",
            128u64,
        )?;
        let poke_counts = env.poke_counts()?;

        env.poll()?;

        assert_eq!(
            env.state()?.observed_next_block,
            128,
            "the fetched archive prefix is durable through a malformed root-local suffix"
        );
        assert_eq!(env.poke_counts()?, poke_counts);
        assert!(env
            .public_logs()?
            .contains("OBSERVED_LEDGER_UNAVAILABLE account is not an array"));
        update::<_, ()>(
            &env.pic,
            env.observed_ledger,
            "debug_repair_last_transfer",
            Append {
                from: account_id(Principal::from_slice(&[96]), [0; 32]),
                to: account_id(Principal::from_slice(&[97]), [0; 32]),
                amount_e8s: 1,
                icrc1_memo: None,
            },
        )?;
        env.poll()?;
        assert_eq!(env.state()?.observed_next_block, 129);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn icrc_duplicate_ids_deduplicate_identical_values_and_reject_conflicts() -> Result<()> {
        let env = Env::new_two_ledgers()?;
        env.poll()?;
        env.admit(7, None, 1_000_000_000)?;
        let matching_index = env.append_observed(
            account_id(Principal::from_slice(&[8]), [0; 32]),
            account_id(env.subscriber, numbered(7)),
            31,
            None,
        )?;
        update::<_, ()>(
            &env.pic,
            env.observed_ledger,
            "debug_set_icrc_duplicate_reply",
            Some(DebugIcrcDuplicateReply {
                requested_start: 0,
                conflicting: true,
            }),
        )?;
        let poke_counts = env.poke_counts()?;

        env.poll()?;

        assert_eq!(env.state()?.observed_next_block, 0);
        assert_eq!(env.poke_counts()?, poke_counts);
        assert!(env
            .public_logs()?
            .contains("OBSERVED_LEDGER_UNAVAILABLE conflicting duplicate block id=0"));

        update::<_, ()>(
            &env.pic,
            env.observed_ledger,
            "debug_set_icrc_duplicate_reply",
            Some(DebugIcrcDuplicateReply {
                requested_start: 0,
                conflicting: false,
            }),
        )?;
        env.poll()?;
        assert_eq!(env.state()?.observed_next_block, 1);
        env.wait_for_matches(&[PokeMatch {
            subject: env.subscriber,
            target: WatchTarget::Subaccount(7),
            first_block_index: matching_index,
            max_amount: candid::Nat::from(31u8),
        }])?;
        assert_eq!(env.subscriber_observation()?.pokes, 1);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn admission_at_page_end_survives_next_page_failure_and_matches_on_retry() -> Result<()> {
        const PAGE: u64 = 512;
        let env = Env::new()?;
        env.poll()?;
        let start = env.state()?.observed_next_block;
        let compact = env.subscriber.to_text().replace('-', "");
        let memo = format!("{compact}.7").into_bytes();
        env.set_route(memo.clone(), 1_000_000_000)?;
        env.append_ledger_batch(DebugBatchKind::Irrelevant, PAGE - 1)?;
        assert_eq!(
            env.append(
                account_id(env.faucet, [0; 32]),
                account_id(env.event_horizon, [0; 32]),
                1,
                Some(memo),
            )?,
            start + PAGE - 1
        );
        assert_eq!(
            env.append(
                account_id(Principal::from_slice(&[8]), [0; 32]),
                account_id(env.subscriber, numbered(7)),
                37,
                None,
            )?,
            start + PAGE
        );
        env.set_legacy_reject_starts(vec![start + PAGE])?;
        let poke_counts = env.poke_counts()?;

        env.poll()?;

        assert_eq!(env.state()?.observed_next_block, start + PAGE);
        assert_eq!(env.state()?.admission_next_block, start + PAGE);
        assert!(env.subscription(7)?.is_some());
        assert_eq!(env.poke_counts()?, poke_counts);
        assert!(env
            .public_logs()?
            .contains("SHARED_ICP_LEDGER_UNAVAILABLE query_blocks transport"));

        env.set_legacy_reject_starts(vec![])?;
        env.poll()?;
        assert_eq!(env.state()?.observed_next_block, start + PAGE + 1);
        env.wait_for_matches(&[PokeMatch {
            subject: env.subscriber,
            target: WatchTarget::Subaccount(7),
            first_block_index: start + PAGE,
            max_amount: candid::Nat::from(37u8),
        }])?;
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn sparse_reader_failures_reset_on_recovery_and_archive_success_is_quiet() -> Result<()> {
        let env = Env::new_two_ledgers()?;
        env.poll()?;
        update::<_, u64>(
            &env.pic,
            env.observed_ledger,
            "debug_append_malformed_transfer",
            (),
        )?;
        let cursor = env.state()?.observed_next_block;

        env.poll()?;
        env.poll()?;
        assert_eq!(env.state()?.observed_next_block, cursor);
        assert_eq!(
            env.public_logs()?
                .matches("OBSERVED_LEDGER_UNAVAILABLE")
                .count(),
            1,
            "repeated failures in one episode are suppressed"
        );

        env.pic.advance_time(std::time::Duration::from_secs(86_400));
        env.price_once()?;
        assert_eq!(env.state()?.observed_next_block, cursor);
        assert!(
            env.public_logs()?.matches("HEALTH day=").count() >= 2,
            "daily maintenance health is independent of reader success"
        );

        update::<_, ()>(
            &env.pic,
            env.observed_ledger,
            "debug_repair_last_transfer",
            Append {
                from: account_id(Principal::from_slice(&[96]), [0; 32]),
                to: account_id(Principal::from_slice(&[97]), [0; 32]),
                amount_e8s: 1,
                icrc1_memo: None,
            },
        )?;
        env.poll()?;
        update::<_, u64>(
            &env.pic,
            env.observed_ledger,
            "debug_append_malformed_transfer",
            (),
        )?;
        env.poll()?;
        assert_eq!(
            env.public_logs()?
                .matches("OBSERVED_LEDGER_UNAVAILABLE")
                .count(),
            2,
            "a successful scan clears the episode for a later failure"
        );

        update::<_, ()>(
            &env.pic,
            env.observed_ledger,
            "debug_repair_last_transfer",
            Append {
                from: account_id(Principal::from_slice(&[98]), [0; 32]),
                to: account_id(Principal::from_slice(&[99]), [0; 32]),
                amount_e8s: 1,
                icrc1_memo: None,
            },
        )?;
        env.poll()?;
        let archive_start = env.state()?.observed_next_block;
        env.append_observed_batch(DebugBatchKind::Irrelevant, 3 * 256)?;
        update::<_, ()>(
            &env.pic,
            env.observed_ledger,
            "debug_set_first_local_block",
            archive_start + 3 * 256,
        )?;
        env.poll()?;
        assert_eq!(env.state()?.observed_next_block, archive_start + 3 * 256);
        assert_eq!(
            env.public_logs()?
                .matches("HISTORY_GAP stream=observed")
                .count(),
            0,
            "successful archive reads are ordinary processing"
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn unexplained_ledger_hole_preserves_cursor_until_callback_is_available() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;
        let source = account_id(Principal::from_slice(&[8]), [0; 32]);
        let destination = account_id(Principal::from_slice(&[9]), [0; 32]);
        for _ in 0..5 {
            env.append(source.clone(), destination.clone(), 1_000_000, None)?;
        }
        update::<_, ()>(&env.pic, env.ledger, "debug_set_first_local_block", 3u64)?;
        update::<_, ()>(&env.pic, env.ledger, "debug_suppress_archive_info", true)?;
        let calls_before = query::<_, u64>(
            &env.pic,
            env.event_horizon,
            "debug_legacy_query_blocks_calls",
            (),
        )?;
        env.poll()?;
        assert_eq!(
            env.state()?.observed_next_block,
            0,
            "unexplained hole must be retried"
        );
        assert_eq!(
            query::<_, u64>(
                &env.pic,
                env.event_horizon,
                "debug_legacy_query_blocks_calls",
                (),
            )? - calls_before,
            1
        );
        assert!(env
            .public_logs()?
            .contains("SHARED_ICP_LEDGER_UNAVAILABLE unexplained hole cursor=0 first=3"));

        update::<_, ()>(&env.pic, env.ledger, "debug_suppress_archive_info", false)?;
        env.poll()?;
        assert_eq!(env.state()?.observed_next_block, 5);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn transaction_after_pinned_boundary_waits_for_following_poll() -> Result<()> {
        for archived in [false, true] {
            let env = Env::new()?;
            env.poll()?;
            let memo = env.admit(7, None, 1_000_000_000)?;

            // Put a qualifying Faucet transfer at the head so processing the pinned page
            // reaches the existing Historian await after the Ledger response is captured.
            let payout = env.append(
                account_id(env.faucet, [0; 32]),
                account_id(env.event_horizon, [0; 32]),
                1,
                Some(memo),
            )?;
            if archived {
                env.archive(env.ledger, payout + 1)?;
            }
            let poll = env
                .pic
                .submit_call(
                    env.event_horizon,
                    Principal::anonymous(),
                    "debug_poll_once",
                    encode_one(())?,
                )
                .map_err(|e| anyhow!("submit poll: {e:?}"))?;
            // First round starts the poll; second executes the Ledger query and fixes its
            // chain_length response before this transaction is appended.
            env.pic.tick();
            env.pic.tick();
            if archived {
                // Begin the archive call with the root response already pinned.
                env.pic.tick();
            }

            env.append(
                account_id(Principal::from_slice(&[9]), [0; 32]),
                account_id(env.subscriber, numbered(7)),
                1,
                None,
            )?;
            env.pic
                .await_call(poll)
                .map_err(|e| anyhow!("await poll: {e:?}"))?;
            assert_eq!(
                query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?,
                0,
                "transaction beyond the pinned boundary must not be poked in this poll"
            );

            env.poll()?;
            env.wait_for_pokes(1)?;
            assert_eq!(
                query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?,
                1,
                "following poll must process the deferred transaction"
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn funding_sweep_uses_legacy_transfer_and_reaches_cmc() -> Result<()> {
        let env = Env::new()?;
        update::<_, ()>(
            &env.pic,
            env.ledger,
            "debug_set_balance",
            SetBalance {
                account: Account {
                    owner: env.event_horizon,
                    subaccount: None,
                },
                e8s: 100_000_000,
            },
        )?;
        env.fund()?;
        assert_eq!(
            query::<_, u64>(&env.pic, env.ledger, "debug_accepted_legacy_transfers", ())?,
            1
        );
        assert_eq!(query::<_, u64>(&env.pic, env.cmc, "debug_calls", ())?, 1);
        assert!(env.state()?.cmc_state.contains("Idle"));
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn disabled_destination_preserves_single_leg_funding_and_resets_policy() -> Result<()> {
        let env = Env::new_disabled()?;
        assert_eq!(
            query::<_, InstanceInfo>(&env.pic, env.event_horizon, "get_instance", ())?
                .surplus_canister,
            None
        );
        env.set_surplus_level(19)?;
        env.set_balance(100_000_000)?;
        env.fund()?;
        assert_eq!(env.accepted_with_memo(SURPLUS_TRANSFER_MEMO)?, 0);
        assert_eq!(
            query::<_, u64>(&env.pic, env.ledger, "debug_accepted_legacy_transfers", ())?,
            1
        );
        let state = env.state()?;
        assert_eq!(state.surplus_destination, None);
        assert!(state.surplus_policy.contains("initialized: false"));
        assert!(state.surplus_policy.contains("diversion_level: 0"));
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn fresh_install_funding_is_idle_and_cmc_only_plan_has_no_surplus() -> Result<()> {
        let env = Env::new_disabled()?;
        assert!(env.state()?.cmc_state.contains("Idle"));
        env.set_balance(100_000_000)?;
        update::<_, ()>(
            &env.pic,
            env.cmc,
            "debug_set_behavior",
            CmcBehavior::Processing,
        )?;
        env.fund()?;
        let pending = env.state()?.cmc_state;
        assert!(pending.contains("CmcNotifyPending"));
        assert!(pending.contains("planned_surplus: None"));
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn retained_top_up_completes_before_surplus_can_leave() -> Result<()> {
        let env = Env::new()?;
        assert_eq!(
            query::<_, InstanceInfo>(&env.pic, env.event_horizon, "get_instance", ())?
                .surplus_canister,
            Some(env.subscriber)
        );
        let initial = env.state()?;
        assert_eq!(initial.surplus_destination, Some(env.subscriber));
        assert!(initial.surplus_policy.contains("initialized: false"));
        assert!(initial.surplus_policy.contains("diversion_level: 0"));
        env.set_liquid_cycles_override(Some(200_000_000_000_000))?;
        env.set_surplus_level(19)?;
        env.set_balance(100_000_000)?;
        update::<_, ()>(
            &env.pic,
            env.cmc,
            "debug_set_behavior",
            CmcBehavior::Processing,
        )?;
        env.fund()?;
        assert!(env.state()?.cmc_state.contains("CmcNotifyPending"));
        assert!(env
            .state()?
            .cmc_state
            .contains("planned_surplus: Some(PlannedSurplus"));
        assert!(env.state()?.cmc_state.contains("amount_e8s: 94981000"));
        assert_eq!(env.accepted_with_memo(SURPLUS_TRANSFER_MEMO)?, 0);

        update::<_, ()>(&env.pic, env.cmc, "debug_set_behavior", CmcBehavior::Ok)?;
        env.fund()?;
        assert_eq!(env.accepted_with_memo(SURPLUS_TRANSFER_MEMO)?, 1);
        assert_eq!(
            env.accepted_destinations_with_memo(SURPLUS_TRANSFER_MEMO)?,
            vec![legacy_account_id(env.subscriber, [0; 32])],
            "configured canister principal derives its default ICP AccountIdentifier"
        );
        assert!(env.state()?.cmc_state.contains("Idle"));
        assert_eq!(env.raw_balance()?, 0);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn cycles_falling_after_planning_cancel_surplus_and_reclassify_later() -> Result<()> {
        let env = Env::new()?;
        env.set_liquid_cycles_override(Some(200_000_000_000_000))?;
        env.set_surplus_level(19)?;
        env.set_balance(100_000_000)?;
        update::<_, ()>(
            &env.pic,
            env.cmc,
            "debug_set_behavior",
            CmcBehavior::Processing,
        )?;
        env.fund()?;
        assert!(env.state()?.cmc_state.contains("CmcNotifyPending"));

        env.set_liquid_cycles_override(Some(149_000_000_000_000))?;
        update::<_, ()>(&env.pic, env.cmc, "debug_set_behavior", CmcBehavior::Ok)?;
        env.fund()?;
        assert_eq!(env.accepted_with_memo(SURPLUS_TRANSFER_MEMO)?, 0);
        assert!(env.state()?.cmc_state.contains("Idle"));
        assert_eq!(env.raw_balance()?, 94_991_000);

        env.poll()?;
        env.fund()?;
        assert_eq!(env.accepted_with_memo(SURPLUS_TRANSFER_MEMO)?, 0);
        assert_eq!(env.accepted_with_memo(u64::from_be_bytes(*b"EHPROBE1"))?, 1);
        assert_eq!(env.raw_balance()?, 1_680_001);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn new_icp_arriving_during_plan_is_not_incorporated() -> Result<()> {
        let env = Env::new()?;
        env.set_liquid_cycles_override(Some(200_000_000_000_000))?;
        env.set_surplus_level(19)?;
        env.set_balance(100_000_000)?;
        update::<_, ()>(
            &env.pic,
            env.cmc,
            "debug_set_behavior",
            CmcBehavior::Processing,
        )?;
        env.fund()?;
        assert_eq!(env.raw_balance()?, 94_991_000);
        env.set_balance(144_991_000)?;

        update::<_, ()>(&env.pic, env.cmc, "debug_set_behavior", CmcBehavior::Ok)?;
        env.fund()?;
        assert_eq!(env.raw_balance()?, 50_000_000);
        assert_eq!(env.accepted_with_memo(SURPLUS_TRANSFER_MEMO)?, 1);

        env.poll()?;
        env.fund()?;
        assert_eq!(env.accepted_with_memo(u64::from_be_bytes(*b"EHPROBE1"))?, 1);
        assert_eq!(env.raw_balance()?, 1_680_001);
        assert_eq!(env.accepted_with_memo(SURPLUS_TRANSFER_MEMO)?, 2);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn surplus_lost_response_recovers_duplicate_across_upgrade() -> Result<()> {
        let env = Env::new()?;
        env.set_liquid_cycles_override(Some(200_000_000_000_000))?;
        env.set_surplus_level(19)?;
        env.set_balance(100_000_000)?;
        update::<_, ()>(
            &env.pic,
            env.ledger,
            "debug_set_surplus_legacy_behavior",
            LegacyBehavior::DropResponseAfterAccept,
        )?;
        env.fund()?;
        assert_eq!(env.accepted_with_memo(SURPLUS_TRANSFER_MEMO)?, 1);
        let pending = env.state()?.cmc_state;
        assert!(pending.contains("SurplusTransferPending"));

        env.upgrade_same_debug_wasm()?;
        assert_eq!(env.state()?.cmc_state, pending);
        update::<_, ()>(
            &env.pic,
            env.ledger,
            "debug_set_surplus_legacy_behavior",
            LegacyBehavior::Normal,
        )?;
        env.fund()?;
        assert_eq!(env.accepted_with_memo(SURPLUS_TRANSFER_MEMO)?, 1);
        assert!(env.state()?.cmc_state.contains("Idle"));
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn uncertain_surplus_transfer_stays_bound_to_original_destination() -> Result<()> {
        let env = Env::new()?;
        let destination_a = legacy_account_id(env.subscriber, [0; 32]);
        let destination_b = legacy_account_id(env.historian, [0; 32]);
        env.set_liquid_cycles_override(Some(200_000_000_000_000))?;
        env.set_surplus_level(19)?;
        env.set_balance(100_000_000)?;
        update::<_, ()>(
            &env.pic,
            env.ledger,
            "debug_set_surplus_legacy_behavior",
            LegacyBehavior::DropResponseAfterAccept,
        )?;
        env.fund()?;
        assert_eq!(
            env.accepted_destinations_with_memo(SURPLUS_TRANSFER_MEMO)?,
            vec![destination_a.clone()]
        );
        let pending = env.state()?.cmc_state;
        assert!(pending.contains("SurplusTransferPending"));
        assert!(pending.contains(&format!("memo: {SURPLUS_TRANSFER_MEMO}")));

        env.upgrade_same_debug_wasm()?;
        env.set_surplus_canister(Some(env.historian))?;
        update::<_, ()>(
            &env.pic,
            env.ledger,
            "debug_set_surplus_legacy_behavior",
            LegacyBehavior::Normal,
        )?;
        env.fund()?;
        assert_eq!(
            env.accepted_destinations_with_memo(SURPLUS_TRANSFER_MEMO)?,
            vec![destination_a]
        );

        env.set_balance(100_000_000)?;
        env.fund()?;
        assert_eq!(
            env.accepted_destinations_with_memo(SURPLUS_TRANSFER_MEMO)?,
            vec![legacy_account_id(env.subscriber, [0; 32]), destination_b]
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn retained_plan_carries_original_surplus_identity_across_config_change() -> Result<()> {
        let env = Env::new()?;
        let destination_a = legacy_account_id(env.subscriber, [0; 32]);
        env.set_liquid_cycles_override(Some(200_000_000_000_000))?;
        env.set_surplus_level(19)?;
        env.set_balance(100_000_000)?;
        update::<_, ()>(
            &env.pic,
            env.cmc,
            "debug_set_behavior",
            CmcBehavior::Processing,
        )?;
        env.fund()?;
        let pending = env.state()?.cmc_state;
        assert!(pending.contains("CmcNotifyPending"));
        assert!(pending.contains("planned_surplus: Some(PlannedSurplus"));
        assert!(pending.contains(&format!("memo: {SURPLUS_TRANSFER_MEMO}")));

        env.set_surplus_canister(Some(env.historian))?;
        update::<_, ()>(&env.pic, env.cmc, "debug_set_behavior", CmcBehavior::Ok)?;
        env.fund()?;
        assert_eq!(
            env.accepted_destinations_with_memo(SURPLUS_TRANSFER_MEMO)?,
            vec![destination_a]
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn disabling_destination_does_not_cancel_pending_surplus_identity() -> Result<()> {
        let env = Env::new()?;
        let destination_a = legacy_account_id(env.subscriber, [0; 32]);
        env.set_liquid_cycles_override(Some(200_000_000_000_000))?;
        env.set_surplus_level(19)?;
        env.set_balance(100_000_000)?;
        update::<_, ()>(
            &env.pic,
            env.ledger,
            "debug_set_surplus_legacy_behavior",
            LegacyBehavior::DropResponseAfterAccept,
        )?;
        env.fund()?;
        env.set_surplus_canister(None)?;
        update::<_, ()>(
            &env.pic,
            env.ledger,
            "debug_set_surplus_legacy_behavior",
            LegacyBehavior::Normal,
        )?;
        env.fund()?;
        assert_eq!(
            env.accepted_destinations_with_memo(SURPLUS_TRANSFER_MEMO)?,
            vec![destination_a]
        );
        assert!(env.state()?.cmc_state.contains("Idle"));

        env.set_balance(100_000_000)?;
        env.fund()?;
        assert_eq!(env.accepted_with_memo(SURPLUS_TRANSFER_MEMO)?, 1);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn surplus_definite_failures_clear_for_conservative_replan() -> Result<()> {
        for behavior in [LegacyBehavior::InsufficientFunds, LegacyBehavior::BadFee] {
            let env = Env::new()?;
            env.set_liquid_cycles_override(Some(200_000_000_000_000))?;
            env.set_surplus_level(19)?;
            env.set_balance(100_000_000)?;
            update::<_, ()>(
                &env.pic,
                env.ledger,
                "debug_set_surplus_legacy_behavior",
                behavior,
            )?;
            env.fund()?;
            assert_eq!(env.accepted_with_memo(SURPLUS_TRANSFER_MEMO)?, 0);
            assert!(env.state()?.cmc_state.contains("Idle"));
            assert_eq!(env.raw_balance()?, 94_991_000);
        }
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn missing_ledger_clean_reject_cancels_surplus_for_replan() -> Result<()> {
        let env = Env::new()?;
        env.set_liquid_cycles_override(Some(200_000_000_000_000))?;
        env.set_surplus_level(19)?;
        env.set_balance(100_000_000)?;
        update::<_, ()>(
            &env.pic,
            env.cmc,
            "debug_set_behavior",
            CmcBehavior::Processing,
        )?;
        env.fund()?;
        assert!(env.state()?.cmc_state.contains("CmcNotifyPending"));

        update::<_, ()>(
            &env.pic,
            env.event_horizon,
            "debug_set_ledger_canister",
            Principal::from_slice(&[99]),
        )?;
        update::<_, ()>(&env.pic, env.cmc, "debug_set_behavior", CmcBehavior::Ok)?;
        env.fund()?;
        assert!(env.state()?.cmc_state.contains("Idle"));
        update::<_, ()>(
            &env.pic,
            env.event_horizon,
            "debug_set_ledger_canister",
            env.ledger,
        )?;
        assert_eq!(env.accepted_with_memo(SURPLUS_TRANSFER_MEMO)?, 0);
        assert_eq!(env.raw_balance()?, 94_991_000);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn surplus_future_timestamp_retries_and_too_old_expires() -> Result<()> {
        let env = Env::new()?;
        env.set_liquid_cycles_override(Some(200_000_000_000_000))?;
        env.set_surplus_level(19)?;
        env.set_balance(100_000_000)?;
        update::<_, ()>(
            &env.pic,
            env.ledger,
            "debug_set_surplus_legacy_behavior",
            LegacyBehavior::CreatedInFuture,
        )?;
        env.fund()?;
        let pending = env.state()?.cmc_state;
        assert!(pending.contains("SurplusTransferPending"));

        env.fund()?;
        assert_eq!(env.state()?.cmc_state, pending);
        update::<_, ()>(
            &env.pic,
            env.ledger,
            "debug_set_surplus_legacy_behavior",
            LegacyBehavior::TooOld,
        )?;
        env.fund()?;
        assert!(env.state()?.cmc_state.contains("Idle"));
        assert_eq!(env.accepted_with_memo(SURPLUS_TRANSFER_MEMO)?, 0);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn lost_legacy_transfer_response_reuses_identity_without_second_spend() -> Result<()> {
        let env = Env::new()?;
        env.set_liquid_cycles_override(Some(200_000_000_000_000))?;
        env.set_surplus_level(19)?;
        update::<_, ()>(
            &env.pic,
            env.ledger,
            "debug_set_balance",
            SetBalance {
                account: Account {
                    owner: env.event_horizon,
                    subaccount: None,
                },
                e8s: 100_000_000,
            },
        )?;
        update::<_, ()>(
            &env.pic,
            env.ledger,
            "debug_set_legacy_behavior",
            LegacyBehavior::DropResponseAfterAccept,
        )?;
        env.fund()?;
        assert_eq!(
            query::<_, u64>(&env.pic, env.ledger, "debug_accepted_legacy_transfers", ())?,
            1
        );
        assert!(env.state()?.cmc_state.contains("TransferPending"));
        assert!(env
            .state()?
            .cmc_state
            .contains("planned_surplus: Some(PlannedSurplus"));
        assert!(env.state()?.cmc_state.contains("amount_e8s: 94981000"));
        update::<_, ()>(
            &env.pic,
            env.ledger,
            "debug_set_legacy_behavior",
            LegacyBehavior::Normal,
        )?;
        env.fund()?;
        assert_eq!(
            env.accepted_with_memo(1_347_768_404)?,
            1,
            "duplicate recovery must not spend twice"
        );
        assert_eq!(query::<_, u64>(&env.pic, env.cmc, "debug_calls", ())?, 1);
        assert!(env.state()?.cmc_state.contains("Idle"));
        assert_eq!(env.accepted_with_memo(SURPLUS_TRANSFER_MEMO)?, 1);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn expired_transfer_identity_clears_and_later_replans() -> Result<()> {
        let env = Env::new()?;
        env.set_liquid_cycles_override(Some(200_000_000_000_000))?;
        env.set_surplus_level(19)?;
        update::<_, ()>(
            &env.pic,
            env.ledger,
            "debug_set_balance",
            SetBalance {
                account: Account {
                    owner: env.event_horizon,
                    subaccount: None,
                },
                e8s: 100_000_000,
            },
        )?;
        update::<_, ()>(
            &env.pic,
            env.ledger,
            "debug_set_legacy_behavior",
            LegacyBehavior::CreatedInFuture,
        )?;
        env.fund()?;
        assert!(env.state()?.cmc_state.contains("TransferPending"));

        update::<_, ()>(
            &env.pic,
            env.ledger,
            "debug_set_legacy_behavior",
            LegacyBehavior::TooOld,
        )?;
        env.fund()?;
        assert!(
            env.state()?.cmc_state.contains("Idle"),
            "expired identity must restore autonomous funding liveness"
        );
        assert_eq!(env.accepted_with_memo(SURPLUS_TRANSFER_MEMO)?, 0);

        update::<_, ()>(
            &env.pic,
            env.ledger,
            "debug_set_legacy_behavior",
            LegacyBehavior::Normal,
        )?;
        env.fund()?;
        assert_eq!(env.accepted_with_memo(1_347_768_404)?, 1);
        assert_eq!(query::<_, u64>(&env.pic, env.cmc, "debug_calls", ())?, 1);
        assert_eq!(env.accepted_with_memo(SURPLUS_TRANSFER_MEMO)?, 1);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn successful_cmc_top_up_immediately_accelerates_polling_mode() -> Result<()> {
        let env = Env::new()?;
        assert_eq!(env.state()?.polling_mode, PollingMode::ReserveProtection);
        update::<_, ()>(
            &env.pic,
            env.ledger,
            "debug_set_balance",
            SetBalance {
                account: Account {
                    owner: env.event_horizon,
                    subaccount: None,
                },
                e8s: 100_000_000,
            },
        )?;
        update::<_, ()>(
            &env.pic,
            env.cmc,
            "debug_set_behavior",
            CmcBehavior::Processing,
        )?;
        env.fund()?;
        assert!(env.state()?.cmc_state.contains("NotifyPending"));
        assert_eq!(env.state()?.polling_mode, PollingMode::ReserveProtection);

        // PocketIC cannot let the mock CMC mint cycles. Model the real CMC side effect
        // before returning Success, then prove the funding callback reschedules immediately.
        env.pic.add_cycles(env.event_horizon, 20_000_000_000_000);
        update::<_, ()>(&env.pic, env.cmc, "debug_set_behavior", CmcBehavior::Ok)?;
        env.fund()?;
        assert_eq!(env.state()?.polling_mode, PollingMode::Continuous);
        Ok(())
    }

    #[test]
    #[ignore = "stopped upgrade retains pending CMC funding recovery"]
    fn cmc_processing_survives_upgrade_and_resumes_same_notification() -> Result<()> {
        let env = Env::new()?;
        env.set_liquid_cycles_override(Some(200_000_000_000_000))?;
        env.set_surplus_level(19)?;
        update::<_, ()>(
            &env.pic,
            env.ledger,
            "debug_set_balance",
            SetBalance {
                account: Account {
                    owner: env.event_horizon,
                    subaccount: None,
                },
                e8s: 100_000_000,
            },
        )?;
        update::<_, ()>(
            &env.pic,
            env.cmc,
            "debug_set_behavior",
            CmcBehavior::Processing,
        )?;
        env.fund()?;
        let pending = env.state()?.cmc_state;
        assert!(pending.contains("NotifyPending"));
        assert!(pending.contains("planned_surplus: Some(PlannedSurplus"));
        assert!(pending.contains("amount_e8s: 94981000"));
        let controller = env.pic.get_controllers(env.event_horizon)[0];
        env.pic
            .stop_canister(env.event_horizon, Some(controller))
            .map_err(|error| anyhow!("stop pending CMC backend: {error:?}"))?;
        let status = env
            .pic
            .canister_status(env.event_horizon, Some(controller))
            .map_err(|error| anyhow!("pending CMC status: {error:?}"))?;
        assert_eq!(format!("{:?}", status.status), "Stopped");
        env.upgrade_same_debug_wasm()?;
        env.pic
            .start_canister(env.event_horizon, Some(controller))
            .map_err(|error| anyhow!("restart pending CMC backend: {error:?}"))?;
        assert_eq!(env.state()?.cmc_state, pending);
        update::<_, ()>(&env.pic, env.cmc, "debug_set_behavior", CmcBehavior::Ok)?;
        env.fund()?;
        assert!(env.state()?.cmc_state.contains("Idle"));
        assert_eq!(query::<_, u64>(&env.pic, env.cmc, "debug_calls", ())?, 2);
        assert_eq!(env.accepted_with_memo(SURPLUS_TRANSFER_MEMO)?, 1);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn retained_transfer_plan_with_surplus_survives_upgrade() -> Result<()> {
        let env = Env::new()?;
        env.set_liquid_cycles_override(Some(200_000_000_000_000))?;
        env.set_surplus_level(19)?;
        env.set_balance(100_000_000)?;
        update::<_, ()>(
            &env.pic,
            env.ledger,
            "debug_set_legacy_behavior",
            LegacyBehavior::CreatedInFuture,
        )?;
        env.fund()?;
        let before = env.state()?.cmc_state;
        let policy_before = env.state()?.surplus_policy;
        assert!(before.contains("CmcTransferPending"));
        assert!(before.contains("planned_surplus: Some(PlannedSurplus"));
        assert!(before.contains("amount_e8s: 94981000"));
        env.upgrade_same_debug_wasm()?;
        assert_eq!(env.state()?.cmc_state, before);
        assert_eq!(env.state()?.surplus_policy, policy_before);

        update::<_, ()>(
            &env.pic,
            env.ledger,
            "debug_set_legacy_behavior",
            LegacyBehavior::Normal,
        )?;
        env.fund()?;
        assert_eq!(env.accepted_with_memo(SURPLUS_TRANSFER_MEMO)?, 1);
        assert!(env.state()?.cmc_state.contains("Idle"));
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn cmc_refund_and_terminal_results_clear_without_operator_state() -> Result<()> {
        let refunded = Env::new()?;
        refunded.set_liquid_cycles_override(Some(200_000_000_000_000))?;
        refunded.set_surplus_level(19)?;
        update::<_, ()>(
            &refunded.pic,
            refunded.ledger,
            "debug_set_balance",
            SetBalance {
                account: Account {
                    owner: refunded.event_horizon,
                    subaccount: None,
                },
                e8s: 100_000_000,
            },
        )?;
        update::<_, ()>(
            &refunded.pic,
            refunded.cmc,
            "debug_set_behavior",
            CmcBehavior::Refunded,
        )?;
        refunded.fund()?;
        assert!(
            refunded.state()?.cmc_state.contains("Idle"),
            "explicit refund is terminal and autonomous"
        );
        assert_eq!(refunded.accepted_with_memo(SURPLUS_TRANSFER_MEMO)?, 0);

        let terminal = Env::new()?;
        terminal.set_liquid_cycles_override(Some(200_000_000_000_000))?;
        terminal.set_surplus_level(19)?;
        update::<_, ()>(
            &terminal.pic,
            terminal.ledger,
            "debug_set_balance",
            SetBalance {
                account: Account {
                    owner: terminal.event_horizon,
                    subaccount: None,
                },
                e8s: 100_000_000,
            },
        )?;
        update::<_, ()>(
            &terminal.pic,
            terminal.cmc,
            "debug_set_behavior",
            CmcBehavior::InvalidTransaction,
        )?;
        terminal.fund()?;
        assert!(
            terminal.state()?.cmc_state.contains("Idle"),
            "terminal CMC result does not create admin recovery state"
        );
        assert_eq!(terminal.accepted_with_memo(SURPLUS_TRANSFER_MEMO)?, 0);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn subscription_and_cursor_survive_upgrade() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;
        env.admit(256, Some("0.01"), 1_000_000_000)?;
        env.admit_neuron(1_000_000, 1_000_000_000)?;
        env.admit_range(8, 9, None, 10_000_000_000)?;
        env.admit_global(GLOBAL_BASE_E8S)?;
        env.set_scheduler_liquid_cycles_override(Some(0))?;
        let retained_cursor = env.state()?.observed_next_block;
        env.append_ledger_batch(DebugBatchKind::Irrelevant, 3 * 256)?;
        let archive_boundary = retained_cursor + 3 * 256;
        update::<_, ()>(
            &env.pic,
            env.ledger,
            "debug_set_first_local_block",
            archive_boundary,
        )?;
        let before = env.state()?;
        let pricing_before = env.pricing()?;
        let surplus_before =
            query::<_, InstanceInfo>(&env.pic, env.event_horizon, "get_instance", ())?
                .surplus_canister;
        let pokes_before = query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?;
        env.upgrade_same_debug_wasm()?;
        let after = env.state()?;
        assert_eq!(after.observed_next_block, before.observed_next_block);
        assert_eq!(after.polling_mode, before.polling_mode);
        assert_eq!(after.subscriptions, before.subscriptions);
        assert_eq!(after.global_subscriptions, before.global_subscriptions);
        assert_eq!(env.pricing()?, pricing_before);
        assert_eq!(
            query::<_, InstanceInfo>(&env.pic, env.event_horizon, "get_instance", ())?
                .surplus_canister,
            surplus_before
        );
        assert_eq!(
            env.subscription(256)?
                .expect("subscription survives")
                .minimum_units,
            candid::Nat::from(1_000_000u64)
        );
        assert!(env
            .target_subscription(WatchTarget::NeuronNonce(1_000_000))?
            .is_some());
        assert!(env.subscription(8)?.is_some());
        assert!(env.subscription(9)?.is_some());
        assert!(env.global_subscription()?);
        assert_eq!(
            query::<_, InstanceInfo>(&env.pic, env.event_horizon, "get_instance", ())?
                .observed_profile
                .expect("profile survives")
                .neuron_governance,
            Some(Principal::from_text("rrkah-fqaaa-aaaaa-aaaaq-cai")?)
        );
        env.poll()?;
        assert_eq!(env.state()?.observed_next_block, archive_boundary);
        assert_eq!(env.state()?.admission_next_block, archive_boundary);
        assert!(env.wait_for_pokes(pokes_before + 1)?.global_activity);
        env.poll()?;
        for _ in 0..3 {
            env.pic.tick();
        }
        assert_eq!(
            env.subscriber_observation()?.pokes,
            pokes_before + 1,
            "the next poll does not replay committed history"
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn baseline_reader_failure_upgrades_in_place_and_catches_up_from_retained_cursor() -> Result<()>
    {
        let baseline = std::fs::read(
            workspace_root()?
                .join("tests/fixtures/event_horizon_reader_baseline_dca1caa_debug.wasm"),
        )?;
        assert_eq!(
            format!("{:x}", Sha256::digest(&baseline)),
            "54578ead9519a5b63372e5d76997adafe1b2da46f2d3fec7568fafd3baeb9092"
        );
        let env = Env::with_event_horizon_wasm(baseline, 200_000_000_000_000)?;
        // Keep the baseline scheduler dormant while the test drives exact polls.
        env.set_scheduler_liquid_cycles_override(Some(0))?;
        env.price_once()?;
        env.poll()?;
        env.admit(7, Some("0.01"), 1_000_000_000)?;
        env.admit_global(100 * ICP_E8S)?;
        let start = env.state()?.observed_next_block;
        assert!(
            start > 0,
            "fixture must begin with a nonzero retained cursor"
        );
        assert_eq!(
            env.pricing()?.current,
            Price {
                account_icp: 10,
                range_icp: 20,
                global_icp: 100,
            }
        );
        let instance_before: InstanceInfo = query(&env.pic, env.event_horizon, "get_instance", ())?;
        env.append_ledger_batch(DebugBatchKind::Irrelevant, 3 * 256)?;
        let boundary = start + 3 * 256;
        update::<_, ()>(
            &env.pic,
            env.ledger,
            "debug_set_first_local_block",
            boundary,
        )?;

        env.poll()?;

        let failed = env.state()?;
        assert_eq!(failed.observed_next_block, start + 256);
        assert_eq!(failed.admission_next_block, start + 256);
        assert!(env.public_logs()?.contains(&format!(
            "SHARED_ICP_LEDGER_UNAVAILABLE unexplained hole cursor={} first={boundary}",
            start + 256
        )));

        env.upgrade_with_debug_wasm(wasm(
            &EVENT_HORIZON_WASM,
            "event-horizon",
            Some("debug_api"),
        )?)?;

        let retained = env.state()?;
        assert_eq!(retained.observed_next_block, failed.observed_next_block);
        assert_eq!(retained.admission_next_block, failed.admission_next_block);
        assert_eq!(retained.subscriptions, 1);
        assert_eq!(retained.global_subscriptions, 1);
        // This deliberately demonstrates why an ordinary policy-crossing
        // upgrade is unsafe: the old stored global value survives and the new
        // divisor interprets its public range value as 2 ICP.
        assert_eq!(
            env.pricing()?.current,
            Price {
                account_icp: 10,
                range_icp: 2,
                global_icp: 100,
            }
        );
        assert!(env.subscription(7)?.is_some());
        assert!(env.global_subscription()?);
        let instance_after: InstanceInfo = query(&env.pic, env.event_horizon, "get_instance", ())?;
        assert_eq!(
            instance_after.observed_ledger,
            instance_before.observed_ledger
        );
        assert_eq!(instance_after.icp_ledger, instance_before.icp_ledger);
        assert_eq!(instance_after.sns_root, instance_before.sns_root);
        assert_eq!(
            instance_after.surplus_canister,
            instance_before.surplus_canister
        );

        env.poll()?;
        let caught_up = env.state()?;
        assert_eq!(caught_up.observed_next_block, boundary);
        assert_eq!(caught_up.admission_next_block, boundary);
        assert_eq!(caught_up.subscriptions, 1);
        assert_eq!(caught_up.global_subscriptions, 1);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn prepolicy_state_is_replaced_by_the_controlled_pricing_reinstall() -> Result<()> {
        let baseline = std::fs::read(
            workspace_root()?
                .join("tests/fixtures/event_horizon_reader_baseline_dca1caa_debug.wasm"),
        )?;
        assert_eq!(
            format!("{:x}", Sha256::digest(&baseline)),
            "54578ead9519a5b63372e5d76997adafe1b2da46f2d3fec7568fafd3baeb9092"
        );
        let env = Env::with_event_horizon_wasm(baseline, 200_000_000_000_000)?;
        // Keep the baseline scheduler dormant while the test drives exact polls.
        env.set_scheduler_liquid_cycles_override(Some(0))?;
        env.price_once()?;
        env.poll()?;
        env.admit(7, Some("0.01"), 1_000_000_000)?;
        env.admit_global(100 * ICP_E8S)?;
        let old = env.state()?;
        assert!(old.observed_next_block > 0);
        assert_eq!(old.subscriptions, 1);
        assert_eq!(old.global_subscriptions, 1);
        assert_eq!(
            env.pricing()?.current,
            Price {
                account_icp: 10,
                range_icp: 20,
                global_icp: 100,
            }
        );
        let instance_before: InstanceInfo = query(&env.pic, env.event_horizon, "get_instance", ())?;

        env.reinstall_with_debug_wasm(wasm(
            &EVENT_HORIZON_WASM,
            "event-horizon",
            Some("debug_api"),
        )?)?;

        let reset = env.state()?;
        assert!(!reset.admission_bootstrapped);
        assert_eq!(reset.admission_next_block, 0);
        assert!(!reset.observed_bootstrapped);
        assert_eq!(reset.observed_next_block, 0);
        assert_eq!(reset.subscriptions, 0);
        assert_eq!(reset.global_subscriptions, 0);
        assert!(reset.cmc_state.contains("Idle"));
        assert!(env.subscription(7)?.is_none());
        assert!(!env.global_subscription()?);
        assert_eq!(
            env.pricing()?.current,
            Price {
                account_icp: 10,
                range_icp: 20,
                global_icp: 1_000,
            }
        );
        assert!(!env.pricing()?.initialized);

        let instance_after: InstanceInfo = query(&env.pic, env.event_horizon, "get_instance", ())?;
        assert_eq!(
            instance_after.observed_ledger,
            instance_before.observed_ledger
        );
        assert_eq!(instance_after.icp_ledger, instance_before.icp_ledger);
        assert_eq!(instance_after.sns_root, instance_before.sns_root);
        assert_eq!(
            instance_after.surplus_canister,
            instance_before.surplus_canister
        );

        env.price_once()?;
        assert!(env.pricing()?.initialized);
        assert_eq!(env.pricing()?.current.global_icp, 1_000);
        env.poll()?;
        let bootstrapped = env.state()?;
        assert!(bootstrapped.observed_bootstrapped);
        assert!(bootstrapped.admission_bootstrapped);
        assert!(bootstrapped.observed_next_block > 0);
        assert_eq!(
            bootstrapped.observed_next_block,
            bootstrapped.admission_next_block
        );
        assert_eq!(bootstrapped.subscriptions, 0);
        assert_eq!(bootstrapped.global_subscriptions, 0);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn sns_current_schema_profile_subscription_and_cursor_survive_upgrade() -> Result<()> {
        let env = Env::new_sns()?;
        env.poll()?;
        env.admit_neuron(1_000_000, 1_000_000_000)?;
        let before = env.state()?;
        let pokes_before = query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?;
        env.upgrade_same_debug_wasm()?;
        let after = env.state()?;
        assert_eq!(after.observed_next_block, before.observed_next_block);
        assert_eq!(after.admission_next_block, before.admission_next_block);
        assert!(env
            .target_subscription(WatchTarget::NeuronNonce(1_000_000))?
            .is_some());
        let info: InstanceInfo = query(&env.pic, env.event_horizon, "get_instance", ())?;
        assert_eq!(info.sns_root, env.sns_root);
        assert_eq!(
            info.observed_profile
                .expect("SNS profile survives")
                .neuron_governance,
            Some(env.cmc)
        );
        env.poll()?;
        for _ in 0..3 {
            env.pic.tick();
        }
        assert_eq!(
            query::<_, u64>(&env.pic, env.subscriber, "debug_pokes", ())?,
            pokes_before
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn current_schema_scheduler_start_is_idempotent() -> Result<()> {
        let env = Env::new()?;
        update::<_, ()>(&env.pic, env.event_horizon, "debug_start_schedulers", ())?;
        assert_eq!(
            query::<_, u8>(&env.pic, env.event_horizon, "debug_timer_count", ())?,
            3
        );
        update::<_, ()>(&env.pic, env.event_horizon, "debug_start_schedulers", ())?;
        assert_eq!(
            query::<_, u8>(&env.pic, env.event_horizon, "debug_timer_count", ())?,
            3
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn scheduled_poll_recovers_after_post_await_trap() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;
        let before = env.state()?.observed_next_block;
        env.append(
            account_id(Principal::from_slice(&[9]), [0; 32]),
            account_id(Principal::from_slice(&[8]), [0; 32]),
            1,
            None,
        )?;
        env.arm_scheduler_trap("poll")?;
        update::<_, ()>(&env.pic, env.event_horizon, "debug_start_schedulers", ())?;
        for _ in 0..20 {
            env.pic.tick();
            if env.scheduler_lane_state("poll")? == [false, true] {
                break;
            }
        }
        assert_eq!(
            env.scheduler_lane_state("poll")?,
            [false, true],
            "cancellation must release ownership and install one delayed recovery timer"
        );

        env.pic
            .advance_time(std::time::Duration::from_secs(60 * 60));
        for _ in 0..30 {
            env.pic.tick();
            if env.state()?.observed_next_block > before {
                return Ok(());
            }
        }
        bail!(
            "scheduled poll did not recover after post-await trap; lane={:?}; state={:?}",
            env.scheduler_lane_state("poll")?,
            env.state()?
        )
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn scheduled_pricing_recovers_after_post_await_trap_without_duplicate_daily_observation(
    ) -> Result<()> {
        let env = Env::new_unpriced()?;
        env.arm_scheduler_trap("pricing")?;
        update::<_, ()>(&env.pic, env.event_horizon, "debug_start_schedulers", ())?;
        for _ in 0..30 {
            env.pic.tick();
            if query::<_, u64>(&env.pic, env.cmc, "debug_pricing_calls", ())? == 1
                && env.scheduler_lane_state("pricing")? == [false, true]
            {
                break;
            }
        }
        assert_eq!(
            query::<_, u64>(&env.pic, env.cmc, "debug_pricing_calls", ())?,
            1
        );
        assert!(!env.pricing()?.initialized);

        env.pic
            .advance_time(std::time::Duration::from_secs(60 * 60));
        for _ in 0..20 {
            env.pic.tick();
        }
        assert_eq!(
            query::<_, u64>(&env.pic, env.cmc, "debug_pricing_calls", ())?,
            1,
            "recovery in the same UTC day must not manufacture another observation"
        );
        assert_eq!(env.scheduler_lane_state("pricing")?, [false, true]);

        env.pic
            .advance_time(std::time::Duration::from_secs(24 * 60 * 60));
        for _ in 0..30 {
            env.pic.tick();
            if env.pricing()?.initialized {
                break;
            }
        }
        assert!(env.pricing()?.initialized);
        assert_eq!(
            query::<_, u64>(&env.pic, env.cmc, "debug_pricing_calls", ())?,
            2
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn scheduled_funding_recovers_persisted_identity_after_post_await_trap() -> Result<()> {
        let env = Env::new()?;
        env.set_balance(100_000_000)?;
        env.arm_scheduler_trap("funding")?;
        update::<_, ()>(&env.pic, env.event_horizon, "debug_start_schedulers", ())?;
        for _ in 0..40 {
            env.pic.tick();
            if env.accepted_with_memo(1_347_768_404)? == 1
                && env.scheduler_lane_state("funding")? == [false, true]
            {
                break;
            }
        }
        let pending = env.state()?.cmc_state;
        assert!(pending.contains("CmcNotifyPending"), "{pending}");
        assert_eq!(env.accepted_with_memo(1_347_768_404)?, 1);

        env.pic
            .advance_time(std::time::Duration::from_secs(60 * 60));
        for _ in 0..30 {
            env.pic.tick();
            if env.state()?.cmc_state.contains("Idle") {
                break;
            }
        }
        assert!(env.state()?.cmc_state.contains("Idle"));
        assert_eq!(
            env.accepted_with_memo(1_347_768_404)?,
            1,
            "recovery must not debit the retained transfer twice"
        );
        assert_eq!(
            query::<_, u64>(&env.pic, env.cmc, "debug_calls", ())?,
            2,
            "the persisted block identity is re-notified after callback rollback"
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn overlapping_scheduled_poll_does_not_release_or_duplicate_the_active_worker() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;
        let before = env.state()?.observed_next_block;
        let counts_before = env.scheduler_lane_counts("poll")?;
        env.append(
            account_id(Principal::from_slice(&[9]), [0; 32]),
            account_id(Principal::from_slice(&[8]), [0; 32]),
            1,
            None,
        )?;
        env.set_scheduler_liquid_cycles_override(Some(2_000_000_000_000))?;
        env.arm_scheduler_overlap("poll")?;
        update::<_, ()>(&env.pic, env.event_horizon, "debug_start_schedulers", ())?;
        for _ in 0..40 {
            env.pic.tick();
            if env.state()?.observed_next_block > before
                && env.scheduler_lane_counts("poll")?[1] == counts_before[1] + 2
            {
                break;
            }
        }
        let counts = env.scheduler_lane_counts("poll")?;
        assert_eq!(
            counts[0],
            counts_before[0] + 1,
            "only one new owning poll worker may start"
        );
        assert_eq!(
            counts[1],
            counts_before[1] + 2,
            "overlap self-call did not complete two ownership-preserving poll rejections; logs:\n{}",
            env.public_logs()?
        );
        assert!(env.state()?.observed_next_block > before);
        assert_eq!(env.scheduler_lane_state("poll")?, [false, true]);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn overlapping_scheduled_funding_does_not_release_or_duplicate_the_active_worker() -> Result<()>
    {
        let env = Env::new()?;
        let counts_before = env.scheduler_lane_counts("funding")?;
        env.set_balance(100_000_000)?;
        env.arm_scheduler_overlap("funding")?;
        update::<_, ()>(&env.pic, env.event_horizon, "debug_start_schedulers", ())?;
        for _ in 0..40 {
            env.pic.tick();
            if env.scheduler_lane_counts("funding")?[1] == counts_before[1] + 2
                && env.accepted_with_memo(1_347_768_404)? == 1
                && env.state()?.cmc_state.contains("Idle")
            {
                break;
            }
        }
        let counts = env.scheduler_lane_counts("funding")?;
        assert_eq!(
            counts[0],
            counts_before[0] + 1,
            "only one new owning funding worker may start"
        );
        assert_eq!(
            counts[1],
            counts_before[1] + 2,
            "overlap self-call did not complete two ownership-preserving funding rejections; logs:\n{}",
            env.public_logs()?
        );
        assert_eq!(env.accepted_with_memo(1_347_768_404)?, 1);
        assert!(env.state()?.cmc_state.contains("Idle"));
        assert_eq!(env.scheduler_lane_state("funding")?, [false, true]);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn overlapping_scheduled_pricing_does_not_release_or_duplicate_the_active_worker() -> Result<()>
    {
        let env = Env::new_unpriced()?;
        let counts_before = env.scheduler_lane_counts("pricing")?;
        env.arm_scheduler_overlap("pricing")?;
        update::<_, ()>(&env.pic, env.event_horizon, "debug_start_schedulers", ())?;
        for _ in 0..40 {
            env.pic.tick();
            if env.scheduler_lane_counts("pricing")?[1] == counts_before[1] + 2
                && env.pricing()?.initialized
            {
                break;
            }
        }
        let counts = env.scheduler_lane_counts("pricing")?;
        assert_eq!(
            counts[0],
            counts_before[0] + 1,
            "only one new owning pricing worker may start"
        );
        assert_eq!(
            counts[1],
            counts_before[1] + 2,
            "overlap self-call did not complete two ownership-preserving pricing rejections; logs:\n{}",
            env.public_logs()?
        );
        assert!(env.pricing()?.initialized);
        assert_eq!(env.scheduler_lane_state("pricing")?, [false, true]);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn scheduled_reserve_entry_suspends_poll_without_remote_outage() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;
        let before = env.state()?;
        let calls_before = query::<_, u64>(
            &env.pic,
            env.event_horizon,
            "debug_legacy_query_blocks_calls",
            (),
        )?;
        env.set_scheduler_liquid_cycles_override(Some(1_500_000_000_000))?;
        update::<_, ()>(&env.pic, env.event_horizon, "debug_start_schedulers", ())?;
        for _ in 0..20 {
            env.pic.tick();
        }
        let after = env.state()?;
        assert_eq!(after.polling_mode, PollingMode::ReserveProtection);
        assert_eq!(after.admission_next_block, before.admission_next_block);
        assert_eq!(after.observed_next_block, before.observed_next_block);
        assert_eq!(
            query::<_, u64>(
                &env.pic,
                env.event_horizon,
                "debug_legacy_query_blocks_calls",
                (),
            )?,
            calls_before
        );
        assert_eq!(env.scheduler_lane_state("poll")?, [false, true]);
        let logs = env
            .pic
            .fetch_canister_logs(env.event_horizon, Principal::anonymous())
            .map_err(|error| anyhow!("fetch canister logs: {error:?}"))?;
        let text = logs
            .iter()
            .map(|record| String::from_utf8_lossy(&record.content))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!text.contains("LEDGER_UNAVAILABLE"), "{text}");
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn scheduled_economy_hysteresis_allows_poll_at_one_and_a_half_trillion() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;
        env.set_scheduler_liquid_cycles_override(Some(2_000_000_000_000))?;
        update::<_, ()>(&env.pic, env.event_horizon, "debug_start_schedulers", ())?;
        for _ in 0..20 {
            env.pic.tick();
        }
        assert_eq!(env.state()?.polling_mode, PollingMode::Economy);
        let before = env.state()?.observed_next_block;
        env.append(
            account_id(Principal::from_slice(&[9]), [0; 32]),
            account_id(Principal::from_slice(&[8]), [0; 32]),
            1,
            None,
        )?;
        env.set_scheduler_liquid_cycles_override(Some(1_500_000_000_000))?;
        env.pic
            .advance_time(std::time::Duration::from_secs(60 * 60));
        for _ in 0..30 {
            env.pic.tick();
            if env.state()?.observed_next_block > before {
                break;
            }
        }
        assert_eq!(env.state()?.polling_mode, PollingMode::Economy);
        assert!(env.state()?.observed_next_block > before);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn scheduled_poll_resumes_when_reserve_is_funded_above_entry_threshold() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;
        let before = env.state()?.observed_next_block;
        env.append(
            account_id(Principal::from_slice(&[9]), [0; 32]),
            account_id(Principal::from_slice(&[8]), [0; 32]),
            1,
            None,
        )?;
        env.set_scheduler_liquid_cycles_override(Some(1_500_000_000_000))?;
        update::<_, ()>(&env.pic, env.event_horizon, "debug_start_schedulers", ())?;
        for _ in 0..15 {
            env.pic.tick();
        }
        assert_eq!(env.state()?.observed_next_block, before);
        env.set_scheduler_liquid_cycles_override(Some(2_000_000_000_000))?;
        env.pic
            .advance_time(std::time::Duration::from_secs(60 * 60));
        for _ in 0..30 {
            env.pic.tick();
            if env.state()?.observed_next_block > before {
                break;
            }
        }
        assert_eq!(env.state()?.polling_mode, PollingMode::Economy);
        assert!(env.state()?.observed_next_block > before);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn scheduled_funding_remains_available_below_one_trillion_while_poll_is_suspended() -> Result<()>
    {
        let env = Env::new()?;
        env.poll()?;
        let before = env.state()?.observed_next_block;
        env.set_balance(100_000_000)?;
        env.set_scheduler_liquid_cycles_override(Some(900_000_000_000))?;
        update::<_, ()>(&env.pic, env.event_horizon, "debug_start_schedulers", ())?;
        for _ in 0..40 {
            env.pic.tick();
            if env.accepted_with_memo(1_347_768_404)? == 1 {
                break;
            }
        }
        assert_eq!(env.state()?.polling_mode, PollingMode::ReserveProtection);
        assert_eq!(env.state()?.observed_next_block, before);
        assert_eq!(env.accepted_with_memo(1_347_768_404)?, 1);
        assert_eq!(env.scheduler_lane_state("funding")?, [false, true]);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn diversion_does_not_affect_later_subscription_admission() -> Result<()> {
        let env = Env::new()?;
        env.poll()?;
        env.set_liquid_cycles_override(Some(200_000_000_000_000))?;
        env.set_surplus_level(19)?;

        let compact = env.subscriber.to_text().replace('-', "");
        let memo = format!("{compact}.17:0.01").into_bytes();
        env.set_route(memo.clone(), 1_000_000_000)?;
        env.append(
            account_id(env.faucet, [0; 32]),
            account_id(env.event_horizon, [0; 32]),
            100_000_000,
            Some(memo),
        )?;
        env.set_balance(100_000_000)?;
        env.fund()?;
        assert_eq!(env.raw_balance()?, 0);
        assert_eq!(env.accepted_with_memo(SURPLUS_TRANSFER_MEMO)?, 1);

        env.poll()?;
        assert_eq!(
            env.subscription(17)?.unwrap().minimum_units,
            candid::Nat::from(1_000_000u64)
        );
        Ok(())
    }

    #[test]
    #[ignore = "measures paired clean PocketIC fixtures"]
    fn admission_cycles_quiet() -> Result<()> {
        measure_generic_admission_notifier("quiet", 1)
    }

    #[test]
    #[ignore = "measures paired clean PocketIC fixtures"]
    fn admission_cycles_unrelated_activity() -> Result<()> {
        measure_generic_admission_notifier("unrelated", 1)
    }

    #[test]
    #[ignore = "measures paired clean PocketIC fixtures"]
    fn admission_cycles_occasional_payouts() -> Result<()> {
        measure_generic_admission_notifier("payouts", 1)
    }

    #[test]
    #[ignore = "measures paired clean PocketIC fixtures"]
    fn admission_cycles_shared_notifier() -> Result<()> {
        measure_generic_admission_notifier("shared-payouts", 2)
    }

    fn measure_generic_admission_notifier(scenario: &str, instances: usize) -> Result<()> {
        // Paired, isolated replicas. Read counters come from the existing debug
        // adapters, while cycle deltas include both ends of each ledger call.
        // Manual polling fixes cadence so timer and unrelated maintenance work
        // do not obscure the comparison. This measures fixture costs, not fees
        // or cross-subnet prices on mainnet.
        let mut samples = Vec::new();
        for notified in [false, true] {
            let env = Env::new_two_ledgers()?;
            let pic = &env.pic;
            let canonical = env.install_debug_reader(env.ledger, None)?;
            let generics = (0..instances)
                .map(|_| {
                    env.install_debug_reader(env.observed_ledger, notified.then_some(canonical))
                })
                .collect::<Result<Vec<_>>>()?;
            let poll = |id| update::<_, ()>(pic, id, "debug_poll_once", ());
            let payout = |receiver, subscriber: Principal, target| -> Result<()> {
                let memo =
                    format!("{}.{target}", subscriber.to_text().replace('-', "")).into_bytes();
                update::<_, ()>(
                    pic,
                    env.historian,
                    "debug_set_route",
                    SetRoute {
                        destination_canister_id: receiver,
                        memo: memo.clone(),
                        total_e8s: 1_000_000_000,
                    },
                )?;
                env.append(
                    account_id(env.faucet, [0; 32]),
                    account_id(receiver, [0; 32]),
                    1,
                    Some(memo),
                )?;
                Ok(())
            };
            poll(canonical)?;
            for id in &generics {
                poll(*id)?;
                if notified {
                    payout(canonical, *id, 0)?;
                }
            }
            poll(canonical)?;
            let ids = [canonical, env.ledger, env.observed_ledger, env.historian]
                .into_iter()
                .chain(generics.iter().copied())
                .collect::<Vec<_>>();
            let snapshot = || {
                ids.iter()
                    .map(|id| pic.cycle_balance(*id))
                    .collect::<Vec<_>>()
            };
            let reads = |id, method| query::<_, u64>(pic, id, method, ());
            let read_snapshot = || -> Result<(u64, u64, u64)> {
                Ok((
                    reads(canonical, "debug_legacy_query_blocks_calls")?,
                    generics
                        .iter()
                        .map(|id| reads(*id, "debug_legacy_query_blocks_calls"))
                        .sum::<Result<u64>>()?,
                    generics
                        .iter()
                        .map(|id| reads(*id, "debug_icrc3_get_blocks_calls"))
                        .sum::<Result<u64>>()?,
                ))
            };
            let before = snapshot();
            let (canonical_before, admission_before, observed_before) = read_snapshot()?;
            let wakes_before = query::<_, Vec<u64>>(pic, canonical, "debug_poke_counts", ())?;
            for step in 1..=36 {
                pic.advance_time(std::time::Duration::from_secs(10));
                if scenario == "unrelated" {
                    for _ in 0..10 {
                        env.append(
                            account_id(env.subscriber, [0; 32]),
                            account_id(env.subscriber_second, [0; 32]),
                            1,
                            None,
                        )?;
                    }
                }
                if scenario.ends_with("payouts") && [8, 24].contains(&step) {
                    for id in &generics {
                        payout(*id, env.subscriber, step)?;
                    }
                }
                poll(canonical)?;
                for _ in 0..3 {
                    pic.tick();
                }
                for id in &generics {
                    poll(*id)?;
                }
            }
            let after = snapshot();
            let costs = before
                .iter()
                .zip(after)
                .map(|(a, b)| a.saturating_sub(b))
                .collect::<Vec<_>>();
            let (canonical_after, admission_after, observed_after) = read_snapshot()?;
            let calls = (
                canonical_after - canonical_before,
                admission_after - admission_before,
                observed_after - observed_before,
            );
            let wakes = query::<_, Vec<u64>>(pic, canonical, "debug_poke_counts", ())?;
            let measured = costs.iter().sum::<u128>();
            println!("admission_benchmark scenario={scenario} notified={notified} instances={instances} canonical_reads={} admission_reads={} observed_reads={} pokes={} cycles_canonical={} cycles_icp={} cycles_observed={} cycles_historian={} cycles_generics={} cycles_combined={measured}",
                calls.0, calls.1, calls.2, wakes[1] - wakes_before[1], costs[0], costs[1], costs[2], costs[3], costs[4..].iter().sum::<u128>());
            if scenario.ends_with("payouts") {
                for id in &generics {
                    let state: DebugState = query(pic, *id, "debug_state", ())?;
                    assert_eq!(state.subscriptions, 2);
                }
            }
            samples.push((calls, measured));
        }
        assert_eq!(
            (samples[0].0).2,
            (samples[1].0).2,
            "same observed-reader cadence"
        );
        assert!(
            (samples[1].0).1 < (samples[0].0).1,
            "fewer ICP admission calls for {scenario}"
        );
        assert!(
            samples[1].1 < samples[0].1,
            "lower combined cycle cost for {scenario}"
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn generic_admission_pokes_coalesce_throttle_and_recover() -> Result<()> {
        let env = Env::new_two_ledgers()?;
        let pic = &env.pic;
        let notifier = env.event_horizon;
        let generic = env.install_debug_reader(env.observed_ledger, Some(notifier))?;
        let poll = || update::<_, ()>(pic, generic, "debug_poll_once", ());
        let reads = || query::<_, u64>(pic, generic, "debug_legacy_query_blocks_calls", ());
        let state = || query::<_, DebugState>(pic, generic, "debug_state", ());
        let poke =
            |caller| pic.update_call(generic, caller, "poke", candid::encode_args(()).unwrap());
        poll()?;
        assert_eq!(reads()?, 1);
        pic.advance_time(std::time::Duration::from_secs(61));
        for caller in [Principal::anonymous(), env.subscriber] {
            assert!(poke(caller).is_err());
        }
        poll()?;
        assert_eq!(
            reads()?,
            1,
            "rejected calls did not request an admission pass"
        );
        for _ in 0..3 {
            poke(notifier).unwrap();
        }
        poll()?;
        assert_eq!(reads()?, 2);
        assert_eq!(
            state()?.admission_next_block,
            0,
            "a wake alone cannot advance a cursor"
        );
        assert_eq!(state()?.subscriptions, 0);
        poke(notifier).unwrap();
        poll()?;
        assert_eq!(reads()?, 2);
        pic.advance_time(std::time::Duration::from_secs(61));
        update::<_, ()>(
            pic,
            env.ledger,
            "debug_set_query_blocks_reject_starts",
            vec![0u64],
        )?;
        poll()?;
        assert_eq!(reads()?, 3);
        assert_eq!(state()?.admission_next_block, 0);
        update::<_, ()>(
            pic,
            env.ledger,
            "debug_set_query_blocks_reject_starts",
            Vec::<u64>::new(),
        )?;
        poll()?;
        assert_eq!(reads()?, 3, "failed attempt also obeys the minimum");
        pic.advance_time(std::time::Duration::from_secs(61));
        poll()?;
        assert_eq!(reads()?, 4, "failed attempt keeps pending work");
        pic.advance_time(std::time::Duration::from_secs(299));
        poll()?;
        assert_eq!(reads()?, 4);
        pic.advance_time(std::time::Duration::from_secs(2));
        poll()?;
        assert_eq!(reads()?, 5, "idle reader reconciles without a notification");
        let before = state()?;
        pic.upgrade_canister(
            generic,
            wasm(&EVENT_HORIZON_WASM, "event-horizon", Some("debug_api"))?,
            vec![],
            None,
        )
        .map_err(|e| anyhow!("{e:?}"))?;
        assert_eq!(
            query::<_, InstanceInfo>(pic, generic, "get_instance", ())?.icp_admission_notifier,
            Some(notifier)
        );
        assert_eq!(state()?.admission_next_block, before.admission_next_block);
        assert_eq!(state()?.observed_next_block, before.observed_next_block);
        assert_eq!(state()?.subscriptions, before.subscriptions);
        assert_eq!(state()?.cmc_state, before.cmc_state);
        poll()?;
        assert_eq!(reads()?, 1, "upgrade recovers without a transient hint");

        let archived_memo =
            format!("{}.11", env.subscriber.to_text().replace('-', "")).into_bytes();
        update::<_, ()>(
            pic,
            env.historian,
            "debug_set_route",
            SetRoute {
                destination_canister_id: generic,
                memo: archived_memo.clone(),
                total_e8s: 1_000_000_000,
            },
        )?;
        env.append(
            account_id(env.faucet, [0; 32]),
            account_id(generic, [0; 32]),
            1,
            Some(archived_memo),
        )?;
        update::<_, ()>(pic, env.ledger, "debug_set_first_local_block", 1u64)?;
        pic.advance_time(std::time::Duration::from_secs(301));
        poll()?;
        assert_eq!(state()?.admission_next_block, 1);
        assert_eq!(state()?.subscriptions, 1);
        let logs = pic
            .fetch_canister_logs(generic, Principal::anonymous())
            .map_err(|e| anyhow!("{e:?}"))?;
        assert!(logs
            .iter()
            .all(|log| !String::from_utf8_lossy(&log.content).contains("HISTORY_GAP")));

        update::<_, ()>(
            pic,
            generic,
            "debug_set_scheduler_liquid_cycles_override",
            Some(10u128),
        )?;
        update::<_, ()>(pic, generic, "debug_start_schedulers", ())?;
        poke(notifier).map_err(|e| anyhow!("{e:?}"))?;
        pic.advance_time(std::time::Duration::from_secs(3601));
        for _ in 0..12 {
            pic.tick();
        }
        assert_eq!(
            reads()?,
            2,
            "pending poke cannot wake admission in Reserve Protection"
        );
        assert_eq!(query::<_, u8>(pic, generic, "debug_timer_count", ())?, 3);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn notifier_fallback_uses_standard_and_economy_poll_timers() -> Result<()> {
        for (mode, cycles, cadence) in [
            (PollingMode::Standard, 5_000_000_000_000u128, 600),
            (PollingMode::Economy, 2_000_000_000_000u128, 3600),
        ] {
            let env = Env::new_two_ledgers()?;
            let pic = &env.pic;
            let generic = env.install_debug_reader(env.observed_ledger, Some(env.event_horizon))?;
            let reads = || query::<_, u64>(pic, generic, "debug_legacy_query_blocks_calls", ());
            let tick = || {
                for _ in 0..30 {
                    pic.tick();
                }
            };
            let advance = |seconds| pic.advance_time(std::time::Duration::from_secs(seconds));
            update::<_, ()>(
                pic,
                generic,
                "debug_set_scheduler_liquid_cycles_override",
                Some(cycles),
            )?;
            update::<_, ()>(pic, generic, "debug_start_schedulers", ())?;
            tick();
            assert_eq!(
                query::<_, DebugState>(pic, generic, "debug_state", ())?.polling_mode,
                mode
            );
            assert_eq!(reads()?, 1);

            advance(301);
            tick();
            assert_eq!(reads()?, 1, "fallback eligibility does not arm a timer");
            advance(cadence - 302);
            tick();
            assert_eq!(reads()?, 1, "still before the ordinary poll");
            advance(2);
            tick();
            assert_eq!(reads()?, 2, "the ordinary poll reconciles once");

            for _ in 0..3 {
                pic.update_call(generic, env.event_horizon, "poke", candid::encode_args(())?)
                    .map_err(|error| anyhow!("poke: {error:?}"))?;
            }
            advance(59);
            tick();
            assert_eq!(reads()?, 2, "wakes respect the minimum spacing");
            advance(2);
            tick();
            assert_eq!(reads()?, 3, "coalesced wakes advance the ordinary timer");
        }
        Ok(())
    }

    #[test]
    #[ignore = "stops while a generic Ledger response and supervised continuation are outstanding"]
    fn stopped_upgrade_drains_held_generic_ledger_response() -> Result<()> {
        use pocket_ic::common::rest::RawEffectivePrincipal;

        #[derive(CandidType)]
        struct StopArgs {
            canister_id: Principal,
        }

        let held_ledger = wasm(
            &OnceLock::new(),
            "mock-icrc3-ledger",
            Some("interleaving_gate"),
        )?;
        let env = Env::new_two_ledgers()?;
        let pic = &env.pic;
        pic.reinstall_canister(env.observed_ledger, held_ledger, vec![], None)
            .map_err(|error| anyhow!("held Ledger install: {error:?}"))?;
        env.poll()?;
        let block = env.append_observed(
            account_id(env.subscriber_second, [0; 32]),
            account_id(env.subscriber, numbered(7)),
            1,
            None,
        )?;
        update::<_, ()>(pic, env.observed_ledger, "debug_blocks_gate", true)?;
        env.set_scheduler_liquid_cycles_override(Some(2_000_000_000_000))?;
        update::<_, ()>(pic, env.event_horizon, "debug_start_schedulers", ())?;
        for _ in 0..60 {
            if query::<_, bool>(pic, env.observed_ledger, "debug_blocks_gate_entered", ())? {
                break;
            }
            pic.tick();
        }
        assert!(query::<_, bool>(
            pic,
            env.observed_ledger,
            "debug_blocks_gate_entered",
            ()
        )?);
        assert_eq!(env.state()?.observed_next_block, block);

        let controller = pic.get_controllers(env.event_horizon)[0];
        let status = || -> Result<String> {
            Ok(format!(
                "{:?}",
                pic.canister_status(env.event_horizon, Some(controller))
                    .map_err(|error| anyhow!("backend status: {error:?}"))?
                    .status
            ))
        };
        let stop = pic
            .submit_call_with_effective_principal(
                Principal::management_canister(),
                RawEffectivePrincipal::CanisterId(env.event_horizon.as_slice().to_vec()),
                controller,
                "stop_canister",
                encode_one(StopArgs {
                    canister_id: env.event_horizon,
                })?,
            )
            .map_err(|error| anyhow!("submit stop: {error:?}"))?;
        for _ in 0..30 {
            if status()? == "Stopping" {
                break;
            }
            pic.tick();
        }
        assert_eq!(status()?, "Stopping");
        update::<_, ()>(pic, env.observed_ledger, "debug_blocks_gate", false)?;
        for _ in 0..60 {
            if status()? == "Stopped" {
                break;
            }
            pic.tick();
        }
        assert_eq!(status()?, "Stopped");
        pic.await_call_no_ticks(stop)
            .map_err(|error| anyhow!("stop response: {error:?}"))?;
        env.upgrade_same_debug_wasm()?;
        pic.start_canister(env.event_horizon, Some(controller))
            .map_err(|error| anyhow!("restart: {error:?}"))?;
        update::<_, ()>(pic, env.event_horizon, "debug_start_schedulers", ())?;
        pic.advance_time(std::time::Duration::from_secs(3_601));
        for _ in 0..60 {
            if env.state()?.observed_next_block == block + 1 {
                break;
            }
            pic.tick();
        }
        assert_eq!(env.state()?.observed_next_block, block + 1);
        let logs = env.public_logs()?;
        assert!(!logs.contains("CallFutureState"), "{logs}");
        assert!(!logs.contains("dlmalloc"), "{logs}");
        Ok(())
    }

    #[test]
    #[ignore = "uses deterministic PocketIC rounds and a controlled Historian response"]
    fn pending_admission_survives_observation_and_a_pinned_admission_boundary() -> Result<()> {
        #[derive(CandidType, Deserialize)]
        struct Gate {
            entered: u64,
            waiting: bool,
        }
        wasm(&HISTORIAN_WASM, "mock-historian", Some("interleaving_gate"))?;
        let held_ledger = wasm(
            &OnceLock::new(),
            "mock-icrc3-ledger",
            Some("interleaving_gate"),
        )?;
        let env = Env::new_two_ledgers()?;
        let pic = &env.pic;
        pic.reinstall_canister(env.observed_ledger, held_ledger, vec![], None)
            .map_err(|e| anyhow!("{e:?}"))?;
        let notifier = env.event_horizon;
        let generic = env.install_debug_reader(env.observed_ledger, Some(notifier))?;
        let send_hint = || -> Result<()> {
            pic.update_call(generic, notifier, "poke", candid::encode_args(())?)
                .map_err(|e| anyhow!("{e:?}"))?;
            Ok(())
        };
        let poll = || update::<_, ()>(pic, generic, "debug_poll_once", ());
        let state = || query::<_, DebugState>(pic, generic, "debug_state", ());
        let observed_reads = || query::<_, u64>(pic, generic, "debug_icrc3_get_blocks_calls", ());
        let payout = |target| -> Result<()> {
            let memo =
                format!("{}.{target}", env.subscriber.to_text().replace('-', "")).into_bytes();
            update::<_, ()>(
                pic,
                env.historian,
                "debug_set_route",
                SetRoute {
                    destination_canister_id: generic,
                    memo: memo.clone(),
                    total_e8s: 1_000_000_000,
                },
            )?;
            env.append(
                account_id(env.faucet, [0; 32]),
                account_id(generic, [0; 32]),
                1,
                Some(memo),
            )?;
            Ok(())
        };
        poll()?;
        pic.advance_time(std::time::Duration::from_secs(61));
        env.append_observed(
            account_id(env.subscriber_second, [0; 32]),
            account_id(env.subscriber, numbered(7)),
            1,
            None,
        )?;
        payout(7)?;
        update::<_, ()>(pic, env.historian, "debug_route_gate", true)?;
        update::<_, ()>(pic, env.observed_ledger, "debug_blocks_gate", true)?;
        let prior_reads = observed_reads()?;
        let first_poll = pic
            .submit_call(
                generic,
                Principal::anonymous(),
                "debug_poll_once",
                encode_one(())?,
            )
            .map_err(|e| anyhow!("{e:?}"))?;
        let entered =
            || query::<_, bool>(pic, env.observed_ledger, "debug_blocks_gate_entered", ());
        for _ in 0..30 {
            if entered()? {
                break;
            }
            pic.tick();
        }
        assert!(entered()?);
        assert_eq!(observed_reads()?, prior_reads + 1);
        assert_eq!(
            state()?.observed_next_block,
            0,
            "reader is awaiting observation"
        );
        send_hint()?;
        update::<_, ()>(pic, env.observed_ledger, "debug_blocks_gate", false)?;

        for _ in 0..30 {
            if query::<_, Gate>(pic, env.historian, "debug_route_gate_state", ())?.entered > 0 {
                break;
            }
            pic.tick();
        }
        let gate: Gate = query(pic, env.historian, "debug_route_gate_state", ())?;
        assert_eq!(
            gate.entered, 1,
            "first hint reaches admission in the same pass"
        );
        assert!(gate.waiting);
        assert_eq!(state()?.observed_next_block, 1);
        assert_eq!(state()?.admission_next_block, 0, "page has not committed");
        assert_eq!(state()?.subscriptions, 0);
        payout(8)?;
        send_hint()?;
        send_hint()?;
        update::<_, ()>(pic, env.historian, "debug_route_gate", false)?;
        pic.await_call(first_poll).map_err(|e| anyhow!("{e:?}"))?;
        assert_eq!(
            state()?.admission_next_block,
            1,
            "first scan keeps the pinned boundary"
        );
        assert_eq!(state()?.subscriptions, 1);
        assert_eq!(query::<_, u64>(pic, env.subscriber, "debug_pokes", ())?, 0);
        poll()?;
        assert_eq!(state()?.admission_next_block, 1);
        pic.advance_time(std::time::Duration::from_secs(61));
        poll()?;
        assert_eq!(
            state()?.admission_next_block,
            2,
            "pending hint survives the in-flight scan"
        );
        assert_eq!(state()?.subscriptions, 2);
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn production_canonical_record_bearing_poke_wakes_zero_argument_generic_receiver() -> Result<()>
    {
        let production = wasm(&EVENT_HORIZON_PROD_WASM, "event-horizon", None)?;
        let debug = wasm(&EVENT_HORIZON_WASM, "event-horizon", Some("debug_api"))?;
        let env = Env::with_anchors(debug, 8_000_000_000_000, false, true, false, true)?;
        let pic = &env.pic;
        let install = |observed, notifier, cycles| -> Result<Principal> {
            let id = pic.create_canister();
            pic.add_cycles(id, cycles);
            pic.install_canister(
                id,
                production.clone(),
                encode_one(NotifierInitArgs {
                    observed_ledger: observed,
                    sns_root: None,
                    surplus_canister: None,
                    icp_admission_notifier: notifier,
                })?,
                None,
            );
            Ok(id)
        };
        let canonical = install(env.ledger, None, 200_000_000_000_000)?;
        let generic = install(env.observed_ledger, Some(canonical), 8_000_000_000_000)?;
        let tick = |rounds| {
            for _ in 0..rounds {
                pic.tick();
            }
        };
        tick(40);
        for (id, notifier) in [(canonical, None), (generic, Some(canonical))] {
            let instance: InstanceInfo = query(pic, id, "get_instance", ())?;
            assert_eq!(instance.icp_admission_notifier, notifier);
            assert!(instance.observed_profile.is_some());
            assert!(query::<_, Pricing>(pic, id, "get_pricing", ())?.initialized);
        }
        let payout = |receiver, subscriber: Principal, target, funded| -> Result<()> {
            let memo = format!("{}.{target}", subscriber.to_text().replace('-', "")).into_bytes();
            assert!(memo.len() <= 32);
            update::<_, ()>(
                pic,
                env.historian,
                "debug_set_route",
                SetRoute {
                    destination_canister_id: receiver,
                    memo: memo.clone(),
                    total_e8s: funded,
                },
            )?;
            env.append(
                account_id(env.faucet, [0; 32]),
                account_id(receiver, [0; 32]),
                100_000_000,
                Some(memo),
            )?;
            Ok(())
        };
        // Two ordinary Faucet routes. No admission or callback is seeded.
        payout(canonical, generic, 0, 1_000_000_000)?;
        tick(40);
        pic.advance_time(std::time::Duration::from_secs(61));
        // Activity in the generic ledger before the payout must not be delivered
        // to the subscriber admitted by the subsequent canonical wake-up.
        let observed_transfer = |target| {
            env.append_observed(
                account_id(env.subscriber_second, [0; 32]),
                account_id(env.subscriber, numbered(target)),
                100_000_000,
                None,
            )
        };
        observed_transfer(7)?;
        payout(generic, env.subscriber, 7, 1_000_000_000)?;
        tick(60);
        assert_eq!(query::<_, u64>(pic, env.subscriber, "debug_pokes", ())?, 0);
        // A second genuine payment wakes the generic at +61s, well before its
        // Standard timer. Its observation now sees the permanent subscription.
        pic.advance_time(std::time::Duration::from_secs(61));
        observed_transfer(7)?;
        payout(generic, env.subscriber, 9, 1)?;
        tick(60);
        assert_eq!(query::<_, u64>(pic, env.subscriber, "debug_pokes", ())?, 1);
        assert_eq!(
            query::<_, Option<Principal>>(pic, env.subscriber, "debug_last_caller", ())?,
            Some(generic)
        );
        let message: PokeNotification = query(pic, env.subscriber, "debug_last_notification", ())?;
        assert_eq!(message.matches.len(), 1);
        assert_eq!(message.matches[0].target, WatchTarget::Subaccount(7));

        // Loss of the notifier does not disable admission or observation. Take
        // two ordinary Standard passes to see a new fallback-admitted account.
        pic.stop_canister(canonical, None)
            .map_err(|e| anyhow!("{e:?}"))?;
        payout(generic, env.subscriber, 8, 1_000_000_000)?;
        pic.advance_time(std::time::Duration::from_secs(601));
        tick(60);
        observed_transfer(8)?;
        observed_transfer(9)?;
        pic.advance_time(std::time::Duration::from_secs(601));
        tick(60);
        assert_eq!(query::<_, u64>(pic, env.subscriber, "debug_pokes", ())?, 2);
        let message: PokeNotification = query(pic, env.subscriber, "debug_last_notification", ())?;
        assert_eq!(
            message.matches.len(),
            1,
            "insufficient endowment never becomes a subscription"
        );
        assert_eq!(message.matches[0].target, WatchTarget::Subaccount(8));
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn production_wasm_exposes_queries_and_rejects_unauthorized_poke() -> Result<()> {
        // Keep a cold production build outside the replica's idle lifetime.
        let production_wasm = wasm(&EVENT_HORIZON_PROD_WASM, "event-horizon", None)?;
        let pic = PocketIcBuilder::new().with_application_subnet().build();
        let id = pic.create_canister();
        pic.add_cycles(id, 200_000_000_000_000);
        pic.install_canister(
            id,
            production_wasm,
            encode_one(InitArgs {
                observed_ledger: id,
                sns_root: None,
                surplus_canister: None,
            })?,
            None,
        );
        let pricing: Pricing = query(&pic, id, "get_pricing", ())?;
        assert!(!pricing.initialized);
        pic.query_call(id, Principal::anonymous(), "get_instance", encode_one(())?)
            .map_err(|e| anyhow!("get_instance: {e:?}"))?;
        let preview: Result<SubscriptionPreview, String> =
            query(&pic, id, "preview_subscription", id.to_text())?;
        assert!(preview.is_ok());
        assert!(pic
            .update_call(id, Principal::anonymous(), "poke", candid::encode_args(())?,)
            .is_err());
        let result = pic.query_call(id, Principal::anonymous(), "debug_state", encode_one(())?);
        assert!(
            result.is_err(),
            "production Wasm must not export debug_state"
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn same_production_wasm_supports_distinct_immutable_surplus_recipients() -> Result<()> {
        // As with the frontend fixtures, compile before starting PocketIC.
        let production_wasm = wasm(&EVENT_HORIZON_PROD_WASM, "event-horizon", None)?;
        let module_hash = Sha256::digest(&production_wasm);
        let pic = PocketIcBuilder::new().with_application_subnet().build();
        let instance_a = pic.create_canister();
        let instance_b = pic.create_canister();
        let instance_none = pic.create_canister();
        let recipient_a = pic.create_canister();
        let recipient_b = pic.create_canister();

        for (instance, recipient) in [
            (instance_a, Some(recipient_a)),
            (instance_b, Some(recipient_b)),
            (instance_none, None),
        ] {
            pic.add_cycles(instance, 200_000_000_000_000);
            pic.install_canister(
                instance,
                production_wasm.clone(),
                encode_one(InitArgs {
                    observed_ledger: recipient_a,
                    sns_root: None,
                    surplus_canister: recipient,
                })?,
                None,
            );
            let installed_hash = pic
                .canister_status(instance, None)
                .map_err(|error| anyhow!("read installed module hash: {error:?}"))?
                .module_hash
                .ok_or_else(|| anyhow!("installed instance has no module hash"))?;
            assert_eq!(
                installed_hash,
                module_hash.as_slice(),
                "each instance uses the same production module bytes"
            );
        }

        let info_a: InstanceInfo = query(&pic, instance_a, "get_instance", ())?;
        let info_b: InstanceInfo = query(&pic, instance_b, "get_instance", ())?;
        let info_none: InstanceInfo = query(&pic, instance_none, "get_instance", ())?;
        assert_eq!(info_a.surplus_canister, Some(recipient_a));
        assert_eq!(info_b.surplus_canister, Some(recipient_b));
        assert_eq!(info_none.surplus_canister, None);
        let destination_a = legacy_account_id(info_a.surplus_canister.unwrap(), [0; 32]);
        let destination_b = legacy_account_id(info_b.surplus_canister.unwrap(), [0; 32]);
        assert_ne!(destination_a, destination_b);

        let logs_a = pic
            .fetch_canister_logs(instance_a, Principal::anonymous())
            .map_err(|error| anyhow!("fetch instance A logs: {error:?}"))?;
        let logs_none = pic
            .fetch_canister_logs(instance_none, Principal::anonymous())
            .map_err(|error| anyhow!("fetch null-recipient logs: {error:?}"))?;
        let text_a = logs_a
            .iter()
            .map(|entry| String::from_utf8_lossy(&entry.content).into_owned())
            .collect::<Vec<_>>()
            .join("\n");
        let text_none = logs_none
            .iter()
            .map(|entry| String::from_utf8_lossy(&entry.content).into_owned())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text_a.contains(&format!("surplus={recipient_a}")));
        assert!(text_none.contains("surplus=none"));

        pic.advance_time(std::time::Duration::from_secs(300));
        pic.tick();
        let controller = pic
            .get_controllers(instance_a)
            .first()
            .copied()
            .ok_or_else(|| anyhow!("instance A has no controller"))?;
        pic.upgrade_canister(
            instance_a,
            production_wasm,
            encode_one(())?,
            Some(controller),
        )
        .map_err(|error| anyhow!("upgrade instance A: {error:?}"))?;
        assert_eq!(
            query::<_, InstanceInfo>(&pic, instance_a, "get_instance", ())?.surplus_canister,
            Some(recipient_a),
            "argument-free upgrade preserves the installed recipient"
        );
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn production_constructor_rejects_invalid_surplus_recipients() -> Result<()> {
        let production_wasm = wasm(&EVENT_HORIZON_PROD_WASM, "event-horizon", None)?;
        for invalid in 0..3 {
            let pic = PocketIcBuilder::new().with_application_subnet().build();
            let id = pic.create_canister();
            pic.add_cycles(id, 200_000_000_000_000);
            let recipient = match invalid {
                0 => Principal::anonymous(),
                1 => Principal::management_canister(),
                _ => id,
            };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                pic.install_canister(
                    id,
                    production_wasm.clone(),
                    encode_one(InitArgs {
                        observed_ledger: Principal::from_slice(&[9]),
                        sns_root: None,
                        surplus_canister: Some(recipient),
                    })
                    .expect("encode init args"),
                    None,
                );
            }));
            assert!(
                result.is_err(),
                "invalid surplus recipient {recipient} was accepted"
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn frontend_serves_embedded_svg_with_certificate() -> Result<()> {
        // A cold Wasm build must not leave the test replica idle while compiling.
        let frontend_wasm = wasm(&FRONTEND_WASM, "event-horizon-frontend", None)?;
        let pic = PocketIcBuilder::new().with_application_subnet().build();
        let id = pic.create_canister();
        pic.add_cycles(id, 200_000_000_000_000);
        pic.install_canister(id, frontend_wasm, vec![], None);
        for (url, source) in [
            (
                "/event-horizon.svg",
                workspace_root()?.join("canisters/frontend/public/event-horizon.svg"),
            ),
            (
                "/event-horizon-static.svg",
                workspace_root()?.join("canisters/frontend/public/event-horizon-static.svg"),
            ),
        ] {
            let svg = std::fs::read(source)?;
            let mut assembled = Vec::new();
            while assembled.len() < svg.len() {
                let headers = if assembled.is_empty() {
                    vec![]
                } else {
                    vec![("range".to_string(), format!("bytes={}-", assembled.len()))]
                };
                let response: HttpResponse = query(
                    &pic,
                    id,
                    "http_request",
                    HttpRequest {
                        method: "GET".to_string(),
                        url: url.to_string(),
                        headers,
                        body: vec![],
                        certificate_version: Some(2),
                    },
                )?;
                assert!(
                    response.status_code == 200 || response.status_code == 206,
                    "asset response must be complete or ranged: {url}"
                );
                assert!(response.headers.iter().any(|(name, value)| {
                    name.eq_ignore_ascii_case("content-type") && value == "image/svg+xml"
                }));
                assert!(response.headers.iter().any(|(name, value)| {
                    name.eq_ignore_ascii_case("content-security-policy")
                        && value.contains("style-src 'unsafe-inline'")
                        && value.contains("object-src 'none'")
                        && value.contains("frame-ancestors 'self'")
                }));
                assert!(response.headers.iter().any(|(name, value)| {
                    name.eq_ignore_ascii_case("IC-Certificate") && !value.is_empty()
                }));
                if response.status_code == 206 {
                    assert!(response.headers.iter().any(|(name, value)| {
                        name.eq_ignore_ascii_case("content-range")
                            && value.starts_with(&format!("bytes {}-", assembled.len()))
                            && value.ends_with(&format!("/{}", svg.len()))
                    }));
                } else {
                    assert!(
                        assembled.is_empty(),
                        "only the first response may be complete: {url}"
                    );
                }
                assert!(!response.body.is_empty());
                assembled.extend(response.body);
            }
            assert_eq!(assembled, svg, "{url}");
        }

        let pricing_response: HttpResponse = query(
            &pic,
            id,
            "http_request",
            HttpRequest {
                method: "GET".to_string(),
                url: "/pricing.json".to_string(),
                headers: vec![],
                body: vec![],
                certificate_version: Some(2),
            },
        )?;
        assert_eq!(pricing_response.status_code, 404);
        assert_eq!(
            pricing_response.body,
            std::fs::read(workspace_root()?.join("canisters/frontend/public/404.html"))?
        );
        assert!(pricing_response.headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("content-type") && value == "text/html"
        }));
        assert!(pricing_response.headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("IC-Certificate") && !value.is_empty()
        }));

        for (url, source, content_type, cache_control) in [
            (
                "/favicon.ico?v=1",
                workspace_root()?.join("canisters/frontend/public/favicon.ico"),
                "image/x-icon",
                "public, no-cache",
            ),
            (
                "/event-horizon-icon-512.png",
                workspace_root()?.join("canisters/frontend/public/event-horizon-icon-512.png"),
                "image/png",
                "public, no-cache",
            ),
            (
                "/github-mark-white.svg",
                workspace_root()?.join("canisters/frontend/public/github-mark-white.svg"),
                "image/svg+xml",
                "public, no-cache",
            ),
            (
                "/jupiter-faucet.ico",
                workspace_root()?.join("canisters/frontend/public/jupiter-faucet.ico"),
                "image/x-icon",
                "public, no-cache",
            ),
            (
                "/icp-infinity.svg",
                workspace_root()?.join("canisters/frontend/public/icp-infinity.svg"),
                "image/svg+xml",
                "public, no-cache",
            ),
            (
                "/.well-known/ic-domains",
                workspace_root()?.join("canisters/frontend/public/.well-known/ic-domains"),
                "text/plain; charset=utf-8",
                "public, no-cache, no-store",
            ),
            (
                "/og/event-horizon-preview-v1.jpg",
                workspace_root()?.join("canisters/frontend/public/og/event-horizon-preview-v1.jpg"),
                "image/jpeg",
                "public, no-cache",
            ),
        ] {
            let response: HttpResponse = query(
                &pic,
                id,
                "http_request",
                HttpRequest {
                    method: "GET".to_string(),
                    url: url.to_string(),
                    headers: vec![],
                    body: vec![],
                    certificate_version: Some(2),
                },
            )?;
            assert_eq!(response.status_code, 200, "{url}");
            assert_eq!(response.body, std::fs::read(source)?, "{url}");
            assert!(response.headers.iter().any(|(name, value)| {
                name.eq_ignore_ascii_case("content-type") && value == content_type
            }));
            assert!(response.headers.iter().any(|(name, value)| {
                name.eq_ignore_ascii_case("cache-control") && value == cache_control
            }));
            assert!(response.headers.iter().any(|(name, value)| {
                name.eq_ignore_ascii_case("IC-Certificate") && !value.is_empty()
            }));
        }

        for missing_url in [
            "/og/missing.jpg",
            "/examples/subnet-map-widget/index.html",
            "/subnet-map-widget.js",
            "/subnet-map-widget.css",
        ] {
            let missing_preview: HttpResponse = query(
                &pic,
                id,
                "http_request",
                HttpRequest {
                    method: "GET".to_string(),
                    url: missing_url.to_string(),
                    headers: vec![],
                    body: vec![],
                    certificate_version: Some(2),
                },
            )?;
            assert_eq!(missing_preview.status_code, 404);
            assert!(missing_preview.headers.iter().any(|(name, value)| {
                name.eq_ignore_ascii_case("IC-Certificate") && !value.is_empty()
            }));
            assert_eq!(
                missing_preview.body,
                std::fs::read(workspace_root()?.join("canisters/frontend/public/404.html"))?
            );
        }

        let removed_update = pic.update_call(
            id,
            Principal::anonymous(),
            "http_request_update",
            encode_one(HttpRequest {
                method: "GET".to_string(),
                url: "/pricing.json".to_string(),
                headers: vec![],
                body: vec![],
                certificate_version: Some(2),
            })?,
        );
        assert!(
            removed_update.is_err(),
            "the frontend must not expose the removed pricing update proxy"
        );

        Ok(())
    }

    #[test]
    #[ignore = "builds wasm and runs PocketIC"]
    fn frontend_transition_urls_are_certified_and_require_revalidation() -> Result<()> {
        let frontend_wasm = match std::env::var_os("EH_TEST_FRONTEND_WASM") {
            Some(path) => std::fs::read(path)?,
            None => wasm(&FRONTEND_WASM, "event-horizon-frontend", None)?,
        };
        let pic = PocketIcBuilder::new().with_application_subnet().build();
        let id = pic.create_canister();
        pic.add_cycles(id, 200_000_000_000_000);
        pic.install_canister(id, frontend_wasm, vec![], None);
        let request = |url: &str| -> Result<HttpResponse> {
            query(
                &pic,
                id,
                "http_request",
                HttpRequest {
                    method: "GET".to_string(),
                    url: url.to_string(),
                    headers: vec![],
                    body: vec![],
                    certificate_version: Some(2),
                },
            )
        };
        let index = request("/")?;
        assert_eq!(index.status_code, 200);
        assert!(index.headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("content-security-policy")
                && value.contains("object-src 'self'")
                && value.contains("frame-src 'self' https://dashboard.internetcomputer.org;")
                && value.contains("default-src 'self'")
                && value.contains("connect-src 'self' https://icp-api.io;")
                && value.contains("img-src 'self' data:;")
                && value.contains("style-src 'self';")
                && value.contains("script-src 'self';")
                && value.contains("base-uri 'none';")
                && value.contains("frame-ancestors 'none'")
        }));
        let html = String::from_utf8(index.body)?;
        assert!(html.contains("styles.css?v=12"));
        assert!(html.contains("app.bundle.js?v=5"));
        assert!(html.contains("id=\"ledger-count\""));
        assert!(html.contains("id=\"ledger-rate\""));
        assert!(html.contains("id=\"ledger-rate-description\""));
        assert!(html.contains("id=\"operating-tier\""));
        assert!(html.contains("id=\"operating-balance\""));
        assert!(html.contains("id=\"operating-progress\""));
        assert!(html.contains("<dialog id=\"subnet-map\""));
        assert!(html.contains("class=\"subnet-widget\" data-mode=\"minimised\""));
        assert!(html.contains("class=\"subnet-tab-trigger\" data-subnet-mode=\"thumbnail\""));
        assert!(html.contains("aria-label=\"Show Fully on-chain thumbnail\""));
        assert!(html.contains("class=\"visually-hidden\">Loading subnet map…</span>"));
        assert!(html.contains(">Design Principles</span>"));
        assert!(html.contains("class=\"subnet-section__embed\" inert aria-hidden=\"true\""));
        let main = html.find("<main id=\"main-content\"").unwrap();
        assert!(html.find("</main>").unwrap() < html.find("<dialog").unwrap());
        assert_eq!(html.matches("<iframe").count(), 1);
        assert!(html.contains("data-src=\"https://dashboard.internetcomputer.org/embed/"));
        assert!(html.contains("referrerpolicy=\"no-referrer\""));
        assert!(html.contains("sandbox=\"allow-scripts allow-same-origin allow-popups allow-popups-to-escape-sandbox\""));
        assert!(!html
            .contains("All Event Horizon canisters are hosted on one of the largest ICP subnets."));
        assert_eq!(html.matches("name=\"event-horizon-sections\"").count(), 6);
        assert!(!html.contains("<details open"));
        let mut previous = main;
        for id in [
            "protocol-overview",
            "open-source",
            "immutability",
            "endowment-funding",
            "internet-computer",
            "network",
            "builder",
            "complete",
            "protocol",
            "open-deployment",
        ] {
            let position = html.find(&format!("id=\"{id}\"")).unwrap();
            assert!(position > previous);
            previous = position;
        }
        assert!(!html.contains("View subnet details"));
        assert!(!html.contains("How this data is sourced"));
        assert!(html.contains(">view it on ICP Dashboard</a>"));
        assert!(!html.contains("allow-top-navigation"));
        assert!(html.contains("data-src=\"https://dashboard.internetcomputer.org/embed/subnet-map?subnet=pzp6e-ekpqk-3c5x7-2h6so-njoeq-mt45d-h3h6c-q3mxf-vpeq5-fk5o7-yae\""));
        assert!(html.contains("ICP ledger transactions"));
        assert_eq!(
            html.matches("<link rel=\"canonical\" href=\"https://www.event-horizon-icp.com/\">")
                .count(),
            1
        );
        assert!(html.contains("<meta property=\"og:type\" content=\"website\">"));
        assert!(html.contains("<meta property=\"og:image\" content=\"https://www.event-horizon-icp.com/og/event-horizon-preview-v1.jpg\">"));
        assert!(html.contains("<meta name=\"twitter:card\" content=\"summary_large_image\">"));
        assert!(!html.contains("id=\"live-effects\""));
        assert!(!html.contains("href=\"styles.css\""));
        assert!(!html.contains("src=\"app.bundle.js\""));

        for (url, source) in [
            (
                "/styles.css?v=12",
                workspace_root()?.join("canisters/frontend/public/styles.css"),
            ),
            (
                "/app.bundle.js?v=5",
                workspace_root()?.join("canisters/frontend/public/app.bundle.js"),
            ),
        ] {
            let response = request(url)?;
            assert_eq!(response.status_code, 200, "{url}");
            assert_eq!(response.body, std::fs::read(source)?, "{url}");
            assert!(response.headers.iter().any(|(name, value)| {
                name.eq_ignore_ascii_case("cache-control") && value == "public, no-cache"
            }));
            assert!(response.headers.iter().any(|(name, value)| {
                name.eq_ignore_ascii_case("IC-Certificate") && !value.is_empty()
            }));
        }

        // The old URLs may still be present in an existing browser cache. New HTML no
        // longer references them, while the transition URLs are certified and revalidated.
        for url in ["/latency", "/latency.html"] {
            let response = request(url)?;
            assert_eq!(response.status_code, 200);
            assert_eq!(
                response.body,
                std::fs::read(workspace_root()?.join("canisters/frontend/public/latency.html"))?
            );
            assert!(response.headers.iter().any(|(name, value)| {
                name.eq_ignore_ascii_case("ic-certificate") && !value.is_empty()
            }));
            assert!(response.headers.iter().any(|(name, value)| {
                name.eq_ignore_ascii_case("content-security-policy")
                    && value.contains("frame-ancestors 'none'")
            }));
        }
        assert_eq!(request("/styles.css")?.status_code, 200);
        assert_eq!(request("/app.bundle.js")?.status_code, 200);
        Ok(())
    }
    include!("cycle_optimisation.rs");
    include!("inbound_poke.rs");
    include!("adaptive_page.rs");
    include!("poll_diagnostics.rs");
    include!("ledger_self_transfer.rs");
    #[cfg(feature = "nano_trial_test")]
    include!("nano_trial.rs");
}
