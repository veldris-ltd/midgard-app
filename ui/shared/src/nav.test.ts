import { test } from 'node:test';
import assert from 'node:assert/strict';
import { NAV, connectedSections } from './nav.ts';

/** [AC-M-4] */
test('a connected menu lists only screens its server fills, with no counts', () => {
  const ids = (p: 'heimdall' | 'mimir') => connectedSections(NAV[p].sections).flatMap((s) => s.items.map((i) => i.id));
  assert.deepEqual(ids('mimir'), ['agents', 'sessions', 'evals', 'guardrails', 'models']);
  assert.deepEqual(ids('heimdall'), ['cop', 'feeds', 'entities', 'workflows', 'lineage']);
  for (const { sections } of Object.values(NAV)) {
    assert.ok(connectedSections(sections).every((s) => s.items.length > 0 && s.items.every((i) => i.badge === undefined)));
  }
});
