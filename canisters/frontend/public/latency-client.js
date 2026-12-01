import {Actor, HttpAgent} from '@icp-sdk/core/agent';
import {backendIdlFactory, ICP_API_HOST} from './pricing-client.js';
import {ConfigurationMismatchError, verifyInstanceConfiguration} from './instance-view.js';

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
