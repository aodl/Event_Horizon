use std::{
    cell::{Cell, RefCell},
    time::Duration,
};

use crate::{
    cadence::{next_mode, PollingMode},
    config, diagnostics, funding, logging, polling, pricing, recovery, scratch, state,
};

pub const INTERNAL_POLL_METHOD: &str = "<event horizon internal> supervised_poll";
pub const INTERNAL_YIELD_METHOD: &str = "<event horizon internal> poll_yield";

#[ic_cdk::update(name = "<event horizon internal> poll_yield", hidden = true)]
fn poll_yield(generation: u64) {
    if ic_cdk::api::msg_caller() != ic_cdk::api::canister_self() || !recovery::active(generation) {
        ic_cdk::trap("unauthorised or stale poll continuation");
    }
}

pub(crate) async fn yield_reader(generation: u64) -> Result<(), String> {
    if !recovery::active(generation) {
        return Err("stale reader generation".into());
    }
    let call =
        ic_cdk::call::Call::bounded_wait(ic_cdk::api::canister_self(), INTERNAL_YIELD_METHOD)
            .with_arg(generation);
    if !config::NANO_TRIAL
        && ic_cdk::api::canister_liquid_cycle_balance()
            < config::RESERVE_PROTECTION_CYCLES.saturating_add(call.get_cost())
    {
        return Err("reserve protection before poll continuation".into());
    }
    recovery::touch(generation);
    diagnostics::continuation(generation, false);
    call.await
        .map_err(|error| format!("poll continuation: {error}"))?;
    if !recovery::active(generation) {
        return Err("stale reader generation".into());
    }
    diagnostics::continuation(generation, true);
    Ok(())
}

thread_local! {
    static POLL_TIMER: RefCell<Option<(ic_cdk_timers::TimerId, u64)>> = const { RefCell::new(None) };
    static FUNDING_TIMER: RefCell<Option<ic_cdk_timers::TimerId>> = const { RefCell::new(None) };
    static PRICING_TIMER: RefCell<Option<ic_cdk_timers::TimerId>> = const { RefCell::new(None) };
    static ADMISSION_PENDING: Cell<bool> = const { Cell::new(false) };
    static POLL_WAKE_PENDING: Cell<bool> = const { Cell::new(false) };
    static LAST_ADMISSION_START: Cell<Option<u64>> = const { Cell::new(None) };
    static POLL_RUNNING: Cell<bool> = const { Cell::new(false) };
    static POLL_TOKEN: Cell<u64> = const { Cell::new(0) };
    static FUNDING_RUNNING: Cell<bool> = const { Cell::new(false) };
    static PRICING_RUNNING: Cell<bool> = const { Cell::new(false) };
    #[cfg(feature = "debug_api")]
    static DEBUG_POLL_CONTEXT: Cell<u64> = const { Cell::new(0) };
    #[cfg(feature = "debug_api")]
    static DEBUG_POST_AWAIT_TRAPS: Cell<u8> = const { Cell::new(0) };
    #[cfg(feature = "debug_api")]
    static DEBUG_TRAP_POLL_REJECTION: Cell<bool> = const { Cell::new(false) };
    #[cfg(feature = "debug_api")]
    static DEBUG_LIQUID_CYCLES_OVERRIDE: Cell<Option<u128>> = const { Cell::new(None) };
    #[cfg(feature = "debug_api")]
    static DEBUG_OVERLAP: Cell<u8> = const { Cell::new(0) };
    #[cfg(feature = "debug_api")]
    static DEBUG_POLL_STARTS: Cell<u64> = const { Cell::new(0) };
    #[cfg(feature = "debug_api")]
    static DEBUG_FUNDING_STARTS: Cell<u64> = const { Cell::new(0) };
    #[cfg(feature = "debug_api")]
    static DEBUG_PRICING_STARTS: Cell<u64> = const { Cell::new(0) };
    #[cfg(feature = "debug_api")]
    static DEBUG_POLL_BUSY: Cell<u64> = const { Cell::new(0) };
    #[cfg(feature = "debug_api")]
    static DEBUG_EXHAUST_CLEANUP_UNTIL: Cell<u64> = const { Cell::new(0) };
    #[cfg(feature = "debug_api")]
    static DEBUG_FUNDING_BUSY: Cell<u64> = const { Cell::new(0) };
    #[cfg(feature = "debug_api")]
    static DEBUG_PRICING_BUSY: Cell<u64> = const { Cell::new(0) };
}

#[derive(Clone, Copy)]
enum Lane {
    Poll,
    Funding,
    Pricing,
}

impl Lane {
    fn try_acquire(self) -> Option<LaneGuard> {
        let acquired = match self {
            Self::Poll => POLL_RUNNING.with(|flag| {
                if flag.get() {
                    false
                } else {
                    flag.set(true);
                    true
                }
            }),
            Self::Funding => FUNDING_RUNNING.with(|flag| {
                if flag.get() {
                    false
                } else {
                    flag.set(true);
                    true
                }
            }),
            Self::Pricing => PRICING_RUNNING.with(|flag| {
                if flag.get() {
                    false
                } else {
                    flag.set(true);
                    true
                }
            }),
        };
        // Construct the armed guard only after acquisition; a rejected contender
        // must not drop a guard that releases another worker's lane.
        if acquired {
            let owner = if matches!(self, Self::Poll) {
                POLL_TOKEN.with(|token| {
                    let next = token.get().wrapping_add(1).max(1);
                    token.set(next);
                    next
                })
            } else {
                0
            };
            Some(LaneGuard {
                lane: self,
                armed: true,
                owner,
            })
        } else {
            None
        }
    }

    fn clear_running(self, owner: u64) -> bool {
        match self {
            Self::Poll if POLL_TOKEN.get() == owner => POLL_RUNNING.set(false),
            Self::Poll => return false,
            Self::Funding => FUNDING_RUNNING.set(false),
            Self::Pricing => PRICING_RUNNING.set(false),
        }
        true
    }

    fn has_timer(self) -> bool {
        match self {
            Self::Poll => POLL_TIMER.with_borrow(|slot| slot.is_some()),
            Self::Funding => FUNDING_TIMER.with_borrow(|slot| slot.is_some()),
            Self::Pricing => PRICING_TIMER.with_borrow(|slot| slot.is_some()),
        }
    }

    fn schedule_recovery(self) {
        let delay = Duration::from_secs(config::RESERVE_RECHECK_SECONDS);
        match self {
            Self::Poll => schedule_poll(delay),
            Self::Funding => schedule_funding(delay),
            Self::Pricing => schedule_pricing(delay),
        }
    }

    #[cfg(feature = "debug_api")]
    const fn debug_bit(self) -> u8 {
        match self {
            Self::Poll => 1,
            Self::Funding => 2,
            Self::Pricing => 4,
        }
    }
}

/// Owns one scheduler lane until its worker has completed and a replacement timer is safe.
///
/// The pinned CDK cancels and drops a protected async task when a continuation traps. The
/// destructor therefore performs only synchronous heap cleanup: release this lane and restore
/// one delayed attempt if no legitimate replacement timer already exists.
struct LaneGuard {
    lane: Lane,
    armed: bool,
    owner: u64,
}

impl LaneGuard {
    fn owns(&self) -> bool {
        !matches!(self.lane, Lane::Poll) || POLL_TOKEN.get() == self.owner
    }

    fn finish(mut self) {
        self.lane.clear_running(self.owner);
        self.armed = false;
    }
}

impl Drop for LaneGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if !self.owns() {
            return;
        }
        if matches!(self.lane, Lane::Poll) {
            POLL_WAKE_PENDING.with(|pending| pending.set(false));
        }
        self.lane.clear_running(self.owner);
        if !self.lane.has_timer() {
            self.lane.schedule_recovery();
        }
    }
}

#[cfg(feature = "debug_api")]
fn take_debug_post_await_trap(lane: Lane) -> bool {
    DEBUG_POST_AWAIT_TRAPS.with(|faults| {
        let value = faults.get();
        let bit = lane.debug_bit();
        let armed = value & bit != 0;
        if armed {
            // Consume before the awaited boundary. A trap in the continuation must not
            // roll this back and turn a one-shot fault into a permanent fault.
            faults.set(value & !bit);
        }
        armed
    })
}

#[cfg(not(feature = "debug_api"))]
const fn take_debug_post_await_trap(_lane: Lane) -> bool {
    false
}

fn maybe_debug_trap_after_await(armed: bool, lane: &str) {
    #[cfg(feature = "debug_api")]
    if armed {
        ic_cdk::trap(format!("forced {lane} scheduler trap after await"));
    }
    #[cfg(not(feature = "debug_api"))]
    let _ = (armed, lane);
}

#[cfg(feature = "debug_api")]
fn debug_note_start(lane: Lane) {
    let counter = match lane {
        Lane::Poll => &DEBUG_POLL_STARTS,
        Lane::Funding => &DEBUG_FUNDING_STARTS,
        Lane::Pricing => &DEBUG_PRICING_STARTS,
    };
    counter.with(|value| value.set(value.get().saturating_add(1)));
}

#[cfg(not(feature = "debug_api"))]
const fn debug_note_start(_lane: Lane) {}

#[cfg(feature = "debug_api")]
fn debug_note_busy(lane: Lane) {
    let counter = match lane {
        Lane::Poll => &DEBUG_POLL_BUSY,
        Lane::Funding => &DEBUG_FUNDING_BUSY,
        Lane::Pricing => &DEBUG_PRICING_BUSY,
    };
    counter.with(|value| value.set(value.get().saturating_add(1)));
}

#[cfg(not(feature = "debug_api"))]
const fn debug_note_busy(_lane: Lane) {}

#[cfg(feature = "debug_api")]
fn take_debug_overlap(lane: Lane) -> bool {
    DEBUG_OVERLAP.with(|overlap| {
        let value = overlap.get();
        let bit = lane.debug_bit();
        let armed = value & bit != 0;
        if armed {
            overlap.set(value & !bit);
        }
        armed
    })
}

#[cfg(not(feature = "debug_api"))]
const fn take_debug_overlap(_lane: Lane) -> bool {
    false
}

async fn maybe_debug_exercise_overlap(lane: Lane) {
    if take_debug_overlap(lane) {
        #[cfg(feature = "debug_api")]
        ic_cdk::call::Call::unbounded_wait(ic_cdk::api::canister_self(), "debug_scheduler_overlap")
            .with_arg(match lane {
                Lane::Poll => "poll",
                Lane::Funding => "funding",
                Lane::Pricing => "pricing",
            })
            .await
            .unwrap_or_else(|error| ic_cdk::trap(format!("scheduler barrier failed: {error:?}")));
    }
}

async fn run_pricing_timer() {
    PRICING_TIMER.with_borrow_mut(|slot| {
        slot.take();
    });
    audit_poll_supervisor();
    let Some(guard) = Lane::Pricing.try_acquire() else {
        debug_note_busy(Lane::Pricing);
        schedule_pricing(Duration::from_secs(1));
        return;
    };
    debug_note_start(Lane::Pricing);
    maybe_debug_exercise_overlap(Lane::Pricing).await;
    let trap_after_await = take_debug_post_await_trap(Lane::Pricing);
    pricing::run_maintenance().await;
    maybe_debug_trap_after_await(trap_after_await, "pricing");
    let now = ic_cdk::api::time() / 1_000_000_000;
    schedule_pricing(Duration::from_secs(pricing::seconds_until_next_event(now)));
    guard.finish();
}

fn schedule_pricing(delay: Duration) {
    let timer_id = ic_cdk_timers::set_timer(delay, run_pricing_timer());
    PRICING_TIMER.with_borrow_mut(|slot| {
        if let Some(previous) = slot.replace(timer_id) {
            ic_cdk_timers::clear_timer(previous);
        }
    });
}

const ADMISSION_MIN_NS: u64 = 60_000_000_000;
const ADMISSION_FALLBACK_NS: u64 = 300_000_000_000;

fn pending_admission_at() -> Option<u64> {
    ADMISSION_PENDING.with(Cell::get).then(|| {
        LAST_ADMISSION_START
            .with(Cell::get)
            .map_or(0, |last| last.saturating_add(ADMISSION_MIN_NS))
    })
}

pub fn request_admission() {
    if ADMISSION_PENDING.with(|pending| pending.replace(true)) || POLL_RUNNING.with(Cell::get) {
        return;
    }
    // Only advance an armed timer. Debug manual polling leaves this slot empty.
    let now = ic_cdk::api::time();
    let due = pending_admission_at().unwrap_or(now).max(now);
    if POLL_TIMER.with_borrow(|slot| slot.is_some_and(|(_, at)| due < at))
        && next_mode(state::read_metadata().polling_mode, liquid_cycles())
            != PollingMode::ReserveProtection
    {
        schedule_poll(Duration::from_nanos(due - now));
    }
}

pub fn request_external_poll() {
    if next_mode(state::read_metadata().polling_mode, liquid_cycles())
        == PollingMode::ReserveProtection
    {
        return;
    }
    if !POLL_WAKE_PENDING.with(|pending| pending.replace(true)) && !POLL_RUNNING.with(Cell::get) {
        schedule_poll(Duration::ZERO);
    }
}

/// Consume only the work known before the reader's first await. Pokes during a
/// scan set a fresh pending bit. Failure or cancellation restores the old work.
pub struct AdmissionAttempt {
    unfinished: bool,
    generation: u64,
}

impl AdmissionAttempt {
    pub fn begin(generation: u64) -> Option<Self> {
        if !recovery::active(generation) {
            return None;
        }
        let now = ic_cdk::api::time();
        let pending = ADMISSION_PENDING.with(Cell::get);
        if LAST_ADMISSION_START.with(Cell::get).is_some_and(|last| {
            now.saturating_sub(last)
                < if pending {
                    ADMISSION_MIN_NS
                } else {
                    ADMISSION_FALLBACK_NS
                }
        }) {
            return None;
        }
        ADMISSION_PENDING.with(|flag| flag.set(false));
        LAST_ADMISSION_START.with(|start| start.set(Some(now)));
        Some(Self {
            unfinished: true,
            generation,
        })
    }

    pub fn finish(mut self) {
        self.unfinished = false;
    }
}

impl Drop for AdmissionAttempt {
    fn drop(&mut self) {
        if self.unfinished && recovery::active(self.generation) {
            ADMISSION_PENDING.with(|flag| flag.set(true));
        }
    }
}

// The existing timer owns the guard. A child method trap, including a
// failure during its cleanup, cannot roll back the parent's committed guard.
#[ic_cdk::update(name = "<event horizon internal> supervised_poll", hidden = true)]
async fn supervised_poll(generation: u64) {
    if ic_cdk::api::msg_caller() != ic_cdk::api::canister_self() {
        ic_cdk::trap("internal poll requires the canister caller");
    }
    if !recovery::active(generation) {
        ic_cdk::trap("stale internal poll generation");
    }
    diagnostics::start(generation);
    polling::run_poll(generation).await;
    if recovery::active(generation) {
        recovery::complete(generation, !scratch::is_empty());
        diagnostics::finish(generation, diagnostics::Outcome::Finished);
    }
}

async fn run_poll_timer() {
    let due = POLL_TIMER.with_borrow_mut(|slot| slot.take().map(|(_, due)| due));
    // An earlier parent callback may have trapped after its child failed.
    // Its guard can release the heap lane while the durable generation remains
    // active. This timer must audit that generation, not start a contender.
    if recovery::read().active && !POLL_RUNNING.get() {
        audit_poll_supervisor();
        return;
    }
    let Some(guard) = Lane::Poll.try_acquire() else {
        debug_note_busy(Lane::Poll);
        audit_poll_supervisor();
        return;
    };
    // Consume only wakes received before acquiring the lane. A wake that
    // arrives across an await belongs to the next scan.
    POLL_WAKE_PENDING.with(|pending| pending.set(false));
    if refresh_polling_mode() == PollingMode::ReserveProtection {
        POLL_WAKE_PENDING.with(|pending| pending.set(false));
        schedule_poll(Duration::from_secs(config::RESERVE_RECHECK_SECONDS));
        guard.finish();
        return;
    }
    if recovery::read().cleaning {
        // Deleting one value is the minimum durable cleanup unit. A large Nat
        // must never be combined with seven peers solely because an item-count
        // batch was full. Finish small scratch sets in this timer execution.
        let mut done = false;
        while ic_cdk::api::performance_counter(0) < 2_000_000_000 {
            done = scratch::clear_batch(1);
            if done {
                break;
            }
        }
        #[cfg(feature = "debug_api")]
        if DEBUG_EXHAUST_CLEANUP_UNTIL.get() > ic_cdk::api::time() {
            loop {
                std::hint::black_box(ic_cdk::api::performance_counter(0));
            }
        }
        if done {
            recovery::finish_cleaning();
        } else {
            schedule_poll(Duration::ZERO);
            guard.finish();
            return;
        }
    }
    let now = ic_cdk::api::time();
    if recovery::read().retry_at > now {
        schedule_poll(Duration::from_nanos(recovery::read().retry_at - now));
        guard.finish();
        return;
    }
    let Some(generation) = recovery::begin(now) else {
        schedule_poll(Duration::from_secs(config::RESERVE_RECHECK_SECONDS));
        guard.finish();
        return;
    };
    debug_note_start(Lane::Poll);
    maybe_debug_exercise_overlap(Lane::Poll).await;
    // The same existing poll timer also supervises the suspended parent. A
    // stalled child is retired by generation before any replacement can run.
    schedule_poll(Duration::from_secs(config::RESERVE_RECHECK_SECONDS));
    let trap_after_await = take_debug_post_await_trap(Lane::Poll);
    // Guaranteed reply to a self-call: the owner never starts another scan
    // while a delayed child can still publish an older continuation.
    let call =
        ic_cdk::call::Call::unbounded_wait(ic_cdk::api::canister_self(), INTERNAL_POLL_METHOD)
            .with_arg(generation);
    if !config::NANO_TRIAL
        && liquid_cycles() < config::RESERVE_PROTECTION_CYCLES.saturating_add(call.get_cost())
    {
        recovery::complete(generation, false);
        schedule_poll(Duration::from_secs(config::RESERVE_RECHECK_SECONDS));
        guard.finish();
        return;
    }
    diagnostics::dispatch(generation, due, now);
    let result = call.await;
    if !guard.owns() {
        return;
    }
    if let Err(error) = result {
        #[cfg(feature = "debug_api")]
        if DEBUG_TRAP_POLL_REJECTION.get() {
            ic_cdk::trap("debug trap in supervising poll rejection callback");
        }
        diagnostics::finish(generation, diagnostics::Outcome::Interrupted);
        ic_cdk::println!("POLL_EXECUTION_INTERRUPTED {error}");
        if let Some((attempt, limit)) = recovery::interrupt(generation, ic_cdk::api::time()) {
            ic_cdk::println!(
                "READER_ATTEMPT_INTERRUPTED stream={:?} cursor={} attempted={} retry_limit={limit}",
                attempt.reader,
                attempt.cursor,
                attempt.length
            );
        }
        POLL_WAKE_PENDING.set(false);
        let delay = Duration::from_secs(config::RESERVE_RECHECK_SECONDS);
        schedule_poll(delay);
        guard.finish();
        return;
    }
    maybe_debug_trap_after_await(trap_after_await, "poll");
    schedule_next_poll(refresh_polling_mode());
    guard.finish();
}

fn audit_poll_supervisor() {
    let now = ic_cdk::api::time();
    let state = recovery::read();
    let deadline = state
        .last_progress_ns
        .saturating_add(config::RESERVE_RECHECK_SECONDS * 1_000_000_000);
    // Durable ownership survives a trapping parent callback even if its
    // LaneGuard releases the heap flag. Never infer an idle reader from the
    // transient flag alone.
    if state.active {
        if now < deadline {
            schedule_poll(Duration::from_nanos(deadline - now));
            return;
        }
        ic_cdk::println!("POLL_SUPERVISOR_STALLED generation={}", state.generation);
        let _ = recovery::interrupt(state.generation, now);
        diagnostics::finish(state.generation, diagnostics::Outcome::Stalled);
    }
    if !POLL_RUNNING.get() && !state.active {
        // A timer callback can trap before replacing its own slot. Its heap
        // write rolls back, while the platform has already consumed the timer.
        // Independent funding/pricing activity must replace that stale slot.
        let stale = POLL_TIMER.with_borrow(|slot| slot.is_none_or(|(_, due)| due <= now));
        if stale {
            POLL_TIMER.with_borrow_mut(|slot| {
                if let Some((id, _)) = slot.take() {
                    ic_cdk_timers::clear_timer(id);
                }
            });
            schedule_poll(Duration::ZERO);
        }
        return;
    }
    // A late old callback can still arrive. It checks the stable generation,
    // while its old LaneGuard cannot release a newer owner after this token bump.
    POLL_TOKEN.set(POLL_TOKEN.get().wrapping_add(1).max(1));
    POLL_RUNNING.set(false);
    POLL_WAKE_PENDING.set(false);
    let wait = recovery::read().retry_at.saturating_sub(now);
    schedule_poll(Duration::from_nanos(wait));
}

fn schedule_poll(delay: Duration) {
    let now = ic_cdk::api::time();
    let due = now
        .saturating_add(delay.as_nanos() as u64)
        .max(recovery::read().retry_at);
    let delay = Duration::from_nanos(due - now);
    if POLL_WAKE_PENDING.with(Cell::get)
        && POLL_TIMER.with_borrow(|slot| slot.is_some_and(|(_, previous)| previous <= due))
    {
        return;
    }
    let timer_id = ic_cdk_timers::set_timer(delay, run_poll_timer());
    POLL_TIMER.with_borrow_mut(|slot| {
        if let Some((previous, _)) = slot.replace((timer_id, due)) {
            ic_cdk_timers::clear_timer(previous);
        }
    });
}

async fn run_funding_timer() {
    FUNDING_TIMER.with_borrow_mut(|slot| {
        slot.take();
    });
    audit_poll_supervisor();
    let Some(guard) = Lane::Funding.try_acquire() else {
        debug_note_busy(Lane::Funding);
        schedule_funding(Duration::from_secs(60));
        return;
    };
    debug_note_start(Lane::Funding);
    maybe_debug_exercise_overlap(Lane::Funding).await;
    let trap_after_await = take_debug_post_await_trap(Lane::Funding);
    // Ordinary daily HEALTH runs in pricing. The trial keeps the existing
    // report through this hourly lane once profile discovery has completed.
    if config::NANO_TRIAL && state::read_instance_config().observed_profile.is_some() {
        logging::daily_health();
    }
    let cycles_minted = funding::run_funding_maintenance().await;
    maybe_debug_trap_after_await(trap_after_await, "funding");
    if cycles_minted {
        schedule_from_balance();
    }
    schedule_funding(Duration::from_secs(config::FUNDING_MAINTENANCE_SECONDS));
    guard.finish();
}

fn schedule_funding(delay: Duration) {
    let timer_id = ic_cdk_timers::set_timer(delay, run_funding_timer());
    FUNDING_TIMER.with_borrow_mut(|slot| {
        if let Some(previous) = slot.replace(timer_id) {
            ic_cdk_timers::clear_timer(previous);
        }
    });
}

fn liquid_cycles() -> u128 {
    #[cfg(feature = "debug_api")]
    if let Some(value) = DEBUG_LIQUID_CYCLES_OVERRIDE.with(Cell::get) {
        return value;
    }
    ic_cdk::api::canister_liquid_cycle_balance()
}

fn refresh_polling_mode() -> PollingMode {
    let balance = liquid_cycles();
    let mut meta = state::read_metadata();
    let mode = if config::NANO_TRIAL {
        PollingMode::Continuous
    } else {
        next_mode(meta.polling_mode, balance)
    };
    if mode != meta.polling_mode {
        logging::poll_mode_change(meta.polling_mode, mode, balance);
        meta.polling_mode = mode;
        state::write_metadata(meta);
    }
    mode
}

pub fn schedule_from_balance() {
    let mode = refresh_polling_mode();
    // An active poll owns rescheduling, including any wake it received while
    // awaiting. Funding can still publish the newly computed mode.
    if recovery::read().active {
        audit_poll_supervisor();
    } else if !POLL_RUNNING.with(Cell::get) {
        schedule_next_poll(mode);
    }
}

fn schedule_next_poll(mode: PollingMode) {
    let delay = match mode.delay_seconds() {
        Some(_) if POLL_WAKE_PENDING.with(Cell::get) => Duration::ZERO,
        Some(seconds) => {
            let normal = Duration::from_secs(seconds);
            pending_admission_at().map_or(normal, |due| {
                let now = ic_cdk::api::time();
                // A due request can remain if profile discovery failed before
                // the admission reader. Retry without spinning the poll lane.
                normal.min(Duration::from_nanos(if due <= now {
                    ADMISSION_MIN_NS
                } else {
                    due - now
                }))
            })
        }
        None => {
            POLL_WAKE_PENDING.with(|pending| pending.set(false));
            Duration::from_secs(config::RESERVE_RECHECK_SECONDS)
        }
    };
    schedule_poll(delay);
}

pub fn start() {
    recovery::recover_upgrade(ic_cdk::api::time());
    let mode = refresh_polling_mode();
    if mode == PollingMode::ReserveProtection {
        schedule_poll(Duration::from_secs(config::RESERVE_RECHECK_SECONDS));
    } else {
        // Install/upgrade should restore liveness promptly; normal cadence starts after this poll.
        schedule_poll(Duration::ZERO);
    }
    schedule_funding(Duration::ZERO);
    // On Nano the hourly lane audits the poll timer and runs measurements.
    // Ordinary funding and the daily pricing lane remain disabled there.
    if !config::NANO_TRIAL {
        schedule_pricing(Duration::ZERO);
    }
}

#[cfg(feature = "debug_api")]
pub async fn debug_poll_once() {
    let start = ic_cdk::api::performance_counter(1);
    while !scratch::clear_batch(8) {}
    recovery::finish_cleaning();
    if let Some(generation) = recovery::begin(ic_cdk::api::time()) {
        diagnostics::dispatch(generation, None, ic_cdk::api::time());
        diagnostics::start(generation);
        polling::run_poll(generation).await;
        if recovery::active(generation) {
            recovery::complete(generation, !scratch::is_empty());
            diagnostics::finish(generation, diagnostics::Outcome::Finished);
        }
    }
    DEBUG_POLL_CONTEXT.set(ic_cdk::api::performance_counter(1).saturating_sub(start));
}

#[cfg(feature = "debug_api")]
pub fn debug_last_poll_instructions() -> u64 {
    DEBUG_POLL_CONTEXT.get()
}

#[cfg(feature = "debug_api")]
pub async fn debug_funding_once() {
    if funding::run_funding_maintenance().await {
        schedule_from_balance();
    }
}

#[cfg(feature = "debug_api")]
pub async fn debug_pricing_once() {
    pricing::run_maintenance().await;
}

#[cfg(feature = "debug_api")]
pub fn debug_start() {
    start();
}

#[cfg(feature = "debug_api")]
#[ic_cdk::update]
fn debug_exhaust_cleanup_once() {
    DEBUG_EXHAUST_CLEANUP_UNTIL.set(ic_cdk::api::time().saturating_add(1_000_000_000));
}

#[cfg(feature = "debug_api")]
#[ic_cdk::update]
fn debug_exhaust_cleanup_for(seconds: u64) {
    DEBUG_EXHAUST_CLEANUP_UNTIL
        .set(ic_cdk::api::time().saturating_add(seconds.saturating_mul(1_000_000_000)));
}

#[cfg(feature = "debug_api")]
pub fn debug_timer_count() -> u8 {
    u8::from(POLL_TIMER.with_borrow(|slot| slot.is_some()))
        + u8::from(FUNDING_TIMER.with_borrow(|slot| slot.is_some()))
        + u8::from(PRICING_TIMER.with_borrow(|slot| slot.is_some()))
}

#[cfg(feature = "debug_api")]
pub fn debug_arm_post_await_trap(lane: &str) {
    let lane = match lane {
        "poll" => Lane::Poll,
        "funding" => Lane::Funding,
        "pricing" => Lane::Pricing,
        _ => ic_cdk::trap("unknown scheduler lane"),
    };
    DEBUG_POST_AWAIT_TRAPS.with(|faults| faults.set(faults.get() | lane.debug_bit()));
}

#[cfg(feature = "debug_api")]
pub fn debug_trap_poll_rejection() {
    DEBUG_TRAP_POLL_REJECTION.set(true);
}

#[cfg(feature = "debug_api")]
pub fn debug_lane_state(lane: &str) -> (bool, bool) {
    match lane {
        "poll" => (
            POLL_RUNNING.with(Cell::get),
            POLL_TIMER.with_borrow(|slot| slot.is_some()),
        ),
        "funding" => (
            FUNDING_RUNNING.with(Cell::get),
            FUNDING_TIMER.with_borrow(|slot| slot.is_some()),
        ),
        "pricing" => (
            PRICING_RUNNING.with(Cell::get),
            PRICING_TIMER.with_borrow(|slot| slot.is_some()),
        ),
        _ => ic_cdk::trap("unknown scheduler lane"),
    }
}

#[cfg(feature = "debug_api")]
pub fn debug_set_liquid_cycles_override(value: Option<u128>) {
    DEBUG_LIQUID_CYCLES_OVERRIDE.with(|slot| slot.set(value));
}

#[cfg(feature = "debug_api")]
pub fn debug_arm_overlap(lane: &str) {
    let lane = match lane {
        "poll" => Lane::Poll,
        "funding" => Lane::Funding,
        "pricing" => Lane::Pricing,
        _ => ic_cdk::trap("unknown scheduler lane"),
    };
    DEBUG_OVERLAP.with(|overlap| overlap.set(overlap.get() | lane.debug_bit()));
}

#[cfg(feature = "debug_api")]
pub async fn debug_run_lane(lane: &str) {
    match lane {
        "poll" => run_poll_timer().await,
        "funding" => run_funding_timer().await,
        "pricing" => run_pricing_timer().await,
        _ => ic_cdk::trap("unknown scheduler lane"),
    }
}

#[cfg(feature = "debug_api")]
pub fn debug_lane_counts(lane: &str) -> (u64, u64) {
    match lane {
        "poll" => (
            DEBUG_POLL_STARTS.with(Cell::get),
            DEBUG_POLL_BUSY.with(Cell::get),
        ),
        "funding" => (
            DEBUG_FUNDING_STARTS.with(Cell::get),
            DEBUG_FUNDING_BUSY.with(Cell::get),
        ),
        "pricing" => (
            DEBUG_PRICING_STARTS.with(Cell::get),
            DEBUG_PRICING_BUSY.with(Cell::get),
        ),
        _ => ic_cdk::trap("unknown scheduler lane"),
    }
}
