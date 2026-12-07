//! Temporary, per-poll matching state. This is not a notification outbox:
//! an interrupted poll may abandon every unsent hint and restart at its
//! authoritative Ledger cursor.

use std::{borrow::Cow, cell::RefCell, ops::Bound as RangeBound};

use candid::{decode_one, encode_one, CandidType, Nat, Principal};
use ic_stable_structures::{
    memory_manager::{MemoryId, VirtualMemory},
    storable::Bound,
    DefaultMemoryImpl, StableBTreeMap, Storable,
};
use serde::Deserialize;

use crate::{state, subscription::WatchTarget};

type Memory = VirtualMemory<DefaultMemoryImpl>;
const RECIPIENTS_MEMORY_ID: MemoryId = MemoryId::new(17);
const TARGETS_MEMORY_ID: MemoryId = MemoryId::new(18);
const MAX_TARGETS: u16 = 256;

/// Principal's derived Ord uses length, then bytes. Prefix every scratch key
/// with its generation so an interrupted poll can never contaminate a new one.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct RecipientKey(Vec<u8>);
impl RecipientKey {
    fn new(generation: u64, principal: Principal) -> Self {
        let mut bytes = generation.to_be_bytes().to_vec();
        bytes.push(principal.as_slice().len() as u8);
        bytes.extend_from_slice(principal.as_slice());
        Self(bytes)
    }
    fn principal(&self) -> Principal {
        Principal::from_slice(&self.0[9..])
    }
}
impl Storable for RecipientKey {
    fn to_bytes(&self) -> Cow<'_, [u8]> {
        Cow::Borrowed(&self.0)
    }
    fn into_bytes(self) -> Vec<u8> {
        self.0
    }
    fn from_bytes(bytes: Cow<'_, [u8]>) -> Self {
        Self(bytes.into_owned())
    }
    const BOUND: Bound = Bound::Bounded {
        max_size: 38,
        is_fixed_size: false,
    };
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct TargetKey(Vec<u8>);
impl TargetKey {
    fn prefix(recipient: &RecipientKey) -> Vec<u8> {
        recipient.0.clone()
    }
    fn new(recipient: &RecipientKey, subject: Principal, target: WatchTarget) -> Self {
        let mut bytes = Self::prefix(recipient);
        bytes.push(subject.as_slice().len() as u8);
        bytes.extend_from_slice(subject.as_slice());
        bytes.push(match target {
            WatchTarget::Subaccount(_) => 0,
            WatchTarget::NeuronNonce(_) => 1,
        });
        bytes.extend_from_slice(&target.value().to_be_bytes());
        Self(bytes)
    }
    fn target(&self) -> (Principal, WatchTarget) {
        let offset = 9 + self.0[8] as usize;
        let subject_len = self.0[offset] as usize;
        let subject = Principal::from_slice(&self.0[offset + 1..offset + 1 + subject_len]);
        let kind = self.0[offset + 1 + subject_len];
        let number = u64::from_be_bytes(
            self.0[offset + 2 + subject_len..offset + 10 + subject_len]
                .try_into()
                .expect("stable target key"),
        );
        (
            subject,
            if kind == 0 {
                WatchTarget::Subaccount(number)
            } else {
                WatchTarget::NeuronNonce(number)
            },
        )
    }
}
impl Storable for TargetKey {
    fn to_bytes(&self) -> Cow<'_, [u8]> {
        Cow::Borrowed(&self.0)
    }
    fn into_bytes(self) -> Vec<u8> {
        self.0
    }
    fn from_bytes(bytes: Cow<'_, [u8]>) -> Self {
        Self(bytes.into_owned())
    }
    const BOUND: Bound = Bound::Bounded {
        max_size: 77,
        is_fixed_size: false,
    };
}

#[derive(Clone, Debug, Default, CandidType, Deserialize, PartialEq, Eq)]
struct RecipientValue {
    global: bool,
    targets: u16,
    // Conservative encoded payload ceiling. If this exceeds the replicated
    // payload bound, no allocation of every target's Nat is required to know
    // that an outbound notification cannot be sent safely.
    payload_ceiling: u64,
}
impl Storable for RecipientValue {
    fn to_bytes(&self) -> Cow<'_, [u8]> {
        Cow::Owned(encode_one(self).expect("encode scratch recipient"))
    }
    fn into_bytes(self) -> Vec<u8> {
        encode_one(&self).expect("encode scratch recipient")
    }
    fn from_bytes(bytes: Cow<'_, [u8]>) -> Self {
        decode_one(bytes.as_ref()).expect("decode scratch recipient")
    }
    const BOUND: Bound = Bound::Bounded {
        max_size: 128,
        is_fixed_size: false,
    };
}

#[derive(Clone, Debug, CandidType, Deserialize, PartialEq, Eq)]
struct TargetValue {
    first: u64,
    max: Nat,
}
impl Storable for TargetValue {
    fn to_bytes(&self) -> Cow<'_, [u8]> {
        Cow::Owned(encode_one(self).expect("encode scratch target"))
    }
    fn into_bytes(self) -> Vec<u8> {
        encode_one(&self).expect("encode scratch target")
    }
    fn from_bytes(bytes: Cow<'_, [u8]>) -> Self {
        decode_one(bytes.as_ref()).expect("decode scratch target")
    }
    // A generic ICRC-3 ledger amount is Nat. Its encoded size is bounded by
    // the replicated Ledger response, but cannot be narrowed to a fixed u64.
    const BOUND: Bound = Bound::Unbounded;
}

thread_local! {
    static RECIPIENTS: RefCell<Option<StableBTreeMap<RecipientKey, RecipientValue, Memory>>> = const { RefCell::new(None) };
    static TARGETS: RefCell<Option<StableBTreeMap<TargetKey, TargetValue, Memory>>> = const { RefCell::new(None) };
}
fn recipients<R>(
    f: impl FnOnce(&mut StableBTreeMap<RecipientKey, RecipientValue, Memory>) -> R,
) -> R {
    RECIPIENTS.with_borrow_mut(|slot| {
        f(slot
            .get_or_insert_with(|| state::with_memory(RECIPIENTS_MEMORY_ID, StableBTreeMap::init)))
    })
}
fn targets<R>(f: impl FnOnce(&mut StableBTreeMap<TargetKey, TargetValue, Memory>) -> R) -> R {
    TARGETS.with_borrow_mut(|slot| {
        f(slot.get_or_insert_with(|| state::with_memory(TARGETS_MEMORY_ID, StableBTreeMap::init)))
    })
}

fn amount_ceiling(amount: &Nat) -> u64 {
    // Upper bound for the LEB128 amount plus Candid record overhead.
    amount.0.bits().div_ceil(7).saturating_add(128)
}

pub(crate) fn record(
    generation: u64,
    subscriber: Principal,
    subject: Principal,
    target: WatchTarget,
    index: u64,
    amount: &Nat,
) {
    let recipient = RecipientKey::new(generation, subscriber);
    let key = TargetKey::new(&recipient, subject, target);
    let mut meta = recipients(|m| m.get(&recipient).unwrap_or_default());
    let old = targets(|m| m.get(&key));
    match old {
        Some(mut value) => {
            value.first = value.first.min(index);
            if amount > &value.max {
                meta.payload_ceiling = meta
                    .payload_ceiling
                    .saturating_sub(amount_ceiling(&value.max))
                    .saturating_add(amount_ceiling(amount));
                value.max = amount.clone();
            }
            targets(|m| {
                m.insert(key, value);
            });
        }
        None if meta.targets < MAX_TARGETS => {
            targets(|m| {
                m.insert(
                    key,
                    TargetValue {
                        first: index,
                        max: amount.clone(),
                    },
                );
            });
            meta.targets += 1;
            meta.payload_ceiling = meta.payload_ceiling.saturating_add(amount_ceiling(amount));
        }
        None => return,
    }
    recipients(|m| {
        m.insert(recipient, meta);
    });
}

pub(crate) fn mark_global(generation: u64, subscriber: Principal) {
    let key = RecipientKey::new(generation, subscriber);
    recipients(|m| {
        let mut value = m.get(&key).unwrap_or_default();
        value.global = true;
        m.insert(key, value);
    });
}

/// Remove a bounded number of entries, including abandoned generations.
/// Empty scratch maps can be reused, though stable memory's high-water mark
/// remains allocated until the canister is retired.
pub(crate) fn clear_batch(limit: usize) -> bool {
    assert!(limit > 0);
    // A value may contain a near-payload-limit Nat. Traverse keys without
    // decoding every value merely to choose the next deletion.
    let keys = targets(|m| m.keys().take(limit).collect::<Vec<_>>());
    if !keys.is_empty() {
        targets(|m| {
            for key in keys {
                m.remove(&key);
            }
        });
        return false;
    }
    let keys = recipients(|m| m.keys().take(limit).collect::<Vec<_>>());
    recipients(|m| {
        for key in keys {
            m.remove(&key);
        }
    });
    targets(|m| m.is_empty()) && recipients(|m| m.is_empty())
}

pub(crate) fn is_empty() -> bool {
    // A new canister with no matches need not allocate two 8-MiB stable-map
    // regions merely to finish an empty poll. An interrupted/upgrade poll has
    // `Recovery.cleaning=true` and initialises these maps during cleanup
    // before another generation can begin.
    TARGETS.with_borrow(|slot| slot.as_ref().is_none_or(|map| map.is_empty()))
        && RECIPIENTS.with_borrow(|slot| slot.as_ref().is_none_or(|map| map.is_empty()))
}

#[cfg(feature = "debug_api")]
pub(crate) fn counts() -> (u64, u64) {
    (targets(|map| map.len()), recipients(|map| map.len()))
}

pub(crate) fn recipient_page(
    generation: u64,
    after: Option<Principal>,
    limit: usize,
) -> Vec<(Principal, bool, u16, u64)> {
    assert!(limit > 0);
    if RECIPIENTS.with_borrow(|slot| slot.is_none()) {
        return Vec::new();
    }
    let prefix = generation.to_be_bytes();
    let start = after
        .map(|principal| RangeBound::Excluded(RecipientKey::new(generation, principal)))
        .unwrap_or_else(|| RangeBound::Included(RecipientKey(prefix.to_vec())));
    recipients(|map| {
        map.range((start, RangeBound::Unbounded))
            .take_while(|entry| entry.key().0.starts_with(&prefix))
            .take(limit)
            .map(|entry| {
                let value = entry.value();
                (
                    entry.key().principal(),
                    value.global,
                    value.targets,
                    value.payload_ceiling,
                )
            })
            .collect()
    })
}

pub(crate) fn target_page(
    generation: u64,
    recipient: Principal,
) -> Vec<crate::clients::subscriber::PokeMatch> {
    if TARGETS.with_borrow(|slot| slot.is_none()) {
        return Vec::new();
    }
    let prefix = RecipientKey::new(generation, recipient).0;
    targets(|map| {
        map.range((
            RangeBound::Included(TargetKey(prefix.clone())),
            RangeBound::Unbounded,
        ))
        .take_while(|entry| entry.key().0.starts_with(&prefix))
        .take(MAX_TARGETS as usize)
        .map(|entry| {
            let (subject, target) = entry.key().target();
            let value = entry.value();
            crate::clients::subscriber::PokeMatch {
                subject,
                target,
                first_block_index: value.first,
                max_amount: value.max,
            }
        })
        .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scratch_keeps_first_256_targets_and_independent_extrema() {
        let generation = 981_274;
        let subscriber = Principal::from_slice(&[3, 21]);
        let subject = Principal::from_slice(&[4, 22]);
        for n in 0..300u64 {
            record(
                generation,
                subscriber,
                subject,
                WatchTarget::Subaccount(n),
                100 + n,
                &Nat::from(2u64),
            );
        }
        record(
            generation,
            subscriber,
            subject,
            WatchTarget::Subaccount(0),
            99,
            &Nat::from(1u64),
        );
        record(
            generation,
            subscriber,
            subject,
            WatchTarget::Subaccount(0),
            101,
            &Nat::from(10u64),
        );
        mark_global(generation, subscriber);
        let recipients = recipient_page(generation, None, 1);
        assert_eq!(recipients.len(), 1);
        assert_eq!(recipients[0].0, subscriber);
        assert!(recipients[0].1);
        assert_eq!(recipients[0].2, 256);
        let targets = target_page(generation, subscriber);
        assert_eq!(targets.len(), 256);
        assert_eq!(targets[0].first_block_index, 99);
        assert_eq!(targets[0].max_amount, Nat::from(10u64));
        assert_eq!(targets[255].target, WatchTarget::Subaccount(255));
        for _ in 0..40 {
            if clear_batch(8) {
                break;
            }
        }
        assert!(recipient_page(generation, None, 1).is_empty());
    }
}
