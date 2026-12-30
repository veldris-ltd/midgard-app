/* The platform pages' figures are the server's, and none sounds better than it is.
 * [AC-M-4] */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';

import type { ServerReads } from '@midgard/sdk';
import { RENEW_WITHIN, area, certificateState, jobState, objectiveMet, readConnected, served, size } from './facts.ts';

const requests = (total: number, failed: number) => ({ total, failed, objective: '0.999' });

test('100% means no request failed, and no requests is not a figure', () => {
  assert.equal(served(requests(0, 0)), '—');
  assert.equal(served(requests(10, 0)), '100%');
  assert.equal(served(requests(1_000_000, 1)), '99.99%');
  assert.equal(objectiveMet(requests(1_000, 1)), true);
  assert.equal(objectiveMet(requests(1_000, 2)), false);
});

test('a certificate is worth a word before it ends, and is expired at its end', () => {
  const c = { service: 'http-gateway', serial: 1, from: 100, until: 100 + 2 * RENEW_WITHIN };
  const at = (now: number) => certificateState(c, now)[1];
  assert.equal(at(99), 'NOT YET VALID');
  assert.equal(at(100), 'VALID');
  assert.equal(at(c.until - RENEW_WITHIN), 'RENEW SOON');
  assert.equal(at(c.until), 'EXPIRED');
});

test('a job that has not run has not succeeded', () => {
  assert.equal(jobState({ last: null, failures: 0 })[1], 'NOT RUN YET');
  assert.equal(jobState({ last: { at: 1, outcome: 'failed' }, failures: 1 })[1], 'FAILED');
  assert.equal(jobState({ last: { at: 1, outcome: 'nothing new' }, failures: 0 })[1], 'SUCCEEDED');
});

test('a product that is not connected is not asked', async () => {
  const asked: string[] = [];
  const calls: { method: string; path: string; access: 'signed-in' }[] = [];
  const read = (name: string, answer: unknown) => ({ policy: () => ({}), forget() {}, read: async () => (asked.push(name), answer) });
  const reads = { server: read('server', { calls }), fleet: read('fleet', 'the fleet'), forge: read('forge', 'the jobs') } as unknown as ServerReads;
  assert.equal(await readConnected(reads, 'fleet'), null);
  assert.equal(await readConnected(reads, 'forge'), null);
  assert.deepEqual(asked, ['server', 'server']);
  calls.push({ method: 'GET', path: '/api/v1/bifrost/fleet', access: 'signed-in' });
  assert.equal(await readConnected(reads, 'fleet'), 'the fleet');
});

test('sizes and areas', () => {
  assert.equal(size(512), '512 B');
  assert.equal(size(5 * 1024 ** 3), '5.0 GiB');
  assert.equal(area({ method: 'GET', path: '/metrics', access: 'anyone' }), 'server');
  assert.equal(area({ method: 'POST', path: '/api/v1/approvals/{id}/approve', access: 'signed-in' }), 'approvals');
});

test('no live page reads the examples', () => {
  const pages = readdirSync(new URL('.', import.meta.url)).filter((f) => f.endsWith('.tsx'));
  assert.ok(pages.length >= 7);
  for (const file of pages) {
    const page = readFileSync(new URL(file, import.meta.url), 'utf8');
    assert.doesNotMatch(page, /SampleData|listIdentities|listKeys|listComputeJobs|getObservability|getResilience|getContractSurface/, file);
  }
});
