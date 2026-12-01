import {createLatencyClient} from './latency-client.js';
import {INSTANCES} from './instances.js';
import {ConfigurationMismatchError} from './instance-view.js';

const DAY_MS = 86_400_000;
const RETAINED_DAYS = 7305;
const U64_MAX = (1n << 64n) - 1n;
const dayNow = () => Math.floor(Date.now() / DAY_MS);
const date = day => new Date(day * DAY_MS).toISOString().slice(0, 10);
const timestamp = ns => new Date(Number(ns / 1_000_000n)).toISOString();
const modes = ['ReserveProtection', 'Economy', 'Standard', 'Fast', 'VeryFast', 'Continuous'];

export function parseBlockIndex(value) {
  if (!/^\d{1,20}$/.test(value.trim())) throw Error('Enter the decimal ICP Ledger block index.');
  const block = BigInt(value.trim());
  if (block > U64_MAX) throw Error('Block index is outside the ICP Ledger range.');
  return block;
}

export function formatLatency(value) {
  const ns = value?.[0];
  if (ns === undefined) return 'Unavailable';
  if (ns < 1_000n) return `${ns} ns`;
  if (ns < 1_000_000n) return `${(Number(ns) / 1_000).toFixed(2)} µs`;
  if (ns < 1_000_000_000n) return `${(Number(ns) / 1_000_000).toFixed(2)} ms`;
  return `${(Number(ns) / 1_000_000_000).toFixed(2)} s`;
}

export function formatCadence(cadence) {
  const mode = Object.keys(cadence.mode)[0];
  const seconds = cadence.delay_seconds[0];
  if (seconds === undefined) return 'Reserve Protection · suspended';
  if (seconds === 0n) return 'Continuous · no intentional wait';
  return `${mode === 'VeryFast' ? 'Very Fast' : mode} · ${seconds} s`;
}

function scopeName(canonical) {
  return canonical ? 'Canonical ICP reader' : 'Raw ICP admission reader';
}

function checkedSummary(summary, canonical) {
  const scope = canonical ? 'CanonicalIcp' : 'IcpAdmission';
  if (!Object.hasOwn(summary.scope, scope) || !/^[a-f0-9]{64}$/.test(summary.default_account)) {
    throw new ConfigurationMismatchError('The measurement scope or account could not be verified.');
  }
  return summary;
}

function freshness(summary) {
  const latest = summary.latest_success_ns[0];
  if (latest === undefined) return 'No successful sample yet.';
  const old = BigInt(Date.now()) * 1_000_000n - latest > 7_200_000_000_000n;
  return `${old ? 'Stale · ' : ''}Latest sample ${timestamp(latest)}.`;
}

function summaryLine(summary) {
  const stats = summary.rolling;
  const sampleText = `${stats.count} sample${stats.count === 1n ? '' : 's'}`;
  return `24 h average ${formatLatency(stats.mean_ns)} · Low ${formatLatency(stats.minimum_ns)} · High ${formatLatency(stats.maximum_ns)} · ${sampleText}`;
}

function unavailable(error) {
  return error instanceof ConfigurationMismatchError
    ? 'Configuration mismatch for the selected instance.'
    : 'Scheduled ICP processing latency is unavailable.';
}

function requests(doc, win, select, query) {
  const active = new Map();
  const timers = new Map();
  function cancel(key) {
    active.get(key)?.abort();
    active.delete(key);
    win.clearTimeout(timers.get(key));
    timers.delete(key);
  }
  function stop() { for (const key of new Set([...active.keys(), ...timers.keys()])) cancel(key); }
  async function run(key, action, success, failure, repeat) {
    cancel(key);
    if (doc.hidden) return;
    const entry = select();
    const controller = new AbortController();
    active.set(key, controller);
    try {
      const result = await query(entry, controller.signal, action);
      if (active.get(key) === controller && !doc.hidden) success(result);
    } catch (error) {
      if (active.get(key) === controller && !doc.hidden) failure(error);
    } finally {
      if (active.get(key) === controller) {
        active.delete(key);
        if (repeat && !doc.hidden && select()?.status === 'live') {
          timers.set(key, win.setTimeout(() => run(key, action, success, failure, repeat), repeat));
        }
      }
    }
  }
  return {run, cancel, stop};
}

export function initHomeLatency(doc, win, query = createLatencyClient()) {
  const output = doc.getElementById('latency-compact');
  const link = doc.getElementById('latency-detail-link');
  if (!output || !link) return null;
  let entry;
  const pending = requests(doc, win, () => entry, query);
  const refresh = () => {
    if (entry?.status !== 'live') return;
    pending.run('summary', async (actor, canonical) => checkedSummary(await actor.get_latency_summary(), canonical),
      summary => { output.textContent = `${summaryLine(summary)}. ${freshness(summary)} Fallback ${formatCadence(summary.cadence)}.`; },
      error => { output.textContent = unavailable(error); }, 60_000);
  };
  const visibility = () => { if (doc.hidden) pending.stop(); else refresh(); };
  doc.addEventListener('visibilitychange', visibility);
  return {
    select(instance) {
      pending.stop();
      entry = instance;
      link.href = `/latency?instance=${encodeURIComponent(entry.id)}`;
      output.textContent = entry.status === 'live' ? 'Loading scheduled ICP processing latency…' : 'Latency unavailable until launch.';
      refresh();
    },
    dispose() { pending.stop(); doc.removeEventListener('visibilitychange', visibility); },
  };
}

const SVG = 'http://www.w3.org/2000/svg';
function draw(doc, root, rows, first, last, cadence) {
  const svg = (name, attributes) => {
    const element = doc.createElementNS(SVG, name);
    for (const [key, value] of Object.entries(attributes)) element.setAttribute(key, value);
    return element;
  };
  const chart = svg('svg', {viewBox: '0 0 720 122', role: 'img', 'aria-label': cadence ? 'Configured cadence over time' : 'Average and range of daily scheduled latency'});
  const x = day => 12 + 696 * (day - first) / Math.max(1, last - first);
  const maximum = Math.max(1, ...rows.map(row => Number(row.measurement.distribution.maximum_ns[0] ?? 0n)));
  const y = value => 108 - 94 * Number(value) / maximum;
  chart.append(svg('line', {x1: 12, x2: 708, y1: 108, y2: 108, class: 'chart-axis'}));
  let previous;
  for (const row of rows) {
    const day = Number(row.utc_day);
    const {distribution, cadence: policy} = row.measurement;
    if (!cadence && !distribution.count) continue;
    const height = cadence ? 108 - 18 * modes.indexOf(Object.keys(policy.mode)[0]) : y(distribution.mean_ns[0]);
    if (previous && previous.day + 1 === day) {
      chart.append(svg('line', {x1: x(previous.day), x2: x(day), y1: previous.height, y2: height, class: 'chart-line'}));
    }
    if (!cadence) {
      chart.append(svg('line', {x1: x(day), x2: x(day), y1: y(distribution.minimum_ns[0]), y2: y(distribution.maximum_ns[0]), class: 'chart-range'}));
    }
    const point = svg('circle', {cx: x(day), cy: height, r: row.partial ? 4 : 2.5, class: row.partial ? 'chart-partial' : 'chart-point'});
    const title = svg('title', {});
    title.textContent = cadence ? `${date(day)} · ${formatCadence(policy)}` : `${date(day)} · ${formatLatency(distribution.mean_ns)} · ${distribution.count} samples`;
    point.append(title);
    chart.append(point);
    previous = {day, height};
  }
  root.replaceChildren(chart);
}

export function initLatencyPage(doc, win, {instances = INSTANCES, query = createLatencyClient()} = {}) {
  const $ = id => doc.getElementById(id);
  const select = $('latency-instance');
  const initial = new URLSearchParams(win.location.search).get('instance');
  for (const instance of instances) {
    const option = doc.createElement('option');
    option.value = instance.id; option.textContent = instance.name; select.append(option);
  }
  if (instances.some(e => e.id === initial)) select.value = initial;
  const entry = () => instances.find(e => e.id === select.value);
  const pending = requests(doc, win, entry, query);
  let end = dayNow(), lookupTimer, verified = false, selectionVersion = 0;
  const details = $('latency-demonstration');
  const fail = id => () => { $(id).textContent = 'Unavailable. Check the selected instance and try again.'; };

  function refresh() {
    pending.run('summary', async (actor, canonical) => ({summary: checkedSummary(await actor.get_latency_summary(), canonical), canonical}),
      ({summary, canonical}) => {
        verified = true;
        $('latency-rollup').textContent = summaryLine(summary);
        $('latency-freshness').textContent = freshness(summary);
        $('latency-scope').textContent = scopeName(canonical);
        $('latency-fallback').textContent = formatCadence(summary.cadence);
        $('latency-attempt').textContent = [
          summary.latest_attempt_ns[0] === undefined ? 'No automated test attempted.' : `Latest attempt ${timestamp(summary.latest_attempt_ns[0])}.`,
          summary.pending ? 'Waiting for the reader.' : '',
          summary.last_skip[0] ? `Last skip: ${Object.keys(summary.last_skip[0].reason)[0].replace(/([a-z])([A-Z])/g, '$1 $2').toLowerCase()}.` : '',
          summary.last_unmeasured[0] ? `Last unmeasured attempt reported ${timestamp(summary.last_unmeasured[0].at_ns)}.` : '',
        ].filter(Boolean).join(' ');
        $('latency-account').textContent = summary.default_account;
        $('latency-fee').textContent = summary.fee[0] ? `Last observed Ledger fee: ${summary.fee[0].e8s} e8s at ${timestamp(summary.fee[0].observed_at_ns)}.` : 'Ledger fee unavailable.';
        details.hidden = false;
      },
      error => {
        verified = false;
        details.hidden = true;
        cancelLookup();
        $('latency-rollup').textContent = unavailable(error);
        for (const id of ['latency-scope', 'latency-fallback', 'latency-freshness', 'latency-attempt']) {
          $(id).textContent = '';
        }
      }, 60_000);
  }

  function history() {
    const today = dayNow(), limit = Number($('latency-range').value);
    if (![30, 90, 365].includes(limit)) return;
    const first = Math.max(0, today - RETAINED_DAYS + 1, end - limit + 1);
    $('latency-older').disabled = first <= today - RETAINED_DAYS + 1;
    $('latency-newer').disabled = end >= today;
    $('latency-period').textContent = 'Loading history…';
    $('latency-history-rows').replaceChildren();
    $('latency-chart').replaceChildren();
    $('cadence-chart').replaceChildren();
    pending.run('history', actor => actor.get_latency_history(BigInt(first), limit), received => {
      const rows = received.filter(row => row.utc_day >= BigInt(first) && row.utc_day <= BigInt(end));
      $('latency-period').textContent = `${date(first)} to ${date(end)} UTC${rows.length ? '' : ' · No retained days'}`;
      draw(doc, $('latency-chart'), rows, first, end, false);
      draw(doc, $('cadence-chart'), rows, first, end, true);
      const byDay = new Map(rows.map(row => [Number(row.utc_day), row]));
      const body = $('latency-history-rows');
      for (let day = first; day <= end; day++) {
        const tr = doc.createElement('tr');
        const row = byDay.get(day);
        const stats = row?.measurement.distribution;
        const values = [`${date(day)}${day === today ? ' (partial)' : ''}`, stats?.count?.toString() ?? '—',
          formatLatency(stats?.mean_ns), formatLatency(stats?.minimum_ns), formatLatency(stats?.maximum_ns),
          row ? formatCadence(row.measurement.cadence) : 'Unavailable'];
        for (const value of values) { const cell = doc.createElement('td'); cell.textContent = value; tr.append(cell); }
        body.append(tr);
      }
    }, fail('latency-period'));
  }

  function cancelLookup() {
    win.clearTimeout(lookupTimer);
    pending.cancel('demo');
  }
  $('latency-lookup').addEventListener('submit', event => {
    event.preventDefault();
    cancelLookup();
    if (!verified || doc.hidden) return;
    let block;
    try { block = parseBlockIndex($('latency-block').value); }
    catch (error) { $('latency-result').textContent = error.message; return; }
    $('latency-result').textContent = 'Looking up retained processing evidence…';
    const until = Date.now() + 120_000;
    function lookup() {
      pending.run('demo', actor => actor.get_demo_result(block), ([result]) => {
        $('latency-result').textContent = result
          ? `Block ${result.block_index} · Recorded ${timestamp(result.block_timestamp_ns)} · Processed ${timestamp(result.processed_at_ns)} · Approximate delay ${formatLatency(result.observed_delay_ns)}.`
          : 'No retained measurement is available for this block.';
        if (!result && Date.now() < until) lookupTimer = win.setTimeout(lookup, 12_000);
      }, fail('latency-result'));
    }
    lookup();
  });
  $('latency-block').addEventListener('input', () => { cancelLookup(); $('latency-result').textContent = ''; });
  $('latency-copy').addEventListener('click', async () => {
    if (!verified || details.hidden) return;
    const version = selectionVersion;
    let message = 'Copied.';
    try { await win.navigator.clipboard.writeText($('latency-account').textContent); }
    catch { message = 'Select and copy the account identifier.'; }
    if (version === selectionVersion && verified) $('latency-copy-status').textContent = message;
  });
  $('latency-range').addEventListener('change', () => { end = dayNow(); history(); });
  $('latency-older').addEventListener('click', () => { end -= Number($('latency-range').value); history(); });
  $('latency-newer').addEventListener('click', () => { end = Math.min(dayNow(), end + Number($('latency-range').value)); history(); });

  function reload() {
    selectionVersion++;
    pending.stop();
    cancelLookup();
    verified = false;
    details.hidden = true;
    $('latency-scope').textContent = '';
    $('latency-fallback').textContent = '';
    $('latency-freshness').textContent = '';
    $('latency-attempt').textContent = '';
    $('latency-result').textContent = '';
    $('latency-copy-status').textContent = '';
    if (entry()?.status !== 'live') {
      $('latency-rollup').textContent = 'Latency unavailable until launch.';
      $('latency-period').textContent = 'History unavailable until launch.';
      $('latency-history-rows').replaceChildren();
      $('latency-chart').replaceChildren();
      $('cadence-chart').replaceChildren();
      $('latency-older').disabled = true;
      $('latency-newer').disabled = true;
      return;
    }
    $('latency-rollup').textContent = 'Verifying selected instance…';
    refresh();
    history();
  }
  select.addEventListener('change', () => { end = dayNow(); reload(); });
  doc.addEventListener('visibilitychange', () => {
    if (doc.hidden) { pending.stop(); cancelLookup(); }
    else reload();
  });
  win.addEventListener('pagehide', () => { pending.stop(); cancelLookup(); });
  win.addEventListener('pageshow', event => { if (event.persisted) reload(); });
  reload();
}
