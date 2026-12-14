// The six consoles in the running app, checked over WebView2's DevTools port: each page
// renders, raises no console error and violates no CSP directive. A manual check, not
// CI's (it drives the real window). [FR-C-1] [RF-CL-5] [AC-RF-CL-5b]
//
//   $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = '--remote-debugging-port=9223 --remote-debugging-address=127.0.0.1'
//   clients\shells\desktop-tauri\target\debug\midgard.exe      (then, in another shell)
//   node clients/shells/desktop-tauri/tools/webview-check.mjs 9223 [persona]
//
// The port is bound to loopback and exists only while the variable is set; never set it
// for a build that is distributed.
const PORT = process.argv[2] ?? '9223';
const targets = await (await fetch(`http://127.0.0.1:${PORT}/json`)).json();
const page = targets.find((t) => t.type === 'page');
const ws = new WebSocket(page.webSocketDebuggerUrl);
await new Promise((r) => ws.addEventListener('open', r, { once: true }));
let id = 0; const pending = new Map(); const events = [];
ws.addEventListener('message', (m) => { const msg = JSON.parse(m.data); if (msg.id && pending.has(msg.id)) { pending.get(msg.id)(msg); pending.delete(msg.id); } else if (msg.method) events.push(msg); });
const send = (method, params = {}) => new Promise((res) => { const i = ++id; pending.set(i, res); ws.send(JSON.stringify({ id: i, method, params })); });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const evaluate = async (e) => (await send('Runtime.evaluate', { expression: e, awaitPromise: true, returnByValue: true })).result?.result?.value;
await send('Runtime.enable'); await send('Log.enable'); await send('Page.enable');
await send('Page.addScriptToEvaluateOnNewDocument', { source: `window.__csp=[];document.addEventListener('securitypolicyviolation',e=>window.__csp.push(e.violatedDirective+' '+e.blockedURI))` });
console.log('signed in:', await evaluate(`window.__TAURI_INTERNALS__.invoke('sign_in', { persona: ${JSON.stringify(process.argv[3] ?? 'k.osei')} }).then(s => s.persona.id)`));
for (const p of ['midgard', 'heimdall', 'forge', 'mimir', 'bifrost', 'admin']) {
  events.length = 0;
  await send('Page.navigate', { url: `http://tauri.localhost/${p}/index.html#/` });
  await sleep(5000);
  const csp = await evaluate(`JSON.stringify([...new Set(window.__csp)])`);
  const text = await evaluate(`document.body.innerText.length`);
  const alerts = await evaluate(`JSON.stringify([...document.querySelectorAll('[role=alert]')].map(a => a.textContent.trim().slice(0, 80)).filter(Boolean))`);
  const errs = [...new Set(events.filter((e) => (e.method === 'Log.entryAdded' && e.params.entry.level === 'error') || e.method === 'Runtime.exceptionThrown' || (e.method === 'Runtime.consoleAPICalled' && e.params.type === 'error')).map((e) => (e.params.entry?.text ?? e.params.exceptionDetails?.exception?.description ?? e.params.args?.map((a) => a.value ?? a.description).join(' ') ?? '').slice(0, 160)))];
  console.log(`${p}: text=${text} csp=${csp} alerts=${alerts} errors=${JSON.stringify(errs)}`);
}
await evaluate(`window.__TAURI_INTERNALS__.invoke('lock')`);
ws.close();
