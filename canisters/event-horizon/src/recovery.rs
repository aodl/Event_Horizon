//! Small durable reader attempt evidence. A failed asynchronous continuation
//! discards scratch hints and resumes from the already committed Ledger cursor.

use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
};

use candid::{decode_one, encode_one, CandidType};
use ic_stable_structures::{memory_manager::MemoryId, storable::Bound, StableCell, Storable};
use serde::Deserialize;

use crate::{config, state};

const RECOVERY_MEMORY_ID: MemoryId = MemoryId::new(16);
const RETRY_NANOS: u64 = config::RESERVE_RECHECK_SECONDS * 1_000_000_000;
const RESTORE_AFTER_FULL_PAGES: u8 = 3;

#[derive(Clone, Copy, Debug, CandidType, Deserialize, PartialEq, Eq)]
pub(crate) enum Reader {
    SharedIcp,
    AdmissionIcp,
    ObservedIcrc,
}

#[derive(Clone, Copy, Debug, CandidType, Deserialize, PartialEq, Eq)]
pub(crate) struct Attempt {
    pub reader: Reader,
    pub cursor: u64,
    pub length: u64,
}

#[derive(Clone, Debug, CandidType, Deserialize, PartialEq, Eq)]
pub(crate) struct Recovery {
    pub generation: u64,
    pub active: bool,
    pub attempt: Option<Attempt>,
    pub legacy_limit: u64,
    pub icrc_limit: u64,
    pub retry_at: u64,
    pub cleaning: bool,
    pub last_progress_ns: u64,
}

impl Default for Recovery {
    fn default() -> Self {
        Self {
            generation: 0,
            active: false,
            attempt: None,
            legacy_limit: config::LEGACY_ICP_INITIAL_PAGE_SIZE,
            icrc_limit: config::LEDGER_PAGE_SIZE,
            retry_at: 0,
            cleaning: false,
            last_progress_ns: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RecoveryValue(Recovery);
impl Storable for RecoveryValue {
    fn to_bytes(&self) -> Cow<'_, [u8]> {
        Cow::Owned(encode_one(&self.0).expect("encode reader recovery"))
    }
    fn into_bytes(self) -> Vec<u8> {
        encode_one(&self.0).expect("encode reader recovery")
    }
    fn from_bytes(bytes: Cow<'_, [u8]>) -> Self {
        Self(decode_one(bytes.as_ref()).expect("decode reader recovery"))
    }
    const BOUND: Bound = Bound::Bounded {
        max_size: 256,
        is_fixed_size: false,
    };
}

thread_local! {
    static RECOVERY: RefCell<Option<StableCell<RecoveryValue, state::Memory>>> = const { RefCell::new(None) };
    // Learning is expendable across upgrades. The effective limits remain in
    // the existing stable Recovery cell; no new memory ID or encoding is used.
    static FULL_PAGES: Cell<(u8, u8)> = const { Cell::new((0, 0)) };
}

fn clear_full_pages() {
    FULL_PAGES.set((0, 0));
}

/// Restore a halved limit, or explore the reviewed 1,024-block legacy ceiling,
/// only after three genuinely full successful pages with more known work ahead.
/// A short reply, archived referral, or transport error supplies no evidence.
pub(crate) fn note_full_page(
    generation: u64,
    reader: Reader,
    requested: u64,
    committed: u64,
    known_remaining: u64,
    archived: bool,
) {
    if requested == 0 || committed != requested || known_remaining <= requested || archived {
        return;
    }
    let current = read();
    if !current.active || current.generation != generation {
        return;
    }
    let (limit, ceiling, icrc) = match reader {
        Reader::ObservedIcrc => (current.icrc_limit, config::LEDGER_PAGE_SIZE, true),
        Reader::SharedIcp | Reader::AdmissionIcp => {
            (current.legacy_limit, config::LEGACY_ICP_PAGE_SIZE, false)
        }
    };
    if requested != limit || limit >= ceiling {
        return;
    }
    let ready = FULL_PAGES.with(|counts| {
        let (mut legacy, mut observed) = counts.get();
        let count = if icrc { &mut observed } else { &mut legacy };
        *count += 1;
        let ready = *count == RESTORE_AFTER_FULL_PAGES;
        if ready {
            *count = 0;
        }
        counts.set((legacy, observed));
        ready
    });
    if ready {
        update(|state| {
            if state.active && state.generation == generation {
                let selected = if icrc {
                    &mut state.icrc_limit
                } else {
                    &mut state.legacy_limit
                };
                if *selected == limit {
                    *selected = limit.saturating_mul(2).min(ceiling);
                }
            }
        });
    }
}

fn cell<R>(f: impl FnOnce(&mut StableCell<RecoveryValue, state::Memory>) -> R) -> R {
    RECOVERY.with_borrow_mut(|slot| {
        f(slot.get_or_insert_with(|| {
            state::with_memory(RECOVERY_MEMORY_ID, |memory| {
                StableCell::init(memory, RecoveryValue(Recovery::default()))
            })
        }))
    })
}

pub(crate) fn read() -> Recovery {
    cell(|value| value.get().0.clone())
}

fn update(f: impl FnOnce(&mut Recovery)) {
    cell(|value| {
        let mut next = value.get().0.clone();
        f(&mut next);
        value.set(RecoveryValue(next));
    });
}

pub(crate) fn begin(now: u64) -> Option<u64> {
    let current = read();
    if current.active || current.cleaning || current.retry_at > now {
        return None;
    }
    let generation = current.generation.checked_add(1)?;
    update(|state| {
        state.generation = generation;
        state.active = true;
        state.attempt = None;
        state.last_progress_ns = now;
    });
    Some(generation)
}

pub(crate) fn active(generation: u64) -> bool {
    let state = read();
    state.active && state.generation == generation
}

pub(crate) fn mark_attempt(generation: u64, attempt: Attempt) -> bool {
    if !active(generation) {
        return false;
    }
    update(|state| {
        state.attempt = Some(attempt);
        state.last_progress_ns = ic_cdk::api::time();
    });
    true
}

pub(crate) fn commit_attempt(generation: u64) {
    if active(generation) {
        update(|state| {
            state.attempt = None;
            state.last_progress_ns = ic_cdk::api::time();
        });
    }
}

pub(crate) fn touch(generation: u64) {
    if active(generation) {
        update(|state| state.last_progress_ns = ic_cdk::api::time());
    }
}

pub(crate) fn complete(generation: u64, has_scratch: bool) {
    if active(generation) {
        update(|state| {
            state.active = false;
            state.attempt = None;
            state.cleaning = has_scratch;
        });
    }
}

/// A rejection or abandoned upgrade is not proof of resource exhaustion.
/// Halve a retained request as a conservative recovery decision. The generic
/// ICRC-3 ceiling and response-validation bound remain fixed at 256.
pub(crate) fn interrupt(generation: u64, now: u64) -> Option<(Attempt, u64)> {
    let state = read();
    if !state.active || state.generation != generation {
        return None;
    }
    clear_full_pages();
    let attempted = state.attempt;
    let next_limit = attempted.map_or(state.legacy_limit, |value| {
        if value.length == 0 {
            return match value.reader {
                Reader::ObservedIcrc => state.icrc_limit,
                Reader::SharedIcp | Reader::AdmissionIcp => state.legacy_limit,
            };
        }
        (value.length / 2).max(1)
    });
    update(|value| {
        value.active = false;
        value.attempt = None;
        value.cleaning = true;
        if attempted.is_some_and(|attempt| attempt.reader == Reader::ObservedIcrc) {
            value.icrc_limit = next_limit;
        } else {
            value.legacy_limit = next_limit;
        }
        value.retry_at = now.saturating_add(RETRY_NANOS);
    });
    attempted.map(|value| (value, next_limit))
}

/// Called during both production and debug upgrades. Heap continuations are
/// gone; no unfinished scratch entry can be treated as a new poll's hint.
pub(crate) fn recover_upgrade(now: u64) {
    clear_full_pages();
    let state = read();
    if state.active {
        // An operator upgrade interrupts an otherwise healthy reader. It is
        // not evidence that its page size was unsafe.
        update(|value| {
            value.active = false;
            value.attempt = None;
            value.cleaning = true;
            value.retry_at = now.saturating_add(RETRY_NANOS);
        });
    }
}

pub(crate) fn finish_cleaning() {
    update(|value| value.cleaning = false);
}

#[cfg(feature = "debug_api")]
pub(crate) fn debug_set_legacy_limit(limit: u64) {
    assert!((1..=config::LEGACY_ICP_PAGE_SIZE).contains(&limit));
    assert!(!read().active);
    clear_full_pages();
    update(|value| value.legacy_limit = limit);
}

#[cfg(feature = "debug_api")]
pub(crate) fn debug_set_icrc_limit(limit: u64) {
    assert!((1..=config::LEDGER_PAGE_SIZE).contains(&limit));
    assert!(!read().active);
    clear_full_pages();
    update(|value| value.icrc_limit = limit);
}
