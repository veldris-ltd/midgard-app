/* The console shows nothing it does not know: an empty platform read is "not connected",
 * examples are labelled, Search-around invents no seed, and no page carries a fixed claim
 * about this enclosure's health. Run with `pnpm --filter @midgard/console-midgard test`
 * (node:test, no browser). [AC-M-4] [DD-1] */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';

import { platformView } from './platformView.ts';
import { firstTraversal } from './searchSeed.ts';

const read = (path: string) => readFileSync(new URL(path, import.meta.url), 'utf8');
const screens = readdirSync(new URL('../screens/', import.meta.url)).filter((f) => f.endsWith('.tsx'));

test('an empty platform read is not connected, and a failed one is neither', () => {
  const error = new Error('refused');
  assert.equal(platformView({ data: null, loading: true, error: null }), 'loading');
  assert.equal(platformView({ data: [], loading: false, error: null }), 'not-connected');
  assert.equal(platformView({ data: [{}], loading: false, error: null }), 'examples');
  assert.equal(platformView({ data: null, loading: false, error }), 'failed');
  assert.equal(platformView({ data: [{}], loading: false, error }), 'failed', 'stale rows are not shown for a failed read');
});

test('search-around starts only from what it was opened with', () => {
  const first = (q: string) => firstTraversal(new URLSearchParams(q));
  assert.equal(first(''), null);
  assert.equal(first('seed=site'), null, 'a seed without an id names no object');
  assert.deepEqual(first('type=site'), { seedType: 'site', seedId: '', hops: 1, limit: 60 });
  assert.deepEqual(first('seed=site/a/b'), { seedType: 'site', seedId: 'a/b', hops: 2, limit: 60 });
});

test('every platform page labels examples and says when it is not connected', () => {
  for (const name of ['Identity', 'Keys', 'Compute', 'Observability', 'Resilience', 'Sdk']) {
    const page = read(`../screens/${name}Screen.tsx`);
    assert.match(page, /\{examples && <SampleData \/>\}/, name);
    assert.match(page, /<PlatformNotice view=\{view\}/, name);
  }
});

test('no page carries a fixed claim about this enclosure, or names an example object', () => {
  const claims = /NOMINAL|restore tested|UNGOVERNED TYPES|AC-2214|aircraft|AIR-GAP|PQ-SEALED/i;
  assert.ok(screens.length > 10);
  for (const file of screens) assert.doesNotMatch(read(`../screens/${file}`), claims, file);
  const nav = read('../../../../../ui/shared/src/nav.ts');
  assert.match(nav, /midgard: \{\s*banner: [^\n]*\s*(\/\/[^\n]*\s*)*seals: \[\],/, 'no status pill the console does not check');
});
