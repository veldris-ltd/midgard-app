/* The globe's tile cache is held to a byte limit, as the map's is. [FR-H-1] */
import { test } from 'node:test';
import assert from 'node:assert/strict';

import { LruCache } from './cache.ts';
import { GLOBE_CACHE_BYTES, weighGlobeTile } from './globeCache.ts';

test('a height grid weighs its array; an imagery bitmap its pixels', () => {
  assert.equal(weighGlobeTile({ size: 512, data: new Float32Array(512 * 512) }), 1024 * 1024);
  assert.equal(weighGlobeTile({ width: 256, height: 256 }), 256 * 1024);
  assert.equal(weighGlobeTile(null), 0);
  assert.equal(weighGlobeTile('x'), 0);
});

test('512-px terrain tiles stop at the byte limit, not at the 256-entry cap', () => {
  const cache = new LruCache<unknown>(256, () => {}, { maxWeight: GLOBE_CACHE_BYTES, weigh: weighGlobeTile });
  for (let i = 0; i < 200; i++) cache.set(`t${i}`, { size: 512, data: new Float32Array(512 * 512) });
  assert.ok(cache.weight <= GLOBE_CACHE_BYTES, String(cache.weight));
  assert.equal(GLOBE_CACHE_BYTES, 64 * 1024 * 1024);
});
