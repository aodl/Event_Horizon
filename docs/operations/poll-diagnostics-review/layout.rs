use std::{cell::RefCell, collections::VecDeque};

// Keep completed poll history small even when the engine polls continuously.
// Probe evidence has its own retention so quiet and busy ledgers get the same
// measurement budget. Neither history is authoritative or survives an upgrade.
const POLLS: usize = 32;
const PROBES: usize = 32;

#[derive(Clone, Copy)]
pub(crate) enum Reader {
    SharedIcp,
    AdmissionIcp,
    ObservedIcrc,
}

#[derive(Clone, Copy)]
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

#[derive(Clone, Copy)]
pub(crate) enum Outcome {
    Finished,
    ReaderError,
    Interrupted,
    Stalled,
}

#[derive(Clone, Copy)]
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

#[derive(Clone, Copy)]
struct Interruption {
    generation: u64,
    at_ns: u64,
    outcome: Outcome,
}

#[derive(Clone, Copy)]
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

#[derive(Clone, Copy)]
struct Activity {
    poll: Poll,
    root: Option<Request>,
    archive: Option<Request>,
    preceding_root: Option<Request>,
    preceding_interruption: Option<Interruption>,
}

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


#[no_mangle] pub static RING_BYTES: u32 = (POLLS * std::mem::size_of::<Activity>() + PROBES * std::mem::size_of::<Probe>() + std::mem::size_of::<History>()) as u32;
