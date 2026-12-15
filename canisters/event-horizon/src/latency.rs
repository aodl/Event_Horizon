//! Native ICP ledger processing measurements. Only committed reader pages
//! publish samples. Funding owns submission and never requests a poll.
use candid::{CandidType, Deserialize, Principal};

use crate::{
    account::{account_identifier_bytes, principal_to_subaccount},
    cadence::PollingMode,
    clients::icp_ledger::{Block, Operation},
    config, state,
};

pub const AMOUNT_E8S: u64 = 1;
pub const MEMO: u64 = u64::from_be_bytes(*b"EHPROBE1");
const MAX_FEE_E8S: u64 = 10_000;
const HOUR_NS: u64 = 3_600_000_000_000;
const DAY_NS: u64 = 24 * HOUR_NS;
const RETAINED_DAYS: u64 = 7_305;
const ROLLING_CAPACITY: usize = 48;
const DEMO_CAPACITY: usize = 256;
const HISTORY_PAGE_LIMIT: u16 = 366;
const SCHEMA_VERSION: u16 = 1;

#[derive(Clone, Copy, CandidType, Deserialize, Debug, PartialEq, Eq)]
pub(crate) struct Pending {
    pub submitted_at_ns: u64,
    pub fee_e8s: u64,
    pub block_index: Option<u64>,
}

#[derive(Clone, Copy, CandidType, Deserialize, Debug, PartialEq, Eq)]
struct Sample {
    processed_at_ns: u64,
    latency_ns: u64,
}

#[derive(Clone, Copy, CandidType, Deserialize, Debug, PartialEq, Eq)]
pub enum SkipReason {
    FundingRecovery,
    BalanceUnavailable,
    FeeUnavailable,
    FeeOutsideBudget,
    InsufficientCycles,
    InsufficientIcp,
    ReaderStarting,
    PendingMeasurement,
}

#[derive(Clone, Copy, CandidType, Deserialize, Debug, PartialEq, Eq)]
pub enum UnmeasuredReason {
    ObservationExpired,
    LedgerRejected,
}

#[derive(Clone, Copy, CandidType, Deserialize, Debug, PartialEq, Eq)]
pub struct Skip {
    pub at_ns: u64,
    pub reason: SkipReason,
}

#[derive(Clone, Copy, CandidType, Deserialize, Debug, PartialEq, Eq)]
pub struct Unmeasured {
    pub at_ns: u64,
    pub reason: UnmeasuredReason,
}

#[derive(Clone, Copy, CandidType, Deserialize, Debug, PartialEq, Eq)]
pub struct FeeObservation {
    pub e8s: u64,
    pub observed_at_ns: u64,
}

#[derive(Clone, CandidType, Deserialize, Debug, Default, PartialEq, Eq)]
pub(crate) struct Measurements {
    pending: Option<Pending>,
    latest_attempt_ns: Option<u64>,
    latest_success_ns: Option<u64>,
    last_skip: Option<Skip>,
    last_unmeasured: Option<Unmeasured>,
    fee: Option<FeeObservation>,
    samples: Vec<Sample>,
}

#[derive(Clone, Copy, CandidType, Deserialize, Debug, PartialEq, Eq)]
pub struct DemoResult {
    pub block_index: u64,
    pub block_timestamp_ns: u64,
    pub processed_at_ns: u64,
    pub observed_delay_ns: Option<u64>,
}

#[derive(Clone, Copy, CandidType, Deserialize, Debug, PartialEq, Eq)]
pub struct Cadence {
    pub mode: PollingMode,
    pub delay_seconds: Option<u64>,
}

impl From<PollingMode> for Cadence {
    fn from(mode: PollingMode) -> Self {
        Self {
            mode,
            delay_seconds: mode.delay_seconds(),
        }
    }
}

#[derive(Clone, Copy, CandidType, Deserialize, Debug, Default, PartialEq, Eq)]
pub struct Distribution {
    pub count: u64,
    pub sum_ns: u128,
    pub minimum_ns: Option<u64>,
    pub maximum_ns: Option<u64>,
    pub mean_ns: Option<u64>,
}

impl Distribution {
    fn add(&mut self, latency: u64) {
        self.count = self.count.checked_add(1).expect("sample count overflow");
        self.sum_ns = self
            .sum_ns
            .checked_add(u128::from(latency))
            .expect("sample sum overflow");
        self.minimum_ns = Some(self.minimum_ns.map_or(latency, |value| value.min(latency)));
        self.maximum_ns = Some(self.maximum_ns.map_or(latency, |value| value.max(latency)));
        self.mean_ns =
            Some(u64::try_from(self.sum_ns / u128::from(self.count)).expect("mean fits u64"));
    }
}

#[derive(Clone, CandidType, Deserialize, Debug, PartialEq, Eq)]
pub(crate) struct Day {
    pub distribution: Distribution,
    pub cadence: Cadence,
    pub skipped: u64,
    pub unmeasured: u64,
    pub schema_version: u16,
}

impl Day {
    pub(crate) fn new(mode: PollingMode) -> Self {
        Self {
            distribution: Distribution::default(),
            cadence: mode.into(),
            skipped: 0,
            unmeasured: 0,
            schema_version: SCHEMA_VERSION,
        }
    }
}

#[derive(CandidType)]
pub struct HistoryDay {
    utc_day: u64,
    partial: bool,
    measurement: Day,
}

#[derive(CandidType)]
pub enum Scope {
    CanonicalIcp,
    IcpAdmission,
}

#[derive(CandidType)]
pub struct Summary {
    scope: Scope,
    default_account: String,
    rolling: Distribution,
    latest_success_ns: Option<u64>,
    latest_attempt_ns: Option<u64>,
    pending: bool,
    last_skip: Option<Skip>,
    last_unmeasured: Option<Unmeasured>,
    fee: Option<FeeObservation>,
    cadence: Cadence,
}

fn window(samples: &[Sample], now: u64) -> Distribution {
    let mut distribution = Distribution::default();
    for sample in samples.iter().filter(|s| {
        now.checked_sub(s.processed_at_ns)
            .is_some_and(|elapsed| elapsed < DAY_NS)
    }) {
        distribution.add(sample.latency_ns);
    }
    distribution
}

pub fn summary(now: u64) -> Summary {
    let runtime = config::runtime();
    let measurements = state::read_measurements();
    Summary {
        scope: if runtime.icp_ledger == runtime.observed_ledger {
            Scope::CanonicalIcp
        } else {
            Scope::IcpAdmission
        },
        default_account: hex::encode(crate::account::account_identifier_bytes(
            ic_cdk::api::canister_self(),
            [0; 32],
        )),
        rolling: window(&measurements.samples, now),
        latest_success_ns: measurements.latest_success_ns,
        latest_attempt_ns: measurements.latest_attempt_ns,
        pending: measurements.pending.is_some(),
        last_skip: measurements.last_skip,
        last_unmeasured: measurements.last_unmeasured,
        fee: measurements.fee,
        cadence: state::read_metadata().polling_mode.into(),
    }
}

fn retained_start(day: u64) -> u64 {
    day.saturating_sub(RETAINED_DAYS - 1)
}

pub fn history(now: u64, start_day: u64, limit: u16) -> Vec<HistoryDay> {
    let today = now / DAY_NS;
    let first = start_day.max(retained_start(today));
    if first > today {
        return vec![];
    }
    state::measurement_history(first..=today, usize::from(limit.min(HISTORY_PAGE_LIMIT)))
        .into_iter()
        .map(|(utc_day, measurement)| HistoryDay {
            utc_day,
            partial: utc_day == today,
            measurement,
        })
        .collect()
}

fn update_day(now: u64, update: impl FnOnce(&mut Day)) {
    let mode = state::read_metadata().polling_mode;
    state::update_measurement_day(now / DAY_NS, mode, |day| {
        day.cadence = mode.into();
        update(day);
    });
}

fn unmeasured(measurements: &mut Measurements, now: u64, reason: UnmeasuredReason) {
    measurements.pending = None;
    measurements.last_unmeasured = Some(Unmeasured { at_ns: now, reason });
    update_day(now, |day| day.unmeasured = day.unmeasured.saturating_add(1));
}

pub(crate) fn maintain(now: u64) {
    let mut measurements = state::read_measurements();
    let count = measurements.samples.len();
    measurements
        .samples
        .retain(|s| now.saturating_sub(s.processed_at_ns) < DAY_NS);
    let expired = measurements
        .pending
        .is_some_and(|p| now.saturating_sub(p.submitted_at_ns) >= DAY_NS);
    if expired {
        unmeasured(&mut measurements, now, UnmeasuredReason::ObservationExpired);
    }
    if expired || count != measurements.samples.len() {
        state::write_measurements(measurements);
    }
    state::prune_measurement_days(retained_start(now / DAY_NS));
    update_day(now, |_| {});
}

pub(crate) fn note_skip(now: u64, reason: SkipReason) {
    let mut measurements = state::read_measurements();
    if measurements
        .last_skip
        .is_some_and(|prior| prior.at_ns / HOUR_NS == now / HOUR_NS)
    {
        return;
    }
    measurements.last_skip = Some(Skip { at_ns: now, reason });
    state::write_measurements(measurements);
    update_day(now, |day| day.skipped = day.skipped.saturating_add(1));
}

pub(crate) fn note_fee(now: u64, fee: u64) {
    let mut measurements = state::read_measurements();
    measurements.fee = Some(FeeObservation {
        e8s: fee,
        observed_at_ns: now,
    });
    state::write_measurements(measurements);
}

pub(crate) fn fee_float(fee: u64) -> Option<u64> {
    if fee == 0 || fee > MAX_FEE_E8S {
        return None;
    }
    fee.checked_mul(7 * 24)?.checked_add(AMOUNT_E8S)
}

/// The stable identity includes the submitted timestamp, fee and optional block.
/// The default account, memo and amount are immutable, including across upgrades.
pub(crate) fn begin(now: u64, fee_e8s: u64) -> Option<Pending> {
    let mut measurements = state::read_measurements();
    if measurements
        .latest_attempt_ns
        .is_some_and(|t| t / HOUR_NS >= now / HOUR_NS)
    {
        return None;
    }
    if measurements.pending.is_some() {
        note_skip(now, SkipReason::PendingMeasurement);
        return None;
    }
    let pending = Pending {
        submitted_at_ns: now,
        fee_e8s,
        block_index: None,
    };
    measurements.pending = Some(pending);
    measurements.latest_attempt_ns = Some(now);
    state::write_measurements(measurements);
    Some(pending)
}

pub(crate) fn pending_fee_hold() -> u64 {
    state::read_measurements()
        .pending
        .filter(|p| p.block_index.is_none())
        .map_or(0, |p| p.fee_e8s)
}

pub(crate) enum Reply {
    Confirmed(u64),
    Rejected,
    Uncertain,
}

pub(crate) fn record_reply(pending: Pending, reply: Reply, now: u64) {
    let mut measurements = state::read_measurements();
    if measurements.pending != Some(pending) {
        return;
    }
    match reply {
        Reply::Confirmed(block_index) => {
            measurements.pending = Some(Pending {
                block_index: Some(block_index),
                ..pending
            });
        }
        Reply::Rejected => unmeasured(&mut measurements, now, UnmeasuredReason::LedgerRejected),
        Reply::Uncertain => return,
    }
    state::write_measurements(measurements);
}

// This function runs in the same message as page publication and cursor
// advancement. Any trap rolls back all of those writes together.
pub(crate) fn commit_page(
    start: u64,
    blocks: &[Block],
    own: &[u8; 32],
    faucet: &[u8; 32],
    receiver: Principal,
    cmc: Principal,
    commit_time: impl Fn() -> u64,
) {
    let mut demos = None;
    let mut refunds = None;
    let mut timestamp_at_commit = None;
    for (id, block) in (start..).zip(blocks) {
        let Some(Operation::Transfer {
            from,
            to,
            amount,
            fee,
            spender: None,
        }) = &block.transaction.operation
        else {
            continue;
        };
        if to != own || amount.e8s == 0 {
            continue;
        }
        if from == own {
            if amount.e8s == AMOUNT_E8S
                && block.transaction.memo == MEMO
                && block.transaction.icrc1_memo.is_none()
            {
                let mut measurements = state::read_measurements();
                if let Some(pending) = measurements.pending {
                    if pending.fee_e8s != fee.e8s
                        || pending.submitted_at_ns
                            != block.transaction.created_at_time.timestamp_nanos
                        || pending.block_index.is_some_and(|confirmed| confirmed != id)
                    {
                        continue;
                    }
                    let now = *timestamp_at_commit.get_or_insert_with(&commit_time);
                    let Some(latency_ns) = now.checked_sub(pending.submitted_at_ns) else {
                        continue;
                    };
                    if latency_ns >= DAY_NS {
                        unmeasured(&mut measurements, now, UnmeasuredReason::ObservationExpired);
                    } else {
                        crate::diagnostics::probe(
                            id,
                            block.timestamp.timestamp_nanos,
                            Some(pending.submitted_at_ns),
                            now,
                        );
                        measurements.pending = None;
                        measurements.latest_success_ns = Some(now);
                        measurements
                            .samples
                            .retain(|s| now.saturating_sub(s.processed_at_ns) < DAY_NS);
                        measurements.samples.push(Sample {
                            processed_at_ns: now,
                            latency_ns,
                        });
                        let excess = measurements.samples.len().saturating_sub(ROLLING_CAPACITY);
                        measurements.samples.drain(..excess);
                        update_day(now, |day| day.distribution.add(latency_ns));
                    }
                    state::write_measurements(measurements);
                }
            }
        } else if from.len() == 32 && from != faucet {
            let (cmc_default, cmc_top_up) = refunds.get_or_insert_with(|| {
                (
                    account_identifier_bytes(cmc, [0; 32]),
                    account_identifier_bytes(cmc, principal_to_subaccount(receiver)),
                )
            });
            if from.as_slice() == cmc_default.as_slice() || from.as_slice() == cmc_top_up.as_slice()
            {
                continue;
            }
            let now = *timestamp_at_commit.get_or_insert_with(&commit_time);
            let timestamp = block.timestamp.timestamp_nanos;
            crate::diagnostics::probe(id, timestamp, None, now);
            let recent = demos.get_or_insert_with(std::collections::VecDeque::new);
            recent.push_back(DemoResult {
                block_index: id,
                block_timestamp_ns: timestamp,
                processed_at_ns: now,
                observed_delay_ns: now.checked_sub(timestamp),
            });
            if recent.len() > DEMO_CAPACITY {
                recent.pop_front();
            }
        }
    }
    if let Some(demos) = demos {
        let mut recent = state::read_demo_results();
        recent.extend(demos);
        let excess = recent.len().saturating_sub(DEMO_CAPACITY);
        recent.drain(..excess);
        state::write_demo_results(recent);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clients::icp_ledger::{TimeStamp, Tokens, Transaction};

    fn block(from: [u8; 32], timestamp: u64, created: u64, memo: u64, fee: u64) -> Block {
        Block {
            parent_hash: None,
            transaction: Transaction {
                memo,
                icrc1_memo: None,
                operation: Some(Operation::Transfer {
                    from: from.to_vec(),
                    to: [1; 32].to_vec(),
                    amount: Tokens { e8s: AMOUNT_E8S },
                    fee: Tokens { e8s: fee },
                    spender: None,
                }),
                created_at_time: TimeStamp {
                    timestamp_nanos: created,
                },
            },
            timestamp: TimeStamp {
                timestamp_nanos: timestamp,
            },
        }
    }

    fn commit(index: u64, blocks: &[Block], now: u64) {
        commit_page(
            index,
            blocks,
            &[1; 32],
            &[2; 32],
            Principal::anonymous(),
            Principal::management_canister(),
            || now,
        );
    }

    #[test]
    fn rolling_window_is_open_on_the_left_and_excludes_future_receipts() {
        let now = 3 * DAY_NS;
        let samples = [
            Sample {
                processed_at_ns: now - DAY_NS,
                latency_ns: 1,
            },
            Sample {
                processed_at_ns: now - DAY_NS + 1,
                latency_ns: 2,
            },
            Sample {
                processed_at_ns: now,
                latency_ns: 7,
            },
            Sample {
                processed_at_ns: now + 1,
                latency_ns: 99,
            },
        ];
        assert_eq!(window(&[], now), Distribution::default());
        let interval = window(&samples, now);
        assert_eq!((interval.count, interval.sum_ns), (2, 9));
        assert_eq!(
            (interval.minimum_ns, interval.mean_ns, interval.maximum_ns),
            (Some(2), Some(4), Some(7))
        );
        let expired_low = window(&samples[..3], now + 1);
        assert_eq!((expired_low.count, expired_low.minimum_ns), (1, Some(7)));
        assert_eq!(window(&samples[..3], now + DAY_NS), Distribution::default());
        let mut wide = Distribution::default();
        wide.add(u64::MAX);
        wide.add(u64::MAX);
        assert_eq!(wide.sum_ns, 2 * u128::from(u64::MAX));
        assert_eq!(wide.mean_ns, Some(u64::MAX));
    }

    #[test]
    fn committed_identity_wins_the_reply_race_and_aggregates_on_the_next_day() {
        let submitted = 100 * DAY_NS - 1;
        let processed = submitted + 17;
        let pending = begin(submitted, 10_000).unwrap();
        assert!(begin(submitted + 1, 10_000).is_none());
        assert_eq!(pending_fee_hold(), 10_000);
        commit(
            9,
            &[block([1; 32], submitted, submitted, MEMO, 9_999)],
            processed,
        );
        assert_eq!(state::read_measurements().pending, Some(pending));
        commit(
            10,
            &[block([3; 32], submitted, submitted, MEMO, 10_000)],
            processed,
        );
        assert_eq!(state::read_measurements().pending, Some(pending));
        assert!(state::demo_result(10).is_some());
        let exact = block([1; 32], submitted, submitted, MEMO, 10_000);
        commit(11, std::slice::from_ref(&exact), processed);
        record_reply(pending, Reply::Confirmed(11), processed);
        commit(11, &[exact], processed);
        let after = state::read_measurements();
        assert!(after.pending.is_none());
        assert_eq!(after.latest_attempt_ns, Some(submitted));
        assert_eq!(window(&after.samples, processed).count, 1);
        let rows = history(processed, 0, 1);
        assert_eq!(rows[0].utc_day, 100);
        assert!(rows[0].partial);
        assert_eq!(rows[0].measurement.distribution.sum_ns, 17);
    }

    #[test]
    fn confirmed_index_and_observation_expiry_are_distinct_from_success() {
        let now = 100 * DAY_NS;
        let pending = begin(now, 1).unwrap();
        record_reply(pending, Reply::Confirmed(10), now + 1);
        assert_eq!(pending_fee_hold(), 0);
        let exact = block([1; 32], now, now, MEMO, 1);
        commit(11, std::slice::from_ref(&exact), now + 10);
        assert!(state::read_measurements().pending.is_some());
        maintain(now + DAY_NS);
        commit(10, &[exact], now + DAY_NS + 1);
        let after = state::read_measurements();
        assert!(after.samples.is_empty());
        assert!(after.pending.is_none());
        assert_eq!(
            after.last_unmeasured.unwrap().reason,
            UnmeasuredReason::ObservationExpired
        );
        assert_eq!(history(now + DAY_NS, 0, 1)[0].measurement.unmeasured, 1);
        assert!(begin(now + DAY_NS, 1).is_some());
    }

    #[test]
    fn demo_collection_evicts_oldest_and_preserves_unavailable_delay() {
        let mut blocks = vec![block([2; 32], 21, 1, 0, 1)];
        blocks.extend((0..300).map(|_| block([3; 32], 21, 1, MEMO, 1)));
        commit(100, &blocks, 20);
        assert!(state::demo_result(100).is_none());
        assert!(state::demo_result(144).is_none());
        assert_eq!(state::read_demo_results().len(), 256);
        let newest = state::demo_result(400).unwrap();
        assert_eq!(newest.block_timestamp_ns, 21);
        assert_eq!(newest.processed_at_ns, 20);
        assert_eq!(newest.observed_delay_ns, None);
        assert!(
            candid::encode_one(state::read_demo_results())
                .unwrap()
                .len()
                <= 12288
        );
    }

    #[test]
    fn history_filters_and_prunes_by_utc_day_with_a_strict_page_bound() {
        // Day numbers well beyond the signed 32-bit Unix timestamp boundary.
        let today = 30_000;
        let first = retained_start(today);
        assert_eq!(today - first + 1, 7_305);
        for day in first - 2..=today {
            state::update_measurement_day(day, PollingMode::Fast, |_| {});
        }
        let rows = history(today * DAY_NS, 0, u16::MAX);
        assert_eq!(rows.len(), 366);
        assert_eq!(rows[0].utc_day, first);
        assert_eq!(rows.last().unwrap().utc_day, first + 365);
        assert!(rows.iter().all(|row| !row.partial));
        assert!(history(today * DAY_NS, today + 1, 1).is_empty());
        assert!(history(today * DAY_NS, 0, 0).is_empty());
        maintain(today * DAY_NS);
        assert!(state::measurement_history(0..=first - 1, 2).is_empty());
        assert_eq!(
            state::measurement_history(first..=today, usize::MAX).len(),
            RETAINED_DAYS as usize
        );
        assert!(history(today * DAY_NS, today, 1)[0].partial);
    }

    #[test]
    fn leap_day_has_its_own_utc_aggregate() {
        let before_leap_day = 1_709_078_400 * 1_000_000_000;
        for day in 0..3 {
            maintain(before_leap_day + day * DAY_NS);
        }
        let rows = history(before_leap_day + 2 * DAY_NS, 0, 3);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1].utc_day, rows[0].utc_day + 1);
        assert_eq!(rows[2].utc_day, rows[1].utc_day + 1);
        assert!(rows[2].partial);
        assert!(rows[..2].iter().all(|row| !row.partial));
    }

    #[test]
    fn float_budget_and_bounded_sample_encoding() {
        assert_eq!(fee_float(10_000), Some(1_680_001));
        assert_eq!(fee_float(1), Some(169));
        for fee in [0, 10_001, u64::MAX] {
            assert_eq!(fee_float(fee), None);
        }
        let state = Measurements {
            latest_success_ns: Some(u64::MAX),
            latest_attempt_ns: Some(u64::MAX),
            pending: Some(Pending {
                submitted_at_ns: u64::MAX,
                fee_e8s: u64::MAX,
                block_index: Some(u64::MAX),
            }),
            samples: vec![
                Sample {
                    processed_at_ns: u64::MAX,
                    latency_ns: u64::MAX
                };
                ROLLING_CAPACITY
            ],
            ..Measurements::default()
        };
        assert!(candid::encode_one(state).unwrap().len() <= 2048);
    }
}
