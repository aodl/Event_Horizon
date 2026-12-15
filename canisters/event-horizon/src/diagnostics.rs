use candid::CandidType;
use std::{cell::RefCell, collections::VecDeque};

// Keep completed poll history small even when the engine polls continuously.
// Probe evidence has its own retention so quiet and busy ledgers get the same
// measurement budget. Neither history is authoritative or survives an upgrade.
const POLLS: usize = 32;
const PROBES: usize = 32;

#[derive(CandidType, Clone, Copy)]
pub(crate) enum Reader {
    SharedIcp,
    AdmissionIcp,
    ObservedIcrc,
}

#[derive(CandidType, Clone, Copy)]
pub(crate) struct Request {
    reader: Reader,
    start: u64,
    length: u64,
    attempt_ns: u64,
    received_ns: Option<u64>,
    returned_blocks: Option<u64>,
    root_chain_length: Option<u64>,
    context_instructions: Option<u64>,
    reserve_blocked: bool,
}

#[derive(CandidType, Clone, Copy)]
pub(crate) enum Outcome {
    Finished,
    ReaderError,
    Interrupted,
    Stalled,
}

#[derive(CandidType, Clone, Copy)]
pub(crate) struct Poll {
    generation: u64,
    due_ns: Option<u64>,
    timer_ns: u64,
    start_ns: Option<u64>,
    end_ns: Option<u64>,
    outcome: Option<Outcome>,
    root_requests: u64,
    archive_requests: u64,
    reserve_blocks: u64,
    pages: u64,
    committed_blocks: u64,
    observed_next: Option<u64>,
    admission_next: Option<u64>,
    continuations: u64,
    last_yield_ns: Option<u64>,
    last_resume_ns: Option<u64>,
    context_instructions: Option<u64>,
    max_sampled_message_instructions: u64,
}

#[derive(CandidType, Clone, Copy)]
struct Interruption {
    generation: u64,
    at_ns: u64,
    outcome: Outcome,
}

#[derive(CandidType, Clone, Copy)]
struct Probe {
    block: u64,
    ledger_inclusion_ns: u64,
    submitted_ns: Option<u64>,
    committed_ns: u64,
    commit_context_instructions: u64,
    poll: Poll,
    root: Option<Request>,
    preceding_root: Option<Request>,
    archive: Option<Request>,
    preceding_interruption: Option<Interruption>,
}

#[derive(CandidType, Clone, Copy)]
struct Activity {
    poll: Poll,
    root: Option<Request>,
    archive: Option<Request>,
    preceding_root: Option<Request>,
    preceding_interruption: Option<Interruption>,
}

#[derive(CandidType)]
pub(crate) struct Snapshot {
    epoch_version: Option<u64>,
    canister_version: u64,
    sampled_ns: u64,
    active: Option<Activity>,
    recent_polls: Vec<Activity>,
    probes: Vec<Probe>,
}

#[derive(Default)]
struct History {
    epoch_version: Option<u64>,
    active: Option<Activity>,
    polls: VecDeque<Activity>,
    probes: VecDeque<Probe>,
    last_root: [Option<Request>; 3],
    last_interruption: Option<Interruption>,
}

thread_local! {
    static HISTORY: RefCell<History> = RefCell::new(History::default());
}

fn push<T>(queue: &mut VecDeque<T>, cap: usize, item: T) {
    if queue.len() == cap {
        queue.pop_front();
    }
    queue.push_back(item);
}

fn active(generation: u64, f: impl FnOnce(&mut Activity)) {
    HISTORY.with_borrow_mut(|history| {
        if let Some(ref mut item) = history.active {
            if item.poll.generation == generation {
                f(item);
            }
        }
    });
}

fn sample_instructions(poll: &mut Poll) {
    let instructions = ic_cdk::api::performance_counter(0);
    poll.max_sampled_message_instructions = poll.max_sampled_message_instructions.max(instructions);
}

pub(crate) fn dispatch(generation: u64, due_ns: Option<u64>, timer_ns: u64) {
    HISTORY.with_borrow_mut(|h| {
        if h.epoch_version.is_none() {
            h.epoch_version = Some(ic_cdk::api::canister_version());
        }
        h.active = Some(Activity {
            poll: Poll {
                generation,
                due_ns,
                timer_ns,
                start_ns: None,
                end_ns: None,
                outcome: None,
                root_requests: 0,
                archive_requests: 0,
                reserve_blocks: 0,
                pages: 0,
                committed_blocks: 0,
                observed_next: None,
                admission_next: None,
                continuations: 0,
                last_yield_ns: None,
                last_resume_ns: None,
                context_instructions: None,
                max_sampled_message_instructions: 0,
            },
            root: None,
            archive: None,
            preceding_root: None,
            preceding_interruption: h.last_interruption,
        });
    });
}

pub(crate) fn start(generation: u64) {
    active(generation, |a| a.poll.start_ns = Some(ic_cdk::api::time()));
}

pub(crate) fn reader_error(generation: u64) {
    active(generation, |a| a.poll.outcome = Some(Outcome::ReaderError));
}

pub(crate) fn finish(generation: u64, outcome: Outcome) {
    HISTORY.with_borrow_mut(|h| {
        let Some(existing) = h.active.filter(|a| a.poll.generation == generation) else {
            return;
        };
        let mut a = existing;
        a.poll.end_ns = Some(ic_cdk::api::time());
        match outcome {
            Outcome::Finished => {
                sample_instructions(&mut a.poll);
                a.poll.context_instructions = Some(ic_cdk::api::performance_counter(1));
                a.poll.outcome = a.poll.outcome.or(Some(outcome));
            }
            Outcome::Interrupted | Outcome::Stalled => {
                h.last_interruption = a.poll.end_ns.map(|at_ns| Interruption {
                    generation,
                    at_ns,
                    outcome,
                });
                a.poll.outcome = Some(outcome);
            }
            Outcome::ReaderError => a.poll.outcome = Some(outcome),
        }
        // A probe keeps its request and commit evidence from the point at which
        // it was committed; only the poll's final counters are completed here.
        for probe in h
            .probes
            .iter_mut()
            .rev()
            .take_while(|p| p.poll.generation == generation)
        {
            probe.poll = a.poll;
        }
        h.active = None;
        push(&mut h.polls, POLLS, a);
    });
}

pub(crate) fn request(generation: u64, reader: Reader, start: u64, length: u64, archive: bool) {
    HISTORY.with_borrow_mut(|h| {
        let Some(ref mut a) = h.active else { return };
        if generation != a.poll.generation {
            return;
        }
        sample_instructions(&mut a.poll);
        let request = Request {
            reader,
            start,
            length,
            attempt_ns: ic_cdk::api::time(),
            received_ns: None,
            returned_blocks: None,
            root_chain_length: None,
            context_instructions: None,
            reserve_blocked: false,
        };
        if archive {
            a.poll.archive_requests = a.poll.archive_requests.saturating_add(1);
            a.archive = Some(request);
        } else {
            a.poll.root_requests = a.poll.root_requests.saturating_add(1);
            a.preceding_root = h.last_root[reader as usize];
            a.root = Some(request);
            a.archive = None;
        }
    });
}

pub(crate) fn response(
    generation: u64,
    archive: bool,
    blocks: Option<u64>,
    chain_length: Option<u64>,
    reserve_blocked: bool,
) {
    HISTORY.with_borrow_mut(|h| {
        let Some(ref mut a) = h.active else { return };
        if generation != a.poll.generation {
            return;
        }
        if reserve_blocked {
            a.poll.reserve_blocks = a.poll.reserve_blocks.saturating_add(1);
            if archive {
                a.poll.archive_requests = a.poll.archive_requests.saturating_sub(1);
            } else {
                a.poll.root_requests = a.poll.root_requests.saturating_sub(1);
            }
        }
        let request = if archive { &mut a.archive } else { &mut a.root };
        if let Some(r) = request {
            r.received_ns = Some(ic_cdk::api::time());
            r.returned_blocks = blocks;
            r.root_chain_length = chain_length;
            r.reserve_blocked = reserve_blocked;
            r.context_instructions = Some(ic_cdk::api::performance_counter(1));
            if chain_length.is_some() {
                h.last_root[r.reader as usize] = Some(*r);
            }
        }
    });
}

pub(crate) fn cursor(generation: u64, reader: Reader, previous: u64, next: u64, bootstrap: bool) {
    active(generation, |a| {
        if !bootstrap {
            a.poll.committed_blocks = a
                .poll
                .committed_blocks
                .saturating_add(next.saturating_sub(previous));
        }
        match reader {
            Reader::AdmissionIcp => a.poll.admission_next = Some(next),
            Reader::ObservedIcrc => a.poll.observed_next = Some(next),
            Reader::SharedIcp => {
                a.poll.observed_next = Some(next);
                a.poll.admission_next = Some(next);
            }
        }
    });
}

pub(crate) fn page(generation: u64) {
    active(generation, |a| {
        a.poll.pages = a.poll.pages.saturating_add(1);
        sample_instructions(&mut a.poll);
    });
}

pub(crate) fn continuation(generation: u64, resume: bool) {
    active(generation, |a| {
        let now = Some(ic_cdk::api::time());
        if resume {
            a.poll.last_resume_ns = now;
        } else {
            sample_instructions(&mut a.poll);
            a.poll.continuations = a.poll.continuations.saturating_add(1);
            a.poll.last_yield_ns = now;
            a.poll.last_resume_ns = None;
        }
    });
}

pub(crate) fn probe(
    block: u64,
    ledger_inclusion_ns: u64,
    submitted_ns: Option<u64>,
    committed_ns: u64,
) {
    HISTORY.with_borrow_mut(|h| {
        if let Some(a) = h.active {
            let probe = Probe {
                block,
                ledger_inclusion_ns,
                submitted_ns,
                committed_ns,
                commit_context_instructions: ic_cdk::api::performance_counter(1),
                poll: a.poll,
                root: a.root,
                preceding_root: a.preceding_root,
                archive: a.archive,
                preceding_interruption: a.preceding_interruption,
            };
            push(&mut h.probes, PROBES, probe);
        }
    });
}

fn authorised_query() -> bool {
    let caller = ic_cdk::api::msg_caller();
    !ic_cdk::api::in_replicated_execution()
        && caller != candid::Principal::anonymous()
        && ic_cdk::api::is_controller(&caller)
}

fn snapshot() -> Snapshot {
    HISTORY.with_borrow(|h| Snapshot {
        epoch_version: h.epoch_version,
        canister_version: ic_cdk::api::canister_version(),
        sampled_ns: ic_cdk::api::time(),
        active: h.active,
        recent_polls: h.polls.iter().copied().collect(),
        probes: h.probes.iter().copied().collect(),
    })
}

#[ic_cdk::query]
fn get_poll_diagnostics() -> crate::diagnostics::Snapshot {
    if !authorised_query() {
        ic_cdk::trap("poll diagnostics require a controller query");
    }
    snapshot()
}

#[cfg(feature = "debug_api")]
#[ic_cdk::query]
fn debug_measure_poll_diagnostics() -> (bool, u64, u64, u64) {
    let start = ic_cdk::api::performance_counter(0);
    let authorised = authorised_query();
    let gate = ic_cdk::api::performance_counter(0).saturating_sub(start);
    let bytes = if authorised {
        candid::encode_one(snapshot()).unwrap().len() as u64
    } else {
        0
    };
    let total = ic_cdk::api::performance_counter(0).saturating_sub(start);
    (authorised, gate, total, bytes)
}
