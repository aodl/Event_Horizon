import {Actor, HttpAgent} from '@icp-sdk/core/agent';
import {getCrc32, Principal} from '@icp-sdk/core/principal';
import {sha224} from '@noble/hashes/sha2.js';
import {bytesToHex, concatBytes} from '@noble/hashes/utils.js';
import {backendIdlFactory, ICP_API_HOST} from './pricing-client.js';
import {ConfigurationMismatchError, verifyInstanceConfiguration} from './instance-view.js';

const accountDomain = new TextEncoder().encode('\x0aaccount-id');
const zeroSubaccount = new Uint8Array(32);

// The pinned ICP SDK already brings in @noble/hashes through package-lock.json.
export function deriveDefaultAccount(backendCanisterId) {
  const owner = Principal.fromText(backendCanisterId).toUint8Array();
  const digest = sha224(concatBytes(accountDomain, owner, zeroSubaccount));
  const checksum = new Uint8Array(4);
  new DataView(checksum.buffer).setUint32(0, getCrc32(digest));
  return bytesToHex(concatBytes(checksum, digest));
}

export function createLatencyClient({
  createAgent = options => HttpAgent.create(options),
  createActor = (factory, options) => Actor.createActor(factory, options),
  fetchImpl = (...args) => fetch(...args),
} = {}) {
  return async (entry, signal, run) => {
    if (entry?.status !== 'live' || !entry.backendCanisterId) throw Error('Instance unavailable.');
    const bounded = AbortSignal.any([signal, AbortSignal.timeout(15_000)]);
    const agent = await createAgent({
      host: ICP_API_HOST, retryTimes: 0,
      fetch: (url, options) => fetchImpl(url, {...options, signal: bounded}),
    });
    bounded.throwIfAborted();
    const actor = createActor(backendIdlFactory, {agent, canisterId: entry.backendCanisterId});
    const configuration = await actor.get_instance();
    verifyInstanceConfiguration(entry, configuration);
    const icpLedger = configuration.icp_ledger.toText();
    if (icpLedger !== 'ryjl3-tyaaa-aaaaa-aaaba-cai') {
      throw new ConfigurationMismatchError('The selected backend reports a different ICP Ledger.');
    }
    bounded.throwIfAborted();
    const result = await run(actor, icpLedger === entry.observedLedgerCanisterId);
    bounded.throwIfAborted();
    return result;
  };
}
