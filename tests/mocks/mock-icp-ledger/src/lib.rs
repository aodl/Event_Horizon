use std::cell::RefCell;

use candid::{CandidType, Deserialize, Int, Nat, Principal};
use ic_cdk::call::Call;
#[cfg(feature = "generic_icrc3")]
use icrc_ledger_types::icrc3::{
    archive::QueryArchiveFn,
    blocks::{ArchivedBlocks, BlockWithId, GetBlocksRequest, GetBlocksResult, SupportedBlockType},
};
use icrc_ledger_types::{icrc::generic_value::ICRC3Value, icrc1::account::Account as IcrcAccount};
use sha2::{Digest, Sha224};

#[derive(Clone, Debug, CandidType, Deserialize, PartialEq, Eq)]
pub struct Tokens {
    pub e8s: u64,
}
#[derive(Clone, Debug, CandidType, Deserialize, PartialEq, Eq)]
pub struct TimeStamp {
    pub timestamp_nanos: u64,
}
#[derive(Clone, Debug, CandidType, Deserialize, PartialEq, Eq)]
pub struct Transaction {
    pub memo: u64,
    pub icrc1_memo: Option<Vec<u8>>,
    pub operation: Option<Operation>,
    pub created_at_time: TimeStamp,
}
#[derive(Clone, Debug, CandidType, Deserialize, PartialEq, Eq)]
pub enum Operation {
    Mint {
        to: Vec<u8>,
        amount: Tokens,
    },
    Burn {
        from: Vec<u8>,
        spender: Option<Vec<u8>>,
        amount: Tokens,
    },
    Transfer {
        from: Vec<u8>,
        to: Vec<u8>,
        amount: Tokens,
        fee: Tokens,
        spender: Option<Vec<u8>>,
    },
    Approve {
        from: Vec<u8>,
        spender: Vec<u8>,
        allowance_e8s: Int,
        allowance: Tokens,
        fee: Tokens,
        expires_at: Option<TimeStamp>,
        expected_allowance: Option<Tokens>,
    },
}
#[derive(Clone, Debug, CandidType, Deserialize, PartialEq, Eq)]
pub struct Block {
    pub parent_hash: Option<Vec<u8>>,
    pub transaction: Transaction,
    pub timestamp: TimeStamp,
}
#[derive(Clone, Debug, CandidType, Deserialize)]
pub struct GetBlocksArgs {
    pub start: u64,
    pub length: u64,
}
#[derive(CandidType, Deserialize)]
struct ArchiveBlockRange {
    blocks: Vec<Block>,
}

#[derive(CandidType, Deserialize)]
enum ArchiveError {
    BadFirstBlockIndex {
        requested_index: u64,
        first_valid_index: u64,
    },
    Other {
        error_code: u64,
        error_message: String,
    },
}

type ArchiveResult = Result<ArchiveBlockRange, ArchiveError>;
candid::define_function!(pub ArchiveCallback : (GetBlocksArgs) -> (ArchiveResult) query);

#[derive(Clone, Debug, CandidType, Deserialize)]
pub struct ArchivedRange {
    pub start: u64,
    pub length: u64,
    pub callback: ArchiveCallback,
}
#[derive(Clone, Debug, CandidType, Deserialize)]
pub struct QueryBlocksResponse {
    pub chain_length: u64,
    pub blocks: Vec<Block>,
    pub first_block_index: u64,
    pub archived_blocks: Vec<ArchivedRange>,
}
#[derive(Clone, Debug, CandidType, Deserialize, PartialEq, Eq)]
pub struct Account {
    pub owner: Principal,
    pub subaccount: Option<Vec<u8>>,
}

#[derive(Clone, Debug, CandidType, Deserialize, PartialEq, Eq)]
pub struct LegacyTransferArg {
    pub memo: u64,
    pub amount: Tokens,
    pub fee: Tokens,
    pub from_subaccount: Option<[u8; 32]>,
    pub to: Vec<u8>,
    pub created_at_time: Option<TimeStamp>,
}
#[derive(Clone, Debug, CandidType, Deserialize, PartialEq, Eq)]
pub enum LegacyTransferError {
    BadFee { expected_fee: Tokens },
    InsufficientFunds { balance: Tokens },
    TxTooOld { allowed_window_nanos: u64 },
    TxCreatedInFuture,
    TxDuplicate { duplicate_of: u64 },
}
type LegacyTransferResult = Result<u64, LegacyTransferError>;

#[derive(Clone, Debug, CandidType, Deserialize)]
pub struct DebugAppendTransfer {
    pub from: IcrcAccount,
    pub to: IcrcAccount,
    pub amount_e8s: u64,
    pub icrc1_memo: Option<Vec<u8>>,
}
#[derive(Clone, Copy, Debug, CandidType, Deserialize)]
pub enum DebugBatchKind {
    Specific,
    Irrelevant,
}
#[derive(Clone, Debug, CandidType, Deserialize)]
pub struct DebugAppendBatch {
    pub kind: DebugBatchKind,
    pub start: u64,
    pub count: u64,
}
#[derive(Clone, Debug, CandidType, Deserialize)]
pub struct DebugEmptyFirstOverride {
    pub requested_start: u64,
    pub first_block_index: u64,
}
#[cfg(feature = "generic_icrc3")]
#[derive(Clone, Debug, CandidType, Deserialize)]
pub struct DebugIcrcDuplicateReply {
    pub requested_start: u64,
    pub conflicting: bool,
}
#[cfg(feature = "generic_icrc3")]
#[derive(Clone, Debug, CandidType, Deserialize)]
pub struct DebugAppendNatTransfer {
    pub from: IcrcAccount,
    pub to: IcrcAccount,
    pub amount: Nat,
    pub icrc1_memo: Option<Vec<u8>>,
}
#[derive(Clone, Debug, CandidType, Deserialize)]
pub struct DebugSetBalance {
    pub account: Account,
    pub e8s: u64,
}
#[derive(Clone, Debug, CandidType, Deserialize)]
pub struct DebugProfile {
    pub symbol: String,
    pub decimals: u8,
    pub supports_2xfer: bool,
}
#[cfg(feature = "generic_icrc3")]
#[derive(Clone, Debug, CandidType, Deserialize)]
pub struct DebugMintingAccount {
    pub account: Option<IcrcAccount>,
}
#[cfg(feature = "generic_icrc3")]
#[derive(Clone, Debug, CandidType, Deserialize)]
pub struct DebugCapabilities {
    pub advertises_icrc1: bool,
    pub advertises_icrc3: bool,
    pub advertises_1xfer: bool,
}
#[derive(Clone, Copy, Debug, CandidType, Deserialize, PartialEq, Eq)]
pub enum DebugLegacyBehavior {
    Normal,
    DropResponseAfterAccept,
    DuplicateResponseAfterAccept,
    BadFee,
    InsufficientFunds,
    TooOld,
    CreatedInFuture,
}

// Big-endian ASCII `SURPLUS1`, matching Event Horizon's protocol memo.
const SURPLUS_TRANSFER_MEMO: u64 = u64::from_be_bytes(*b"SURPLUS1");

#[derive(Clone)]
struct Balance {
    account: Account,
    e8s: u64,
}
#[derive(Clone)]
struct LegacyDedup {
    caller: Principal,
    arg: LegacyTransferArg,
    block: u64,
}
#[derive(CandidType, Deserialize)]
struct ArchiveRoute {
    canister: Principal,
    method: String,
    intervals: Vec<(u64, u64)>,
}

struct State {
    blocks: Vec<Block>,
    icrc_blocks: Vec<ICRC3Value>,
    first_local: u64,
    suppress_archive_info: bool,
    archive_canister: Option<Principal>,
    archive_reply_limit: u64,
    archive_routes: Vec<ArchiveRoute>,
    archive_window: Option<(u64, u64)>,
    archive_error: Option<bool>,
    #[cfg(feature = "generic_icrc3")]
    archive_requests: Vec<(u64, u64)>,
    #[cfg(feature = "generic_icrc3")]
    archive_missing_index: Option<u64>,
    empty_first_overrides: Vec<DebugEmptyFirstOverride>,
    query_blocks_reject_starts: Vec<u64>,
    #[cfg(feature = "generic_icrc3")]
    icrc_excess_live_starts: Vec<u64>,
    #[cfg(feature = "generic_icrc3")]
    icrc_duplicate_reply: Option<DebugIcrcDuplicateReply>,
    fee_e8s: u64,
    fee_unavailable: bool,
    balances: Vec<Balance>,
    legacy_dedup: Vec<LegacyDedup>,
    legacy_behavior: DebugLegacyBehavior,
    surplus_legacy_behavior: DebugLegacyBehavior,
    accepted_legacy_transfers: u64,
    legacy_transfer_calls: u64,
    #[cfg(feature = "generic_icrc3")]
    profile_available: bool,
    symbol: String,
    decimals: u8,
    #[cfg(feature = "generic_icrc3")]
    supports_2xfer: bool,
    #[cfg(feature = "generic_icrc3")]
    capabilities: DebugCapabilities,
    #[cfg(feature = "generic_icrc3")]
    minting_account: Option<IcrcAccount>,
}
impl Default for State {
    fn default() -> Self {
        Self {
            blocks: vec![],
            icrc_blocks: vec![],
            first_local: 0,
            suppress_archive_info: false,
            archive_canister: None,
            archive_reply_limit: u64::MAX,
            archive_routes: vec![],
            archive_window: None,
            archive_error: None,
            #[cfg(feature = "generic_icrc3")]
            archive_requests: vec![],
            #[cfg(feature = "generic_icrc3")]
            archive_missing_index: None,
            empty_first_overrides: vec![],
            query_blocks_reject_starts: vec![],
            #[cfg(feature = "generic_icrc3")]
            icrc_excess_live_starts: vec![],
            #[cfg(feature = "generic_icrc3")]
            icrc_duplicate_reply: None,
            fee_e8s: 10_000,
            fee_unavailable: false,
            balances: vec![],
            legacy_dedup: vec![],
            legacy_behavior: DebugLegacyBehavior::Normal,
            surplus_legacy_behavior: DebugLegacyBehavior::Normal,
            accepted_legacy_transfers: 0,
            legacy_transfer_calls: 0,
            #[cfg(feature = "generic_icrc3")]
            profile_available: true,
            symbol: "ICP".into(),
            decimals: 8,
            #[cfg(feature = "generic_icrc3")]
            supports_2xfer: true,
            #[cfg(feature = "generic_icrc3")]
            capabilities: DebugCapabilities {
                advertises_icrc1: true,
                advertises_icrc3: true,
                advertises_1xfer: true,
            },
            #[cfg(feature = "generic_icrc3")]
            minting_account: None,
        }
    }
}
thread_local! { static STATE: RefCell<State> = RefCell::new(State::default()); }

fn account_identifier(owner: Principal, subaccount: [u8; 32]) -> [u8; 32] {
    let mut h = Sha224::new();
    h.update(b"\x0Aaccount-id");
    h.update(owner.as_slice());
    h.update(subaccount);
    let hash = h.finalize();
    let mut out = [0u8; 32];
    out[..4].copy_from_slice(&crc32fast::hash(&hash).to_be_bytes());
    out[4..].copy_from_slice(&hash);
    out
}
fn numbered_subaccount(number: u64) -> [u8; 32] {
    let mut subaccount = [0u8; 32];
    subaccount[24..].copy_from_slice(&number.to_be_bytes());
    subaccount
}
fn synthetic_subscriber(index: u64) -> Principal {
    let mut bytes = [0u8; 9];
    bytes[0] = 0x7f;
    bytes[1..].copy_from_slice(&index.to_be_bytes());
    Principal::from_slice(&bytes)
}
fn balance_of(state: &State, account: &Account) -> u64 {
    state
        .balances
        .iter()
        .find(|b| b.account == *account)
        .map(|b| b.e8s)
        .unwrap_or(0)
}
fn set_balance(state: &mut State, account: Account, value: u64) {
    if let Some(b) = state.balances.iter_mut().find(|b| b.account == account) {
        b.e8s = value;
    } else {
        state.balances.push(Balance {
            account,
            e8s: value,
        });
    }
}
fn append_transfer(
    state: &mut State,
    from: IcrcAccount,
    to: IcrcAccount,
    amount: u64,
    fee: u64,
    memo: Option<Vec<u8>>,
    legacy_memo: u64,
) -> u64 {
    let idx = state.blocks.len() as u64;
    let now = ic_cdk::api::time();
    let from_id = account_identifier(from.owner, *from.effective_subaccount());
    let to_id = account_identifier(to.owner, *to.effective_subaccount());
    let account_value = |account: IcrcAccount| {
        ICRC3Value::Array(vec![
            ICRC3Value::Blob(account.owner.as_slice().to_vec().into()),
            ICRC3Value::Blob(account.effective_subaccount().to_vec().into()),
        ])
    };
    let mut tx = std::collections::BTreeMap::from([
        ("op".into(), ICRC3Value::Text("xfer".into())),
        ("from".into(), account_value(from)),
        ("to".into(), account_value(to)),
        ("amt".into(), ICRC3Value::Nat(amount.into())),
    ]);
    if let Some(value) = memo.clone() {
        tx.insert("memo".into(), ICRC3Value::Blob(value.into()));
    }
    state
        .icrc_blocks
        .push(ICRC3Value::Map(std::collections::BTreeMap::from([
            ("btype".into(), ICRC3Value::Text("1xfer".into())),
            ("tx".into(), ICRC3Value::Map(tx)),
        ])));
    state.blocks.push(Block {
        parent_hash: None,
        transaction: Transaction {
            memo: legacy_memo,
            icrc1_memo: memo,
            operation: Some(Operation::Transfer {
                from: from_id.to_vec(),
                to: to_id.to_vec(),
                amount: Tokens { e8s: amount },
                fee: Tokens { e8s: fee },
                spender: None,
            }),
            created_at_time: TimeStamp {
                timestamp_nanos: now,
            },
        },
        timestamp: TimeStamp {
            timestamp_nanos: now,
        },
    });
    idx
}

#[ic_cdk::update]
fn debug_repair_last_transfer(arg: DebugAppendTransfer) {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        let Some(last) = s.icrc_blocks.last_mut() else {
            ic_cdk::trap("no block to repair")
        };
        let account_value = |account: IcrcAccount| {
            ICRC3Value::Array(vec![
                ICRC3Value::Blob(account.owner.as_slice().to_vec().into()),
                ICRC3Value::Blob(account.effective_subaccount().to_vec().into()),
            ])
        };
        let mut tx = std::collections::BTreeMap::from([
            ("op".into(), ICRC3Value::Text("xfer".into())),
            ("from".into(), account_value(arg.from)),
            ("to".into(), account_value(arg.to)),
            ("amt".into(), ICRC3Value::Nat(arg.amount_e8s.into())),
        ]);
        if let Some(memo) = arg.icrc1_memo {
            tx.insert("memo".into(), ICRC3Value::Blob(memo.into()));
        }
        *last = ICRC3Value::Map(std::collections::BTreeMap::from([
            ("btype".into(), ICRC3Value::Text("1xfer".into())),
            ("tx".into(), ICRC3Value::Map(tx)),
        ]));
    })
}

#[ic_cdk::init]
fn init() {
    STATE.with(|s| *s.borrow_mut() = State::default());
}

#[ic_cdk::query]
fn query_blocks(args: GetBlocksArgs) -> QueryBlocksResponse {
    STATE.with(|s| {
        let s = s.borrow();
        if s.query_blocks_reject_starts.contains(&args.start) {
            ic_cdk::trap("forced query_blocks rejection")
        }
        let chain = s.blocks.len() as u64;
        if args.length == 0 {
            return QueryBlocksResponse {
                chain_length: chain,
                blocks: vec![],
                first_block_index: args.start,
                archived_blocks: vec![],
            };
        }
        let request_end = args.start.saturating_add(args.length).min(chain);
        let archive_end = s.first_local.min(request_end);
        let mut archived = vec![];
        if args.start < archive_end && !s.suppress_archive_info {
            if s.archive_routes.is_empty() {
                archived.push(ArchivedRange {
                    start: args.start,
                    length: archive_end - args.start,
                    callback: ArchiveCallback::new(
                        s.archive_canister
                            .unwrap_or_else(ic_cdk::api::canister_self),
                        "read_legacy_history".into(),
                    ),
                });
            } else {
                archived.extend(s.archive_routes.iter().flat_map(|route| {
                    route
                        .intervals
                        .iter()
                        .map(|&(start, length)| ArchivedRange {
                            start,
                            length,
                            callback: ArchiveCallback::new(route.canister, route.method.clone()),
                        })
                }));
            }
        }
        let first_live = args.start.max(s.first_local);
        let blocks: Vec<_> = (first_live..request_end)
            .map(|i| s.blocks[i as usize].clone())
            .collect();
        let first = if blocks.is_empty() {
            s.empty_first_overrides
                .iter()
                .find(|value| value.requested_start == args.start)
                .map(|value| value.first_block_index)
                .unwrap_or(first_live)
        } else {
            first_live
        };
        QueryBlocksResponse {
            chain_length: chain,
            blocks,
            first_block_index: first,
            archived_blocks: archived,
        }
    })
}

#[ic_cdk::query]
fn icrc1_balance_of(account: Account) -> Nat {
    STATE.with(|s| Nat::from(balance_of(&s.borrow(), &account)))
}
#[ic_cdk::query]
fn icrc1_fee() -> Nat {
    STATE.with(|s| {
        let state = s.borrow();
        if state.fee_unavailable {
            ic_cdk::trap("fee unavailable in fixture");
        }
        Nat::from(state.fee_e8s)
    })
}

#[ic_cdk::update]
async fn transfer(arg: LegacyTransferArg) -> LegacyTransferResult {
    let caller = ic_cdk::api::msg_caller();
    let accepted: Result<(u64, DebugLegacyBehavior), LegacyTransferError> = STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.legacy_transfer_calls += 1;
        if let Some(found) = s
            .legacy_dedup
            .iter()
            .find(|d| d.caller == caller && d.arg == arg)
        {
            return Err(LegacyTransferError::TxDuplicate {
                duplicate_of: found.block,
            });
        }
        let behavior = if arg.memo == SURPLUS_TRANSFER_MEMO {
            s.surplus_legacy_behavior
        } else {
            s.legacy_behavior
        };
        match behavior {
            DebugLegacyBehavior::BadFee => {
                return Err(LegacyTransferError::BadFee {
                    expected_fee: Tokens { e8s: s.fee_e8s },
                })
            }
            DebugLegacyBehavior::InsufficientFunds => {
                return Err(LegacyTransferError::InsufficientFunds {
                    balance: Tokens { e8s: 0 },
                })
            }
            DebugLegacyBehavior::TooOld => {
                return Err(LegacyTransferError::TxTooOld {
                    allowed_window_nanos: 60_000_000_000,
                })
            }
            DebugLegacyBehavior::CreatedInFuture => {
                return Err(LegacyTransferError::TxCreatedInFuture)
            }
            DebugLegacyBehavior::Normal
            | DebugLegacyBehavior::DropResponseAfterAccept
            | DebugLegacyBehavior::DuplicateResponseAfterAccept => {}
        }
        if arg.fee.e8s != s.fee_e8s {
            return Err(LegacyTransferError::BadFee {
                expected_fee: Tokens { e8s: s.fee_e8s },
            });
        }
        if arg.to.len() != 32 {
            return Err(LegacyTransferError::InsufficientFunds {
                balance: Tokens { e8s: 0 },
            });
        }
        let source = Account {
            owner: caller,
            subaccount: arg.from_subaccount.map(|x| x.to_vec()),
        };
        let balance = balance_of(&s, &source);
        let need = arg.amount.e8s.saturating_add(arg.fee.e8s);
        if balance < need {
            return Err(LegacyTransferError::InsufficientFunds {
                balance: Tokens { e8s: balance },
            });
        }
        let source_account = IcrcAccount {
            owner: caller,
            subaccount: arg.from_subaccount,
        };
        let self_transfer =
            arg.to == account_identifier(caller, *source_account.effective_subaccount());
        let remaining = if self_transfer {
            balance - arg.fee.e8s
        } else {
            balance - need
        };
        set_balance(&mut s, source, remaining);
        let block = append_transfer(
            &mut s,
            source_account,
            if self_transfer {
                source_account
            } else {
                IcrcAccount::from(Principal::management_canister())
            },
            arg.amount.e8s,
            arg.fee.e8s,
            None,
            arg.memo,
        );
        let transaction = &mut s.blocks[block as usize].transaction;
        if let Some(Operation::Transfer { to, .. }) = &mut transaction.operation {
            to.clone_from(&arg.to);
        }
        if let Some(created_at_time) = &arg.created_at_time {
            transaction.created_at_time = created_at_time.clone();
        }
        s.legacy_dedup.push(LegacyDedup {
            caller,
            arg: arg.clone(),
            block,
        });
        s.accepted_legacy_transfers += 1;
        Ok((block, behavior))
    });
    let (block, behavior) = accepted?;
    if behavior == DebugLegacyBehavior::DuplicateResponseAfterAccept {
        return Err(LegacyTransferError::TxDuplicate {
            duplicate_of: block,
        });
    }
    if behavior == DebugLegacyBehavior::DropResponseAfterAccept {
        // Crossing an await commits the accepted transfer before the subsequent trap,
        // faithfully modelling an accepted ledger transfer whose response is lost.
        Call::unbounded_wait(ic_cdk::api::canister_self(), "debug_noop")
            .await
            .unwrap_or_else(|e| ic_cdk::trap(format!("debug barrier failed: {e:?}")));
        ic_cdk::trap("forced lost legacy transfer response");
    }
    Ok(block)
}

#[ic_cdk::update]
fn debug_noop() {}

#[ic_cdk::update]
fn debug_append_transfer(arg: DebugAppendTransfer) -> u64 {
    STATE.with(|s| {
        append_transfer(
            &mut s.borrow_mut(),
            arg.from,
            arg.to,
            arg.amount_e8s,
            10_000,
            arg.icrc1_memo,
            0,
        )
    })
}
// Fixture setup only: keep large paired backlogs outside measured intervals.
#[ic_cdk::update]
fn debug_append_transfers(transfers: Vec<DebugAppendTransfer>) -> u64 {
    assert!(transfers.len() <= 256);
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        for arg in transfers {
            append_transfer(
                &mut state,
                arg.from,
                arg.to,
                arg.amount_e8s,
                10_000,
                arg.icrc1_memo,
                0,
            );
        }
        state.icrc_blocks.len() as u64
    })
}
#[ic_cdk::update]
fn debug_append_batch(arg: DebugAppendBatch) -> u64 {
    assert!(
        arg.count <= 128,
        "debug append batches are limited to 128 blocks"
    );
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        for index in arg.start..arg.start.saturating_add(arg.count) {
            let to = match arg.kind {
                DebugBatchKind::Specific => IcrcAccount {
                    owner: synthetic_subscriber(index),
                    subaccount: Some(numbered_subaccount(0)),
                },
                DebugBatchKind::Irrelevant => IcrcAccount {
                    owner: Principal::from_slice(&[8]),
                    subaccount: Some(numbered_subaccount(index)),
                },
            };
            append_transfer(
                &mut state,
                IcrcAccount {
                    owner: Principal::from_slice(&[9]),
                    subaccount: Some([0; 32]),
                },
                to,
                index.saturating_add(1),
                10_000,
                None,
                0,
            );
        }
        state.icrc_blocks.len() as u64
    })
}
#[ic_cdk::update]
fn debug_append_transfer_from(arg: DebugAppendTransfer) -> u64 {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        let id = append_transfer(
            &mut s,
            arg.from,
            arg.to,
            arg.amount_e8s,
            10_000,
            arg.icrc1_memo,
            0,
        );
        if let ICRC3Value::Map(block) = &mut s.icrc_blocks[id as usize] {
            block.insert("btype".into(), ICRC3Value::Text("2xfer".into()));
        }
        id
    })
}
#[cfg(feature = "generic_icrc3")]
#[ic_cdk::update]
fn debug_append_nat_transfer(arg: DebugAppendNatTransfer) -> u64 {
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        let id = state.icrc_blocks.len() as u64;
        let account_value = |account: IcrcAccount| {
            ICRC3Value::Array(vec![
                ICRC3Value::Blob(account.owner.as_slice().to_vec().into()),
                ICRC3Value::Blob(account.effective_subaccount().to_vec().into()),
            ])
        };
        let mut tx = std::collections::BTreeMap::from([
            ("op".into(), ICRC3Value::Text("xfer".into())),
            ("from".into(), account_value(arg.from)),
            ("to".into(), account_value(arg.to)),
            ("amt".into(), ICRC3Value::Nat(arg.amount)),
        ]);
        if let Some(memo) = arg.icrc1_memo {
            tx.insert("memo".into(), ICRC3Value::Blob(memo.into()));
        }
        state
            .icrc_blocks
            .push(ICRC3Value::Map(std::collections::BTreeMap::from([
                ("btype".into(), ICRC3Value::Text("1xfer".into())),
                ("tx".into(), ICRC3Value::Map(tx)),
            ])));
        id
    })
}
#[ic_cdk::update]
fn debug_append_other(kind: String) -> u64 {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        let id = s.icrc_blocks.len() as u64;
        s.icrc_blocks
            .push(ICRC3Value::Map(std::collections::BTreeMap::from([(
                "btype".into(),
                ICRC3Value::Text(kind),
            )])));
        s.blocks.push(Block {
            parent_hash: None,
            transaction: Transaction {
                memo: 0,
                icrc1_memo: None,
                operation: None,
                created_at_time: TimeStamp {
                    timestamp_nanos: ic_cdk::api::time(),
                },
            },
            timestamp: TimeStamp {
                timestamp_nanos: ic_cdk::api::time(),
            },
        });
        id
    })
}
#[ic_cdk::update]
fn debug_append_legacy_other(kind: String) -> u64 {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        let id = s.blocks.len() as u64;
        let account = account_identifier(Principal::from_slice(&[9]), [0; 32]).to_vec();
        let tokens = Tokens { e8s: 1 };
        let operation = match kind.as_str() {
            "mint" => Operation::Mint {
                to: account,
                amount: tokens,
            },
            "burn" => Operation::Burn {
                from: account,
                spender: None,
                amount: tokens,
            },
            "approve" => Operation::Approve {
                from: account.clone(),
                spender: account,
                allowance_e8s: Int::from(1),
                allowance: tokens,
                fee: Tokens { e8s: 10_000 },
                expires_at: None,
                expected_allowance: None,
            },
            _ => ic_cdk::trap("unknown legacy operation"),
        };
        s.icrc_blocks
            .push(ICRC3Value::Map(std::collections::BTreeMap::from([(
                "btype".into(),
                ICRC3Value::Text(kind),
            )])));
        let now = ic_cdk::api::time();
        s.blocks.push(Block {
            parent_hash: None,
            transaction: Transaction {
                memo: 0,
                icrc1_memo: None,
                operation: Some(operation),
                created_at_time: TimeStamp {
                    timestamp_nanos: now,
                },
            },
            timestamp: TimeStamp {
                timestamp_nanos: now,
            },
        });
        id
    })
}
#[ic_cdk::update]
fn debug_append_malformed_transfer() -> u64 {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        let id = s.icrc_blocks.len() as u64;
        s.icrc_blocks
            .push(ICRC3Value::Map(std::collections::BTreeMap::from([
                ("btype".into(), ICRC3Value::Text("1xfer".into())),
                (
                    "tx".into(),
                    ICRC3Value::Map(std::collections::BTreeMap::new()),
                ),
            ])));
        s.blocks.push(Block {
            parent_hash: None,
            transaction: Transaction {
                memo: 0,
                icrc1_memo: None,
                operation: None,
                created_at_time: TimeStamp {
                    timestamp_nanos: ic_cdk::api::time(),
                },
            },
            timestamp: TimeStamp {
                timestamp_nanos: ic_cdk::api::time(),
            },
        });
        id
    })
}

#[derive(Clone, Debug, CandidType, Deserialize)]
struct SupportedStandard {
    name: String,
    url: String,
}

#[ic_cdk::query]
fn icrc1_supported_standards() -> Vec<SupportedStandard> {
    #[cfg(feature = "generic_icrc3")]
    STATE.with(|s| {
        if !s.borrow().profile_available {
            ic_cdk::trap("forced profile unavailable")
        }
    });
    #[allow(unused_mut)]
    let mut standards = Vec::new();
    #[cfg(not(feature = "generic_icrc3"))]
    standards.extend([
        SupportedStandard {
            name: "ICRC-1".into(),
            url: "https://github.com/dfinity/ICRC-1".into(),
        },
        SupportedStandard {
            name: "ICRC-2".into(),
            url: "https://github.com/dfinity/ICRC-1/tree/main/standards/ICRC-2".into(),
        },
    ]);
    #[cfg(feature = "generic_icrc3")]
    STATE.with(|s| {
        let capabilities = &s.borrow().capabilities;
        if capabilities.advertises_icrc1 {
            standards.push(SupportedStandard {
                name: "ICRC-1".into(),
                url: "https://github.com/dfinity/ICRC-1".into(),
            });
        }
        if capabilities.advertises_icrc3 {
            standards.push(SupportedStandard {
                name: "ICRC-3".into(),
                url: "https://github.com/dfinity/ICRC-1/tree/main/standards/ICRC-3".into(),
            });
        }
    });
    standards
}
#[ic_cdk::query]
fn icrc1_symbol() -> String {
    #[cfg(feature = "generic_icrc3")]
    STATE.with(|s| {
        if !s.borrow().profile_available {
            ic_cdk::trap("forced profile unavailable")
        }
    });
    STATE.with(|s| s.borrow().symbol.clone())
}
#[ic_cdk::query]
fn icrc1_decimals() -> u8 {
    #[cfg(feature = "generic_icrc3")]
    STATE.with(|s| {
        if !s.borrow().profile_available {
            ic_cdk::trap("forced profile unavailable")
        }
    });
    STATE.with(|s| s.borrow().decimals)
}
#[cfg(feature = "generic_icrc3")]
#[ic_cdk::query]
fn icrc1_minting_account() -> Option<IcrcAccount> {
    STATE.with(|s| s.borrow().minting_account)
}
#[cfg(feature = "generic_icrc3")]
#[ic_cdk::query]
fn icrc3_supported_block_types() -> Vec<SupportedBlockType> {
    STATE.with(|s| {
        if !s.borrow().profile_available {
            ic_cdk::trap("forced profile unavailable")
        }
    });
    let mut types = Vec::new();
    if STATE.with(|s| s.borrow().capabilities.advertises_1xfer) {
        types.push(SupportedBlockType {
            block_type: "1xfer".into(),
            url: "https://github.com/dfinity/ICRC-1".into(),
        });
    }
    if STATE.with(|s| s.borrow().supports_2xfer) {
        types.push(SupportedBlockType {
            block_type: "2xfer".into(),
            url: "https://github.com/dfinity/ICRC-1".into(),
        });
    }
    types
}
#[cfg(all(feature = "generic_icrc3", not(feature = "interleaving_gate")))]
#[ic_cdk::query(manual_reply = true)]
fn icrc3_get_blocks(args: Vec<GetBlocksRequest>) {
    // A replicated test can supply an already encoded reply so the mock's
    // five-billion-instruction query budget does not dominate large Nat tests.
    if RAW_ICRC_REPLY.with_borrow(|reply| {
        if let Some(reply) = reply.as_ref() {
            ic_cdk::api::msg_reply(reply);
            true
        } else {
            false
        }
    }) {
        return;
    }
    ic_cdk::api::msg_reply(candid::encode_one(icrc3_blocks_response(args)).unwrap());
}

#[cfg(all(feature = "generic_icrc3", not(feature = "interleaving_gate")))]
thread_local! {
    static RAW_ICRC_REPLY: RefCell<Option<Vec<u8>>> = const { RefCell::new(None) };
}

#[cfg(all(feature = "generic_icrc3", not(feature = "interleaving_gate")))]
#[ic_cdk::update]
fn debug_set_raw_icrc_reply(reply: Option<Vec<u8>>) {
    RAW_ICRC_REPLY.with_borrow_mut(|slot| *slot = reply);
}

#[cfg(all(feature = "generic_icrc3", feature = "interleaving_gate"))]
mod blocks_gate {
    use super::*;
    use std::cell::Cell;

    thread_local! {
        static HOLD: Cell<bool> = const { Cell::new(false) };
        static ENTERED: Cell<bool> = const { Cell::new(false) };
    }

    #[ic_cdk::update]
    fn debug_blocks_gate(hold: bool) {
        HOLD.set(hold);
        if hold {
            ENTERED.set(false);
        }
    }

    #[ic_cdk::query]
    fn debug_blocks_gate_entered() -> bool {
        ENTERED.get()
    }

    #[ic_cdk::update]
    fn debug_blocks_gate_tick() {}

    #[ic_cdk::update]
    async fn icrc3_get_blocks(args: Vec<GetBlocksRequest>) -> GetBlocksResult {
        let response = icrc3_blocks_response(args);
        ENTERED.set(true);
        while HOLD.get() {
            ic_cdk::call::Call::bounded_wait(
                ic_cdk::api::canister_self(),
                "debug_blocks_gate_tick",
            )
            .await
            .expect("mock gate tick");
        }
        response
    }
}

#[cfg(feature = "generic_icrc3")]
fn icrc3_blocks_response(args: Vec<GetBlocksRequest>) -> GetBlocksResult {
    STATE.with(|state| {
        let state = state.borrow();
        let mut blocks = Vec::new();
        let mut archived_blocks = Vec::new();
        for request in args {
            let (start, length) = request.as_start_and_length().unwrap();
            let first_block_position = blocks.len();
            let end = start
                .saturating_add(length)
                .min(state.icrc_blocks.len() as u64);
            let archive_end = state.first_local.min(end);
            let missing = state
                .archive_missing_index
                .filter(|id| (start..end).contains(id));
            if !state.suppress_archive_info && (start < archive_end || missing.is_some()) {
                if !state.archive_routes.is_empty() {
                    archived_blocks.extend(icrc_referrals(&state.archive_routes));
                } else if start < archive_end {
                    archived_blocks.push(ArchivedBlocks {
                        args: vec![GetBlocksRequest {
                            start: start.into(),
                            length: (archive_end - start).into(),
                        }],
                        callback: QueryArchiveFn::new(
                            state
                                .archive_canister
                                .unwrap_or_else(ic_cdk::api::canister_self),
                            "read_icrc_history",
                        ),
                    });
                }
            }
            for id in (start.max(state.first_local)..end).filter(|id| Some(*id) != missing) {
                blocks.push(BlockWithId {
                    id: id.into(),
                    block: state.icrc_blocks[id as usize].clone(),
                });
            }
            if state.icrc_excess_live_starts.contains(&start) {
                blocks.extend((0..=256u64).map(|offset| BlockWithId {
                    id: start.saturating_add(offset).into(),
                    block: ICRC3Value::Map(std::collections::BTreeMap::new()),
                }));
            } else if state
                .icrc_duplicate_reply
                .as_ref()
                .is_some_and(|value| value.requested_start == start)
                && blocks.len() > first_block_position
            {
                let mut duplicate = blocks[first_block_position].clone();
                if state
                    .icrc_duplicate_reply
                    .as_ref()
                    .is_some_and(|value| value.conflicting)
                {
                    duplicate.block = ICRC3Value::Nat(999u16.into());
                }
                blocks.push(duplicate);
            }
        }
        GetBlocksResult {
            log_length: (state.icrc_blocks.len() as u64).into(),
            blocks,
            archived_blocks,
        }
    })
}
#[cfg(feature = "generic_icrc3")]
#[ic_cdk::update]
fn debug_set_profile_available(value: bool) {
    STATE.with(|s| s.borrow_mut().profile_available = value);
}
#[cfg(feature = "generic_icrc3")]
#[ic_cdk::update]
fn debug_set_icrc_excess_live_starts(values: Vec<u64>) {
    assert!(values.len() <= 16, "at most 16 excessive-live starts");
    STATE.with(|s| s.borrow_mut().icrc_excess_live_starts = values);
}
#[cfg(feature = "generic_icrc3")]
#[ic_cdk::update]
fn debug_set_icrc_duplicate_reply(value: Option<DebugIcrcDuplicateReply>) {
    STATE.with(|s| s.borrow_mut().icrc_duplicate_reply = value);
}
#[cfg(feature = "generic_icrc3")]
#[ic_cdk::update]
fn debug_set_profile(value: DebugProfile) {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.symbol = value.symbol;
        s.decimals = value.decimals;
        s.supports_2xfer = value.supports_2xfer;
    });
}
#[cfg(feature = "generic_icrc3")]
#[ic_cdk::update]
fn debug_set_minting_account(value: DebugMintingAccount) {
    STATE.with(|s| s.borrow_mut().minting_account = value.account);
}
#[cfg(feature = "generic_icrc3")]
#[ic_cdk::update]
fn debug_set_capabilities(value: DebugCapabilities) {
    STATE.with(|s| s.borrow_mut().capabilities = value);
}
#[ic_cdk::query]
fn read_legacy_history(args: GetBlocksArgs) -> ArchiveResult {
    STATE.with(|state| {
        let state = state.borrow();
        match state.archive_error {
            Some(true) => {
                return Err(ArchiveError::BadFirstBlockIndex {
                    requested_index: args.start,
                    first_valid_index: args.start + 1,
                })
            }
            Some(false) => {
                return Err(ArchiveError::Other {
                    error_code: 42,
                    error_message: "mock archive unavailable".into(),
                })
            }
            None => {}
        }
        check_archive_window(&state, args.start, args.length);
        let end = args
            .start
            .saturating_add(args.length.min(state.archive_reply_limit))
            .min(state.first_local);
        Ok(ArchiveBlockRange {
            blocks: (args.start..end)
                .map(|id| state.blocks[id as usize].clone())
                .collect(),
        })
    })
}

thread_local! {
    static ARCHIVE_HOLD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static ARCHIVE_ENTERED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[ic_cdk::update]
fn debug_hold_archive(hold: bool) {
    ARCHIVE_HOLD.set(hold);
    if hold {
        ARCHIVE_ENTERED.set(false);
    }
}

#[ic_cdk::query]
fn debug_archive_entered() -> bool {
    ARCHIVE_ENTERED.get()
}

#[ic_cdk::update]
fn debug_archive_wait_tick() {}

#[ic_cdk::update]
async fn wait_for_legacy_history(args: GetBlocksArgs) -> ArchiveResult {
    ARCHIVE_ENTERED.set(true);
    while ARCHIVE_HOLD.get() {
        Call::bounded_wait(ic_cdk::api::canister_self(), "debug_archive_wait_tick")
            .await
            .expect("mock archive wait tick");
    }
    read_legacy_history(args)
}

#[ic_cdk::query]
fn archive_wrong_wire(_: GetBlocksArgs) -> u64 {
    42
}

fn check_archive_window(state: &State, start: u64, length: u64) {
    if let Some((floor, end)) = state.archive_window {
        assert!(
            floor <= start && length > 0 && start.checked_add(length).unwrap() <= end,
            "archive request outside the advertised interval"
        );
    }
}

#[cfg(feature = "generic_icrc3")]
fn icrc_referrals(routes: &[ArchiveRoute]) -> Vec<ArchivedBlocks> {
    routes
        .iter()
        .map(|route| ArchivedBlocks {
            args: route
                .intervals
                .iter()
                .map(|&(start, length)| GetBlocksRequest {
                    start: start.into(),
                    length: length.into(),
                })
                .collect(),
            callback: QueryArchiveFn::new(route.canister, &route.method),
        })
        .collect()
}

#[cfg(feature = "generic_icrc3")]
#[ic_cdk::update]
fn record_icrc_archive_request(args: Vec<GetBlocksRequest>) -> GetBlocksResult {
    STATE.with(|state| {
        state
            .borrow_mut()
            .archive_requests
            .extend(args.iter().map(|arg| arg.as_start_and_length().unwrap()));
    });
    read_icrc_history(args)
}

#[cfg(feature = "generic_icrc3")]
#[ic_cdk::query]
fn debug_archive_requests() -> Vec<(u64, u64)> {
    STATE.with(|state| state.borrow().archive_requests.clone())
}

#[cfg(feature = "generic_icrc3")]
#[ic_cdk::update]
fn debug_set_archive_missing_index(index: Option<u64>) {
    STATE.with(|state| state.borrow_mut().archive_missing_index = index);
}

#[cfg(feature = "generic_icrc3")]
#[ic_cdk::query]
fn read_icrc_history(args: Vec<GetBlocksRequest>) -> GetBlocksResult {
    STATE.with(|state| {
        let state = state.borrow();
        let mut blocks = Vec::new();
        for request in args {
            let (start, length) = request.as_start_and_length().unwrap();
            check_archive_window(&state, start, length);
            let end = start
                .saturating_add(length.min(state.archive_reply_limit))
                .min(state.first_local);
            if !state.archive_routes.is_empty() {
                return GetBlocksResult {
                    log_length: 0u8.into(),
                    blocks: vec![],
                    archived_blocks: icrc_referrals(&state.archive_routes),
                };
            }
            blocks.extend(
                (start..end)
                    .rev()
                    .filter(|id| Some(*id) != state.archive_missing_index)
                    .map(|id| BlockWithId {
                        id: id.into(),
                        block: state.icrc_blocks[id as usize].clone(),
                    }),
            );
        }
        GetBlocksResult {
            log_length: blocks.len().into(),
            blocks,
            archived_blocks: vec![],
        }
    })
}

#[ic_cdk::update]
fn debug_set_archive_routes(routes: Vec<ArchiveRoute>) {
    STATE.with(|state| state.borrow_mut().archive_routes = routes);
}

#[ic_cdk::update]
fn debug_set_archive_window(window: (u64, u64)) {
    STATE.with(|state| state.borrow_mut().archive_window = Some(window));
}

#[ic_cdk::update]
fn debug_set_archive_error(bad_first_block_index: Option<bool>) {
    STATE.with(|state| state.borrow_mut().archive_error = bad_first_block_index);
}

#[ic_cdk::update]
fn debug_set_archive_reply_limit(limit: u64) {
    STATE.with(|state| state.borrow_mut().archive_reply_limit = limit);
}

#[ic_cdk::update]
async fn debug_copy_to_archive((archive, end): (Principal, u64)) {
    let (blocks, icrc_blocks) = STATE.with(|state| {
        let state = state.borrow();
        assert!(end <= state.blocks.len().max(state.icrc_blocks.len()) as u64);
        (
            state.blocks[..(end as usize).min(state.blocks.len())].to_vec(),
            state.icrc_blocks[..(end as usize).min(state.icrc_blocks.len())].to_vec(),
        )
    });
    Call::bounded_wait(archive, "debug_seed_archive")
        .with_args(&(blocks, icrc_blocks))
        .await
        .unwrap();
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.first_local = end;
        state.archive_canister = Some(archive);
    });
}

#[ic_cdk::update]
fn debug_seed_archive(blocks: Vec<Block>, icrc_blocks: Vec<ICRC3Value>) {
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.first_local = blocks.len().max(icrc_blocks.len()) as u64;
        state.blocks = blocks;
        state.icrc_blocks = icrc_blocks;
    });
}

#[ic_cdk::update]
fn debug_set_first_local_block(index: u64) {
    STATE.with(|s| {
        let len = s.borrow().blocks.len() as u64;
        s.borrow_mut().first_local = index.min(len);
    });
}
#[ic_cdk::update]
fn debug_suppress_archive_info(value: bool) {
    STATE.with(|s| s.borrow_mut().suppress_archive_info = value);
}
#[ic_cdk::update]
fn debug_set_empty_first_overrides(values: Vec<DebugEmptyFirstOverride>) {
    assert!(values.len() <= 16, "at most 16 empty first-index overrides");
    let mut starts = values
        .iter()
        .map(|value| value.requested_start)
        .collect::<Vec<_>>();
    starts.sort_unstable();
    starts.dedup();
    assert_eq!(starts.len(), values.len(), "override starts must be unique");
    STATE.with(|s| s.borrow_mut().empty_first_overrides = values);
}
#[ic_cdk::update]
fn debug_set_query_blocks_reject_starts(values: Vec<u64>) {
    assert!(values.len() <= 16, "at most 16 query rejection starts");
    STATE.with(|s| s.borrow_mut().query_blocks_reject_starts = values);
}
#[ic_cdk::update]
fn debug_set_balance(arg: DebugSetBalance) {
    STATE.with(|s| set_balance(&mut s.borrow_mut(), arg.account, arg.e8s));
}
#[ic_cdk::update]
fn debug_set_fee(fee: Option<u64>) {
    STATE.with(|s| {
        let mut state = s.borrow_mut();
        state.fee_unavailable = fee.is_none();
        if let Some(fee) = fee {
            state.fee_e8s = fee;
        }
    });
}
#[ic_cdk::query]
fn debug_legacy_transfer_calls() -> u64 {
    STATE.with(|s| s.borrow().legacy_transfer_calls)
}
#[ic_cdk::update]
fn debug_set_legacy_behavior(value: DebugLegacyBehavior) {
    STATE.with(|s| s.borrow_mut().legacy_behavior = value);
}
#[ic_cdk::update]
fn debug_set_surplus_legacy_behavior(value: DebugLegacyBehavior) {
    STATE.with(|s| s.borrow_mut().surplus_legacy_behavior = value);
}
#[ic_cdk::query]
fn debug_chain_length() -> u64 {
    STATE.with(|s| s.borrow().blocks.len() as u64)
}
#[ic_cdk::query]
fn debug_accepted_legacy_transfers() -> u64 {
    STATE.with(|s| s.borrow().accepted_legacy_transfers)
}

#[ic_cdk::query]
fn debug_accepted_legacy_transfers_with_memo(memo: u64) -> u64 {
    STATE.with(|s| {
        s.borrow()
            .legacy_dedup
            .iter()
            .filter(|entry| entry.arg.memo == memo)
            .count() as u64
    })
}

#[ic_cdk::query]
fn debug_accepted_legacy_destinations_with_memo(memo: u64) -> Vec<Vec<u8>> {
    STATE.with(|s| {
        s.borrow()
            .legacy_dedup
            .iter()
            .filter(|entry| entry.arg.memo == memo)
            .map(|entry| entry.arg.to.clone())
            .collect()
    })
}

ic_cdk::export_candid!();
