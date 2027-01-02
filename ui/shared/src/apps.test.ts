import assert from 'node:assert/strict';
import { test } from 'node:test';
import { HANDOVER_MS, NOT_YET, WEB_APPS, appHref, handOver, isWebApp, takeOver, withdraw } from './apps.ts';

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
  assert.equal(appHref('forge', 'bifrost', `${site}/forge/#/schedules`), `${site}/bifrost/`);
  // Run by itself, Heimdall has no site around it.
  assert.equal(appHref('heimdall', 'midgard', 'http://localhost:5174/'), null);
});

test('the apps that cannot be opened are named, with why, and are never links [RC-37]', () => {
  assert.deepEqual(NOT_YET.map((a) => a.id), ['gungnir', 'forseti']);
  for (const { id, why } of NOT_YET) {
    assert.ok(!isWebApp(id), id);
    assert.ok(why);
  }
  assert.equal(new Set([...WEB_APPS, ...NOT_YET.map((a) => a.id)]).size, WEB_APPS.length + NOT_YET.length);
});

test('a code is handed over once, to the app it was left for [AC-RF-IAM-2d] [VLD-ANB-MIDGARD-0021]', () => {
  const s = store();
  assert.equal(takeOver(s, 'mimir', 1000), null);
  handOver(s, 'code', 'mimir', 1000);
  assert.equal(takeOver(s, 'mimir', 1500), 'code');
  assert.equal(s.kept.size, 0);
  assert.equal(takeOver(s, 'mimir', 1500), null);

  // For another app, too late, from the future, or not ours: erased, not used.
  handOver(s, 'code', 'mimir', 1000);
  assert.equal(takeOver(s, 'heimdall', 1500), null);
  assert.equal(s.kept.size, 0);
  handOver(s, 'code', 'mimir', 1000);
  assert.equal(takeOver(s, 'mimir', 1001 + HANDOVER_MS), null);
  handOver(s, 'code', 'mimir', 1000);
  assert.equal(takeOver(s, 'mimir', 999), null);
  // A page that is none of them erases it too.
  handOver(s, 'code', 'mimir', 1000);
  assert.equal(takeOver(s, undefined, 1500), null);
  assert.equal(s.kept.size, 0);
  s.setItem('mg-handover', 'not json');
  assert.equal(takeOver(s, 'mimir', 1500), null);
  assert.equal(s.kept.size, 0);

  handOver(s, 'code', 'mimir', 1000);
  withdraw(s);
  assert.equal(s.kept.size, 0);
});
