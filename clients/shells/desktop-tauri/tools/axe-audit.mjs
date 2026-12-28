// The Windows client's accessibility audit (RT-49 / RC-49): axe-core in the running
// app's own WebView2, over its DevTools port, on every page a user reaches: set-up (on a
// fresh runner), sign-in, setting up a server (where the build offers it), the sample
// personas, each of the six consoles, Heimdall's MAP and 3D views, and Your Data. As the
// web audit does, every page renders at 200% text with reduced motion. [FR-C-3] [AC-C-11] [RC-49]
//
// Usage (tauri-webview-axe.sh starts the app first, with MIDGARD_NO_PROMPT=1 in a debug
// build, so no Windows Hello prompt waits on a runner that has none):
//   node axe-audit.mjs --port 9223 --axe <axe.min.js> --report <json>
//
// Prints the failed affordances, space-separated, on stdout (nothing when all pass) for
// record-audit.sh; writes the device ("WebView2 <version>") beside the report; exits
// non-zero, printing nothing, when the app could not be audited at all.
import { readFileSync, writeFileSync } from 'node:fs';
import { AFFORDANCE_TAGS, AXE_TAGS, affordanceResults } from '../../tools/axe-affordances.mjs';

function arg(name, def) {
  const i = process.argv.indexOf(`--${name}`);
  return i >= 0 && i + 1 < process.argv.length ? process.argv[i + 1] : def;
}
const port = arg('port', '9223');
const axeSource = readFileSync(arg('axe'), 'utf8');
const reportPath = arg('report', 'shell-audit/desktop-tauri.json');
const log = (...a) => console.error('axe-audit:', ...a);

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function target() {
  for (let i = 0; i < 60; i++) {
    try {
      const pages = await (await fetch(`http://127.0.0.1:${port}/json`)).json();
      const page = pages.find((t) => t.type === 'page');
      if (page) return page;
    } catch {
      // the app is still starting
    }
    await sleep(1000);
  }
  throw new Error(`no WebView2 page on port ${port} after 60 s`);
}

const page = await target().catch((e) => {
  log(e.message);
  process.exit(1);
});
const version = await (await fetch(`http://127.0.0.1:${port}/json/version`)).json().catch(() => ({}));
const ws = new WebSocket(page.webSocketDebuggerUrl);
await new Promise((r, j) => {
  ws.addEventListener('open', r, { once: true });
  ws.addEventListener('error', j, { once: true });
});
let id = 0;
const pending = new Map();
ws.addEventListener('message', (m) => {
  const msg = JSON.parse(m.data);
  if (msg.id && pending.has(msg.id)) {
    pending.get(msg.id)(msg);
    pending.delete(msg.id);
  }
});
const send = (method, params = {}) =>
  new Promise((res) => {
    const i = ++id;
    pending.set(i, res);
    ws.send(JSON.stringify({ id: i, method, params }));
  });
const ev = async (expression) => {
  const r = await send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
  if (r.result?.exceptionDetails) throw new Error(r.result.exceptionDetails.exception?.description ?? 'evaluation failed');
  return r.result?.result?.value;
};
const text = async () => ((await ev('document.body.innerText')) ?? '').replace(/\s+/g, ' ');
const click = (label) =>
  ev(`(() => { const b = [...document.querySelectorAll('button,a')].find(x => x.textContent.trim() === ${JSON.stringify(label)} && !x.disabled); if (!b) return false; b.click(); return true; })()`);
// Navigate, then wait until that page is the one showing and has rendered (a console
// reads through the core before it draws), and give it a moment to settle.
const go = async (path) => {
  await send('Page.navigate', { url: `http://tauri.localhost/${path}` });
  const want = `/${path.split('#')[0]}`;
  for (let i = 0; i < 60; i++) {
    await sleep(500);
    const ready = await ev(
      `location.pathname === ${JSON.stringify(want)} && document.readyState === 'complete' && (document.getElementById('root')?.childElementCount ?? 0) > 0`,
    ).catch(() => false);
    if (ready) break;
  }
  await sleep(3000);
};

await send('Page.enable');
await send('Runtime.enable');
// Large text and reduced motion on every page, as the web audit renders the web shell.
await send('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-reduced-motion', value: 'reduce' }] });
await send('Page.addScriptToEvaluateOnNewDocument', { source: "document.documentElement.style.fontSize = '200%';" });
await send('Page.reload');
await sleep(3000);

const violations = new Map();
const audited = [];
async function audit(name) {
  await ev(`document.documentElement.style.fontSize = '200%'`);
  // The page settles at that size (the consoles re-check their scrolling regions).
  await sleep(1000);
  if (!(await ev('typeof axe !== "undefined"'))) await ev(axeSource + '\n;true');
  const r = await ev(`axe.run(document, { runOnly: { type: 'tag', values: ${JSON.stringify(AXE_TAGS)} } }).then(r => r.violations.map(v => ({ id: v.id, impact: v.impact, help: v.help, nodes: v.nodes.slice(0, 5).map(n => n.target.join(' ')) })))`);
  audited.push({ page: name, violations: r });
  for (const v of r) violations.set(v.id, [...(violations.get(v.id) ?? []), name]);
  log(`${name}: ${r.length ? r.map((v) => v.id).join(', ') : 'no violations'}`);
}

try {
  let t = await text();
  if (t.includes('Set up this device')) {
    await audit('set up this device');
    await click('Set up');
    await sleep(2500);
    t = await text();
  }
  if (t.includes('Signed in as')) {
    await click('Continue');
    await sleep(4000);
    await click('Lock');
    await sleep(2500);
  }
  await audit('sign in');
  if (await click('Set up a server on this computer')) {
    await sleep(1500);
    await audit('set up a server');
    // Only a computer that can run a server is offered the next step.
    if (await click('Continue')) {
      await sleep(500);
      await audit('prepare this computer');
      await click('Back');
      await sleep(500);
    }
    await click('Back to sign in');
    await sleep(500);
  }
  await click('Explore the sample workspace');
  await sleep(1500);
  await audit('sample personas');
  await click('Sign in');
  await sleep(6000);
  for (const product of ['midgard', 'forge', 'mimir', 'bifrost', 'admin']) {
    await go(`${product}/index.html`);
    await audit(product);
  }
  // Heimdall remembers its last view: each of the three is chosen in turn.
  await go('heimdall/index.html');
  for (const view of ['2D', 'MAP', '3D']) {
    if (!(await click(view))) throw new Error(`Heimdall's ${view} view could not be chosen`);
    await sleep(5000);
    await audit(`heimdall ${view}`);
  }
  await go('index.html#your-data');
  await audit('your data');
  await go('midgard/index.html');
  await click('Lock');
  await sleep(1500);
} catch (e) {
  log(`the app could not be walked: ${e.message}`);
  ws.close();
  process.exit(1);
}
ws.close();

const device = `WebView2 ${String(version.Browser ?? '').replace(/^Edg\//, '') || '(version unknown)'}`;
writeFileSync(reportPath, JSON.stringify({ device, axe: version.axe, pages: audited }, null, 2));
writeFileSync(reportPath.replace(/\.json$/, '.device'), device);
const measured = affordanceResults([...violations.keys()]);
const failed = Object.keys(AFFORDANCE_TAGS).filter((a) => measured[a] === 'fail');
for (const [rule, pages] of violations) log(`violation ${rule} on: ${[...new Set(pages)].join(', ')}`);
log(`${audited.length} pages audited on ${device}; failed affordances: ${failed.join(' ') || 'none'}`);
console.log(failed.join(' '));
