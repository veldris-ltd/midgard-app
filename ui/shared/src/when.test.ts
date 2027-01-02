import assert from 'node:assert/strict';
import { test } from 'node:test';
import { ago, clock, span } from './when.ts';

test('a length of time is said in its two largest units', () => {
  const said: [number, string][] = [[0, '0 s'], [-5, '0 s'], [59, '59 s'], [60, '1 min'], [90, '1 min 30 s'], [3600, '1 h'], [3605, '1 h'], [90_061, '1 d 1 h']];
  for (const [seconds, text] of said) assert.equal(span(seconds), text);
});

test('what is not known is a dash, never a time [AC-M-4]', () => {
  assert.equal(ago(null, 100), '—');
  assert.equal(ago(undefined, 100), '—');
  assert.equal(ago(0, 86_400), '1 d ago');
  assert.equal(ago(101, 100), 'just now');
});

test('another day carries its date', () => {
  const noon = Date.UTC(2026, 0, 15, 12) / 1000;
  assert.ok(clock(noon - 5 * 86_400, noon).length > clock(noon, noon).length);
});
