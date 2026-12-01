import { Actor, HttpAgent } from '@icp-sdk/core/agent';

export const ICP_API_HOST = 'https://icp-api.io';

export function latencyMethods(IDL) {
  const optionalNat = IDL.Opt(IDL.Nat64);
  const variant = names => IDL.Variant(Object.fromEntries(names.map(name => [name, IDL.Null])));
  const cadence = IDL.Record({
    mode: variant(['ReserveProtection', 'Economy', 'Standard', 'Fast', 'VeryFast', 'Continuous']),
    delay_seconds: optionalNat,
  });
  const distribution = IDL.Record({
    count: IDL.Nat64, sum_ns: IDL.Nat, minimum_ns: optionalNat, maximum_ns: optionalNat, mean_ns: optionalNat,
  });
  const summary = IDL.Record({
    scope: variant(['CanonicalIcp', 'IcpAdmission']), default_account: IDL.Text, rolling: distribution,
    latest_success_ns: optionalNat, latest_attempt_ns: optionalNat, pending: IDL.Bool,
    last_skip: IDL.Opt(IDL.Record({at_ns: IDL.Nat64, reason: variant([
      'FundingRecovery', 'BalanceUnavailable', 'FeeUnavailable', 'FeeOutsideBudget',
      'InsufficientCycles', 'InsufficientIcp', 'ReaderStarting', 'PendingMeasurement',
    ])})),
    last_unmeasured: IDL.Opt(IDL.Record({at_ns: IDL.Nat64, reason: variant(['ObservationExpired', 'LedgerRejected'])})),
    fee: IDL.Opt(IDL.Record({e8s: IDL.Nat64, observed_at_ns: IDL.Nat64})), cadence,
  });
  const day = IDL.Record({
    utc_day: IDL.Nat64, partial: IDL.Bool, measurement: IDL.Record({
      distribution, cadence, skipped: IDL.Nat64, unmeasured: IDL.Nat64, schema_version: IDL.Nat16,
    }),
  });
  const demo = IDL.Record({
    block_index: IDL.Nat64, block_timestamp_ns: IDL.Nat64, processed_at_ns: IDL.Nat64, observed_delay_ns: optionalNat,
  });
  return {
    get_latency_summary: IDL.Func([], [summary], ['query']),
    get_latency_history: IDL.Func([IDL.Nat64, IDL.Nat16], [IDL.Vec(day)], ['query']),
    get_demo_result: IDL.Func([IDL.Nat64], [IDL.Opt(demo)], ['query']),
  };
}

export const backendIdlFactory = ({ IDL }) => {
  const Price = IDL.Record({ account_icp: IDL.Nat64, range_icp: IDL.Nat64, global_icp: IDL.Nat64 });
  const Pricing = IDL.Record({
    initialized: IDL.Bool,
    current: Price,
    current_effective_at: IDL.Nat64,
    next: IDL.Opt(Price),
    next_effective_at: IDL.Nat64,
    next_freeze_at: IDL.Nat64,
    observed_floor_xdr_permyriad: IDL.Nat64,
    floor_observed_at: IDL.Nat64,
    latest_xdr_permyriad: IDL.Nat64,
    latest_observed_at: IDL.Nat64,
    next_carried_forward_due_to_stale_rate: IDL.Bool,
  });
  const Profile=IDL.Record({symbol:IDL.Text,decimals:IDL.Nat8,supports_icrc2_transfer_from:IDL.Bool,neuron_governance:IDL.Opt(IDL.Principal)});
  const Instance=IDL.Record({observed_ledger:IDL.Principal,observed_profile:IDL.Opt(Profile),sns_root:IDL.Opt(IDL.Principal),icp_ledger:IDL.Principal,cmc:IDL.Principal,jupiter_faucet:IDL.Principal,jupiter_historian:IDL.Principal,surplus_canister:IDL.Opt(IDL.Principal),icp_admission_notifier:IDL.Opt(IDL.Principal)});
  const Preview=IDL.Record({subscriber:IDL.Principal,subject:IDL.Opt(IDL.Principal),scope:IDL.Variant({global:IDL.Null,subaccount:IDL.Null,neuron_nonce:IDL.Null}),start:IDL.Opt(IDL.Nat64),end:IDL.Opt(IDL.Nat64),target_count:IDL.Nat32,minimum_units:IDL.Opt(IDL.Nat),alias_revision:IDL.Opt(IDL.Vec(IDL.Nat8)),aliases_refreshed_at:IDL.Opt(IDL.Nat64)});
  return IDL.Service({ ...latencyMethods(IDL), preview_subscription:IDL.Func([IDL.Text],[IDL.Variant({Ok:Preview,Err:IDL.Text})],['query']), get_instance:IDL.Func([], [Instance], ['query']), get_pricing: IDL.Func([], [Pricing], ['query']) });
};

const safeNumber = value => {
  const number = Number(value);
  if (!Number.isSafeInteger(number) || number < 0) throw new Error('Pricing value is outside the browser safe-integer range.');
  return number;
};
const price = value => ({ account_icp: safeNumber(value.account_icp), range_icp: safeNumber(value.range_icp), global_icp: safeNumber(value.global_icp) });

export function normalizePricing(value) {
  return {
    initialized: value.initialized,
    current: price(value.current),
    current_effective_at: safeNumber(value.current_effective_at),
    next: value.next.length ? price(value.next[0]) : null,
    next_effective_at: safeNumber(value.next_effective_at),
    next_freeze_at: safeNumber(value.next_freeze_at),
    observed_floor_xdr_permyriad: safeNumber(value.observed_floor_xdr_permyriad),
    floor_observed_at: safeNumber(value.floor_observed_at),
    latest_xdr_permyriad: safeNumber(value.latest_xdr_permyriad),
    latest_observed_at: safeNumber(value.latest_observed_at),
    next_carried_forward_due_to_stale_rate: value.next_carried_forward_due_to_stale_rate,
  };
}

export async function queryBackendPricing({
  canisterId,
  host = ICP_API_HOST,
  createAgent = options => HttpAgent.create(options),
  createActor = (factory, options) => Actor.createActor(factory, options),
} = {}) {
  const agent = await createAgent({ host });
  if (!canisterId) throw new Error('A registry backend principal is required.');
  const actor = createActor(backendIdlFactory, { agent, canisterId });
  const [instance, pricing] = await Promise.all([actor.get_instance(), actor.get_pricing()]);
  return { instance, pricing: normalizePricing(pricing) };
}

export async function querySubscriptionPreview({canisterId,suffix,host=ICP_API_HOST,createAgent=options=>HttpAgent.create(options),createActor=(factory,options)=>Actor.createActor(factory,options)}) {
  const agent=await createAgent({host});const actor=createActor(backendIdlFactory,{agent,canisterId});
  const result=await actor.preview_subscription(suffix);
  if ('Err' in result) throw new Error(result.Err);
  if (!result.Ok) throw new Error('Invalid subscription preview response.');
  return result.Ok;
}
