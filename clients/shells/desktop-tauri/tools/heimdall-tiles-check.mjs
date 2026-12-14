// Heimdall's MAP and 3D views in the running app, checked over WebView2's DevTools port:
// the public map tiles load (counted by host) under the window's CSP, with no violation
// or console error, and a screenshot of each view is written. It needs the network (the
// three tile hosts). Run as webview-check.mjs is, then:
//
//   node clients/shells/desktop-tauri/tools/heimdall-tiles-check.mjs 9223 <out-dir> [map,3d]
//
// [FR-H-1] [NFR-PRV-1] [RF-CL-5]
// Drive the running Midgard app over WebView2's DevTools port: sign in, open Heimdall's
// MAP then 3D view, count tile responses by host, collect console errors and CSP
// violations, and take a screenshot of each view.
import { writeFileSync } from 'node:fs';

const PORT = process.argv[2] ?? '9223';
const OUT = process.argv[3] ?? '.';
const targets = await (await fetch(`http://127.0.0.1:${PORT}/json`)).json();
const page = targets.find((t) => t.type === 'page');
if (!page) throw new Error('no page target');
const ws = new WebSocket(page.webSocketDebuggerUrl);
await new Promise((r) => ws.addEventListener('open', r, { once: true }));
let id = 0;
const pending = new Map();
const events = [];
ws.addEventListener('message', (m) => {
  const msg = JSON.parse(m.data);
  if (msg.id && pending.has(msg.id)) {
    pending.get(msg.id)(msg);
    pending.delete(msg.id);
  } else if (msg.method) events.push(msg);
});
const send = (method, params = {}) =>
  new Promise((resolve) => {
    const i = ++id;
    pending.set(i, resolve);
    ws.send(JSON.stringify({ id: i, method, params }));
  });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const evaluate = async (expr) =>
  (await send('Runtime.evaluate', { expression: expr, awaitPromise: true, returnByValue: true })).result;

await send('Network.enable');
await send('Runtime.enable');
await send('Log.enable');
await send('Page.enable');

const signed = await evaluate(
  `window.__TAURI_INTERNALS__.invoke('personas').then(p => window.__TAURI_INTERNALS__.invoke('sign_in', { persona: p[1].id })).then(s => s.persona.id)`,
);
console.log('signed in:', JSON.stringify(signed?.result?.value ?? signed));

for (const view of (process.argv[4] ? process.argv[4].split(',') : ['map', '3d'])) {
  events.length = 0;
  await evaluate(`localStorage.setItem('mg-heimdall-view', '${view}')`);
  await send('Page.addScriptToEvaluateOnNewDocument', { source: `window.__csp=[];document.addEventListener('securitypolicyviolation',e=>window.__csp.push(e.violatedDirective+' '+e.sourceFile+':'+e.lineNumber+':'+e.columnNumber+' '+(e.sample||'').slice(0,60)))` });
  await send('Page.navigate', { url: 'http://tauri.localhost/heimdall/index.html#/' });
  await sleep(6000);
  const label = view === 'map' ? 'MAP' : '3D';
  const sw = await evaluate(`(() => { const b = [...document.querySelectorAll('[aria-label="Picture view"] button')].find(x => x.textContent.trim() === '${label}'); if (b) { b.click(); return 'view ${label}'; } return 'no ${label} button'; })()`);
  console.log(view, sw?.result?.value);
  await sleep(4000);
  const clicked = await evaluate(`(() => { const b = [...document.querySelectorAll('button')].find(x => x.textContent.trim() === 'UK & IRELAND'); if (b) { b.click(); return 'clicked UK & IRELAND'; } return 'no region button'; })()`);
  console.log(view, clicked?.result?.value);
  await sleep(6000);
  if (view === '3d') {
    const sat = await evaluate(`(() => { const b = [...document.querySelectorAll('button')].find(x => x.textContent.trim() === 'SATELLITE'); if (b) { b.click(); return 'clicked SATELLITE'; } return 'no SATELLITE'; })()`);
    console.log(sat?.result?.value);
  }
  await sleep(8000);
  const csp = await evaluate(`JSON.stringify([...new Set(window.__csp)].slice(0,10))`);
  console.log('csp violations:', csp?.result?.value);
  const byHost = {};
  const failed = [];
  for (const e of events) {
    if (e.method === 'Network.responseReceived') {
      const u = new URL(e.params.response.url);
      if (u.protocol === 'https:') {
        const k = `${u.host} ${e.params.response.status}`;
        byHost[k] = (byHost[k] ?? 0) + 1;
      }
    }
    if (e.method === 'Network.loadingFailed') failed.push(`${e.params.errorText} ${e.params.blockedReason ?? ''}`);
  }
  const problems = events
    .filter(
      (e) =>
        (e.method === 'Log.entryAdded' && e.params.entry.level === 'error') ||
        (e.method === 'Runtime.consoleAPICalled' && e.params.type === 'error') ||
        e.method === 'Runtime.exceptionThrown',
    )
    .map((e) =>
      e.method === 'Log.entryAdded'
        ? e.params.entry.text
        : e.method === 'Runtime.exceptionThrown'
          ? e.params.exceptionDetails.exception?.description ?? e.params.exceptionDetails.text
          : e.params.args.map((a) => a.value ?? a.description).join(' '),
    );
  const shot = await send('Page.captureScreenshot', { format: 'png' });
  writeFileSync(`${OUT}/heimdall-${view}.png`, Buffer.from(shot.result.data, 'base64'));
  console.log(`== ${view}`);
  console.log('tile responses:', JSON.stringify(byHost));
  console.log('failed loads:', JSON.stringify([...new Set(failed)].slice(0, 8)));
  console.log('errors:', JSON.stringify([...new Set(problems)].slice(0, 8)));
}
await evaluate(`window.__TAURI_INTERNALS__.invoke('lock')`);
ws.close();
