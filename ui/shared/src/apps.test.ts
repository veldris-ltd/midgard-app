import assert from 'node:assert/strict';
import { test } from 'node:test';
import { HANDOVER_MS, appHref, handOver, takeOver, withdraw } from './apps.ts';

function store() {
  const kept = new Map<string, string>();
  return {
    kept,
    getItem: (k: string) => kept.get(k) ?? null,
    setItem: (k: string, v: string) => void kept.set(k, v),
    removeItem: (k: string) => void kept.delete(k),
  };
}

test('each app is found from the others, wherever the site is served', () => {
  const site = 'https://midgard.example.org';
  assert.equal(appHref('midgard', 'heimdall', `${site}/#/data?q=1`), `${site}/heimdall/`);
  assert.equal(appHref('midgard', 'mimir', `${site}/index.html`), `${site}/mimir/`);
  assert.equal(appHref('heimdall', 'mimir', `${site}/heimdall/#/workflows`), `${site}/mimir/`);
  assert.equal(appHref('mimir', 'midgard', `${site}/mimir/index.html`), `${site}/`);
  assert.equal(appHref('heimdall', 'midgard', `${site}/under/heimdall/`), `${site}/under/`);
  // Run by itself, Heimdall has no site around it.
  assert.equal(appHref('heimdall', 'midgard', 'http://localhost:5174/'), null);
});

test('a session is handed over once, to the app it was left for [VLD-ANB-MIDGARD-0021]', () => {
  const s = store();
  assert.equal(takeOver(s, 'mimir', 1000), null);
  handOver(s, 'secret', 'mimir', 1000);
  assert.equal(takeOver(s, 'mimir', 1500), 'secret');
  assert.equal(s.kept.size, 0);
  assert.equal(takeOver(s, 'mimir', 1500), null);

  // For another app, too late, from the future, or not ours: erased, not used.
  handOver(s, 'secret', 'mimir', 1000);
  assert.equal(takeOver(s, 'heimdall', 1500), null);
  assert.equal(s.kept.size, 0);
  handOver(s, 'secret', 'mimir', 1000);
  assert.equal(takeOver(s, 'mimir', 1001 + HANDOVER_MS), null);
  handOver(s, 'secret', 'mimir', 1000);
  assert.equal(takeOver(s, 'mimir', 999), null);
  s.setItem('mg-handover', 'not json');
  assert.equal(takeOver(s, 'mimir', 1500), null);
  assert.equal(s.kept.size, 0);

  handOver(s, 'secret', 'mimir', 1000);
  withdraw(s);
  assert.equal(s.kept.size, 0);
});
