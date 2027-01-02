/* A connected console's lights. [NFR-PRV-1] */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { clearanceBanner, connectedSeals } from './seals.ts';

test('the air-gap light is green only for a server that found no way out', () => {
  assert.deepEqual(connectedSeals('isolated'), [['online', 'AIR-GAP', false]]);
  for (const state of ['open', 'unknown'] as const) {
    for (const [status] of connectedSeals(state)) assert.ok(status === 'warn' || status === 'offline', state);
  }
});

/** [NFR-SEC-2] */
test('the banner is bounded by the signed-in clearance, and an unknown one is the highest', () => {
  assert.deepEqual(clearanceBanner('restricted'), { level: 'restricted', text: 'UP TO RESTRICTED' });
  assert.deepEqual(clearanceBanner('open'), { level: 'open', text: 'OPEN' });
  assert.equal(clearanceBanner('something else').level, 'confidential');
});
