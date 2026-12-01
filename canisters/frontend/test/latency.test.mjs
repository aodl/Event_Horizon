import test from 'node:test';
import assert from 'node:assert/strict';
import {Principal} from '@icp-sdk/core/principal';
import {createLatencyClient} from '../public/latency-client.js';
import {formatCadence, formatLatency, initHomeLatency, parseBlockIndex} from '../public/latency-view.js';
import {INSTANCES} from '../public/instances.js';

const entry = INSTANCES[0];
const icp = Principal.fromText(entry.observedLedgerCanisterId);
const configuration = {observed_ledger: icp, icp_ledger: icp, observed_profile: [{symbol: 'ICP'}],
  sns_root: [], surplus_canister: [], icp_admission_notifier: []};

test('block lookup retains full-width integer precision', () => {
  assert.equal(parseBlockIndex('18446744073709551615'), (1n << 64n) - 1n);
  assert.equal(parseBlockIndex(' 9007199254740993 '), 9007199254740993n);
  for (const invalid of ['-', '1e2', '18446744073709551616', '0x2']) assert.throws(() => parseBlockIndex(invalid));
});

test('latency and fallback preserve empty, zero and suspended values', () => {
  assert.equal(formatLatency([]), 'Unavailable');
  assert.equal(formatLatency([0n]), '0 ns');
  assert.equal(formatLatency([1_580_000_000n]), '1.58 s');
  assert.match(formatCadence({mode:{Continuous:null}, delay_seconds:[0n]}), /no intentional wait/);
  assert.match(formatCadence({mode:{ReserveProtection:null}, delay_seconds:[]}), /suspended/);
  assert.match(formatCadence({mode:{VeryFast:null}, delay_seconds:[10n]}), /Very Fast · 10 s/);
});

test('latency client verifies the immutable instance before calling measurement methods', async () => {
  const signal = new AbortController().signal;
  let observedCalls = 0;
  const query = createLatencyClient({
    createAgent: async ({host}) => { assert.equal(host, 'https://icp-api.io'); },
    createActor: () => ({get_instance: async () => configuration}),
  });
  assert.equal(await query(entry, signal, async (_actor, canonical) => canonical), true);
  await assert.rejects(query({...entry, symbol: 'other'}, signal, () => { observedCalls++; }), /Configuration mismatch/);
  assert.equal(observedCalls, 0);
});

test('home summary retires late replies and suspends work while hidden', async () => {
  const elements = {'latency-compact': {}, 'latency-detail-link': {}};
  const calls = [];
  const events = new Map();
  const doc = {getElementById:id => elements[id], hidden:false,
    addEventListener:(name, fn) => events.set(name, fn), removeEventListener:name => events.delete(name)};
  const timers = new Map();
  let nextTimer = 0;
  const win = {setTimeout:fn => { timers.set(++nextTimer, fn); return nextTimer; }, clearTimeout:id => timers.delete(id)};
  const summary = {scope:{CanonicalIcp:null}, default_account:'0'.repeat(64), rolling:{count:1n, mean_ns:[3n], minimum_ns:[3n], maximum_ns:[3n]},
    latest_success_ns:[1n], cadence:{mode:{Continuous:null}, delay_seconds:[0n]}};
  const home = initHomeLatency(doc, win, (selected, signal, action) => new Promise(resolve => {
    calls.push({selected, signal, complete:() => resolve(action({get_latency_summary:async () => summary}, true))});
  }));
  home.select(entry);
  doc.hidden = true;
  events.get('visibilitychange')();
  assert.equal(calls[0].signal.aborted, true);
  await calls[0].complete();
  assert.match(elements['latency-compact'].textContent, /Loading/);
  assert.equal(timers.size, 0);
  doc.hidden = false;
  events.get('visibilitychange')();
  await calls[1].complete();
  await new Promise(resolve => setImmediate(resolve));
  assert.match(elements['latency-compact'].textContent, /Stale/);
  assert.match(elements['latency-detail-link'].href, /\/latency\?instance=icp/);
  assert.equal(timers.size, 1);
  home.dispose();
  assert.equal(timers.size, 0);
});
