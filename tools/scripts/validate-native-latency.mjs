import assert from 'node:assert/strict';
import {createServer} from 'node:http';
import {mkdir, readFile} from 'node:fs/promises';
import {join} from 'node:path';
import {fileURLToPath} from 'node:url';
import {build} from 'esbuild';
import {chromium} from 'playwright';
import {canonicalAccount, genericAccount} from '../../canisters/frontend/test/latency-accounts.mjs';

const root = fileURLToPath(new URL('../../canisters/frontend/public/', import.meta.url));
const screenshots = process.argv[2];
if (screenshots) await mkdir(screenshots, {recursive:true});
const {outputFiles} = await build({stdin: {resolveDir:root, contents:`
import {initLatencyPage} from './latency-view.js';
import {canonicalAccount, canonicalBackend, genericAccount, genericBackend} from '../test/latency-accounts.mjs';
const today = BigInt(Math.floor(Date.now()/86400000));
let now = BigInt(Date.now()) * 1000000n;
const timers = {set:window.setTimeout.bind(window), clear:window.clearTimeout.bind(window)};
const summaryTimer = -1;
let refresh, historyRequests = 0, wrongAccount = false;
window.setTimeout = (callback, delay) => {
  if (delay !== 60000) return timers.set(callback, delay);
  refresh = callback;
  return summaryTimer;
};
window.clearTimeout = id => {
  if (id === summaryTimer) refresh = undefined;
  else timers.clear(id);
};
window.fixture = {
  historyRequests: () => historyRequests,
  refresh(change) {
    if (change === 'new') {
      rows.at(-1).measurement.distribution = stats(9, 1.1, 0.54, 1.79);
      now++;
    }
    if (change === 'mismatch') wrongAccount = true;
    refresh();
  },
};
const ns = val => BigInt(Math.round(val*1000000000));
const stats = (count, mean, min, max) => ({count:BigInt(count), mean_ns:[ns(mean)], minimum_ns:[ns(min)], maximum_ns:[ns(max)]});
const cadence = (mode, delay) => ({mode:{[mode]:null},delay_seconds:delay === null ? [] : [BigInt(delay)]});
const rows = [[17, 2.4], [16, 2.9], [15, 2.1], [8, 1.7], [7, 2.2], [6, 1.8], [5, 2.1], [4, 1.5], [3, 1.7], [2, 1.3], [1, 1.15], [0, 1.08]]
  .map(([ago,average]) => ({utc_day:today-BigInt(ago),partial: ago === 0, measurement:{
    distribution:stats(ago === 0 ? 8 : 23, average, average*0.52, average*1.6),
    cadence: ago > 7 ? cadence('ReserveProtection', null) : ago > 4 ? cadence('VeryFast',10) : cadence('Continuous',0)
  }}));
const summary = canonical => ({
  scope: canonical ? {CanonicalIcp:null} : {IcpAdmission:null},
  default_account:canonical && !wrongAccount ? canonicalAccount : genericAccount, rolling:stats(23,1.08,0.54,1.79), latest_success_ns:[now], latest_attempt_ns:[now],
  pending:false, last_skip:[], last_unmeasured:[], cadence:cadence('Continuous',0), fee:[{e8s:10000n,observed_at_ns:now}]
});
const instances = [{id:'icp',name:'ICP',status:'live',backendCanisterId:canonicalBackend},{id:'generic',name:'Generic example',status:'live',backendCanisterId:genericBackend},{id:'planned',name:'Planned example',status:'planned'}];
initLatencyPage(document,window,{instances,query:async(entry, signal, action)=>{
  const canonical = entry.id === 'icp';
  return action({
    get_latency_summary: async () => summary(canonical),
    get_latency_history: async (first, limit) => { historyRequests++; return rows.filter(row=>row.utc_day >= first).slice(0,limit); },
    get_demo_result: async block => block === 18446744073709551615n ? [{block_index:block,block_timestamp_ns:now-1000000000n,processed_at_ns:now,observed_delay_ns:[1000000000n]}] : [],
  }, canonical);
}});
`},bundle:true,platform:'browser',write:false});

const routes = {'/latency':['latency.html','text/html'],'/styles.css':['styles.css','text/css'],'/app.bundle.js':[null,'application/javascript'],'/favicon.ico':['favicon.ico','image/x-icon']};
const server = createServer(async (req,res) => {
  const route = routes[new URL(req.url,'http://127.0.0.1').pathname];
  if (!route) {res.writeHead(404).end(); return;}
  res.setHeader('Content-Type',route[1]);
  res.end(route[0] ? await readFile(join(root,route[0])) : outputFiles[0].contents);
});
await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve));
let browser;
try {
  browser = await chromium.launch({args:['--no-sandbox']});
  for (const [size,width,height] of [['desktop',1440,1000],['mobile',390,844],['landscape',844,390],['narrow',320,568]]) {
    const context = await browser.newContext({viewport:{width,height},reducedMotion:'reduce',permissions:['clipboard-read','clipboard-write']});
    const page = await context.newPage();
    await page.goto(`http://127.0.0.1:${server.address().port}/latency`);
    await page.getByText(/24 h average 1.08 s/).waitFor();
    assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth),width);
    assert.equal(await page.locator('#latency-chart .chart-partial').count(),1);
    assert.equal(await page.locator('#latency-chart .chart-line').count(),10);
    assert.equal(await page.locator('#latency-chart .chart-range').count(),12);
    assert.equal(await page.locator('#cadence-chart .chart-line').count(),0);
    assert.match((await page.locator('#latency-chart .chart-value').allTextContents()).join(' '), /0 ns .* s/);
    assert.match((await page.locator('#cadence-chart .chart-value').allTextContents()).join(' '), /Reserve · suspended.*Standard · 10 min.*Continuous · 0 s/);
    assert.equal(await page.locator('#latency-chart .chart-date').count(),3);
    for (const chart of ['#latency-chart','#cadence-chart']) {
      const overlaps = await page.locator(chart).evaluate(node => {
        const svg = node.querySelector('svg').getBoundingClientRect();
        const labels = [...node.querySelectorAll('text')].map(label => label.getBoundingClientRect());
        const names = [...node.querySelectorAll('text')].map(label => label.textContent);
        return labels.flatMap((label, i) => {
          const issues = [];
          if (label.left < svg.left || label.right > svg.right || label.height < 9) issues.push(names[i]);
          labels.slice(0, i).forEach((other, j) => {
            if (label.left < other.right && label.right > other.left &&
                label.top < other.bottom && label.bottom > other.top) issues.push([names[i], names[j]]);
          });
          return issues;
        });
      });
      assert.deepEqual(overlaps, [], `${size} ${chart} labels fit without overlap`);
    }
    await page.locator('#latency-copy').focus();
    await page.keyboard.press('Enter');
    assert.equal(await page.evaluate(()=>navigator.clipboard.readText()),canonicalAccount);
    await page.locator('#latency-block').fill('18446744073709551615');
    await page.getByRole('button',{name:'Look up result'}).click();
    await page.getByText(/Block 18446744073709551615/).waitFor();
    if (screenshots && size !== 'narrow') await page.screenshot({path:join(screenshots, `${size}-fixture.png`),fullPage:true});
    await page.locator('#latency-block').fill('1');
    await page.getByRole('button',{name:'Look up result'}).click();
    await page.getByText(/No retained measurement/).waitFor();
    await page.getByText('Daily data table',{exact:true}).click();
    const count = page.locator('#latency-history-rows tr:last-child td:nth-child(2)');
    await count.getByText('8',{exact:true}).waitFor();
    await page.evaluate(() => window.fixture.refresh());
    assert.equal(await page.evaluate(() => window.fixture.historyRequests()),1);
    await page.evaluate(() => window.fixture.refresh('new'));
    await count.getByText('9',{exact:true}).waitFor();
    assert.equal(await page.evaluate(() => window.fixture.historyRequests()),2);
    await page.getByRole('button',{name:'Older'}).click();
    await page.getByText(/No retained days/).waitFor();
    assert.equal(await page.locator('#latency-chart .chart-empty').textContent(),'No samples');
    const older = await page.locator('#latency-period').textContent();
    await page.evaluate(() => window.fixture.refresh('new'));
    assert.equal(await page.evaluate(() => window.fixture.historyRequests()),3);
    assert.equal(await page.locator('#latency-period').textContent(),older);
    await page.getByRole('button',{name:'Newer'}).click();
    await page.evaluate(() => window.fixture.refresh('mismatch'));
    await page.getByText('Configuration mismatch for the selected instance.').waitFor();
    assert.equal(await page.locator('#latency-account').textContent(),'');
    assert.equal(await page.locator('#latency-copy').isDisabled(),true);
    await page.locator('#latency-copy').dispatchEvent('click');
    assert.equal(await page.evaluate(() => navigator.clipboard.readText()),canonicalAccount);
    await page.getByRole('combobox',{name:'Instance'}).selectOption('generic');
    await page.getByText('Raw ICP admission reader').waitFor();
    assert.equal(await page.locator('#latency-account').textContent(),genericAccount);
    await page.getByRole('combobox',{name:'Instance'}).selectOption('planned');
    await page.getByText('Latency unavailable until launch.').waitFor();
    assert.equal(await page.locator('#latency-demonstration').isVisible(),false);
    await context.close();
    console.log(`${size} ${width}×${height}: chart scale and gaps, keyboard copy, account mismatch, uint64 lookup, missing data, current-day refresh, pagination and scope passed`);
  }
} finally {
  await browser?.close();
  await new Promise(resolve=>server.close(resolve));
}
