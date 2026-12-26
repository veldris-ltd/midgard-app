/* A connected console's lights. [NFR-PRV-1] */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { connectedSeals } from './seals.ts';

test('the air-gap light is green only for a server that found no way out', () => {
  assert.deepEqual(connectedSeals('isolated'), [['online', 'AIR-GAP', false]]);
  for (const state of ['open', 'unknown'] as const) {
    for (const [status] of connectedSeals(state)) assert.ok(status === 'warn' || status === 'offline', state);
  }
});
