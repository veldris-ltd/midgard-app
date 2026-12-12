/* The Heimdall console's HTTP gateway: it reads the picture page by page from the
 * gateway's relay, maps what heimdall-feed sends without inventing what it does not,
 * sends a decision with the decider's one-time code (and a missing code surfaces as the
 * human gate), and asks for options and proposes from them. Run with
 * `pnpm --filter @midgard/sdk test`. [RF-CA-10] [RF-H-4] */
import { test } from 'node:test';
import assert from 'node:assert/strict';

import { createHeimdallHttpGateway, heimdallEntity, heimdallTrack, heimdallWorkflow } from './HeimdallHttp.ts';
import { HumanGateRequiredError } from '../errors.ts';

interface Call {
  url: string;
  method: string;
  body: unknown;
}

/** Replace `fetch` with one that answers from `routes` (by method and path, query
 *  dropped), recording every call. */
function fakeFetch(routes: Record<string, [number, unknown]>): Call[] {
  const calls: Call[] = [];
  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = String(input);
    const method = init?.method ?? 'GET';
    calls.push({ url, method, body: init?.body ? JSON.parse(String(init.body)) : undefined });
    const path = new URL(url).pathname.replace('/api/v1', '');
    const [status, body] = routes[`${method} ${path}`] ?? [404, { error: 'no route' }];
    return new Response(JSON.stringify(body), { status });
  }) as typeof fetch;
  return calls;
}

const BASE = 'http://127.0.0.1:7710/api/v1';

const entity = (id: string, extra: Record<string, unknown> = {}) => ({
  id,
  kind: 'air-track',
  layer: 'air',
  sources: ['radar-1'],
  firstSeen: 1_800_000_000,
  lastSeen: 1_800_000_010,
  stale: false,
  observations: 2,
  classification: null,
  marking: { band: 'restricted', compartments: ['OPS-N'] },
  attributes: {},
  ...extra,
});

test('an entity maps without invented fields', () => {
  const e = heimdallEntity(entity('R'));
  assert.equal(e.cls, 'UNKNOWN');
  assert.equal(e.conf, 0);
  assert.equal(e.marking, 'restricted');
  assert.equal(e.compartment, 'OPS-N');
  assert.equal(e.firstSeen, '2027-01-15T08:00:00Z');
  const unplaced = heimdallTrack(entity('R'));
  assert.ok(Number.isNaN(unplaced.x), 'no position, not drawn');
  assert.equal(unplaced.lat, undefined);
  const placed = heimdallTrack(entity('P', { attributes: { lat: 0, lon: 0, speed: 420 } }));
  assert.equal(placed.x, 50);
  assert.equal(placed.y, 50);
  assert.equal(placed.spd, 420);
  assert.equal(placed.alt, '—');
});

test('the picture is read page by page', async () => {
  let n = 0;
  globalThis.fetch = (async (input: RequestInfo | URL) => {
    const offset = Number(new URL(String(input)).searchParams.get('offset'));
    n += 1;
    const page =
      offset === 0
        ? { layers: [{ id: 'air', name: 'Air', visible: true }], entities: [entity('A')], total: 2, truncated: true }
        : { layers: [], entities: [entity('B')], total: 2, truncated: false };
    return new Response(JSON.stringify(page), { status: 200 });
  }) as typeof fetch;
  const g = createHeimdallHttpGateway({ baseUrl: BASE, token: 't' });
  const picture = await g.getPicture();
  assert.equal(n, 2);
  assert.deepEqual(picture.entities.map((e) => e.id), ['A', 'B']);
  assert.deepEqual(picture.layers, [{ id: 'air', label: 'Air', active: true }]);
  assert.deepEqual(await g.listSyncSites(), []);
});

test('a decision carries the one-time code, and without one surfaces the human gate', async () => {
  const calls = fakeFetch({
    'POST /heimdall/workflows/wf-1/authorise': [200, { id: 'wf-1', state: 'authorised', auditSeq: 12 }],
    'POST /heimdall/workflows/wf-2/deny': [403, { error: 'a decision needs a one-time code from your authenticator' }],
  });
  const g = createHeimdallHttpGateway({ baseUrl: BASE, token: 't' });
  assert.deepEqual(await g.authoriseWorkflow('wf-1', '123456'), { auditId: '12', applied: true });
  assert.deepEqual(calls[0]!.body, { totp: '123456' });
  await assert.rejects(g.rejectWorkflow('wf-2'), (e: unknown) => e instanceof HumanGateRequiredError);
  assert.deepEqual(calls[1]!.body, {});
});

test('options are asked for and proposed from', async () => {
  const calls = fakeFetch({
    'POST /heimdall/options': [
      200,
      {
        status: 'options',
        id: 'opt-7',
        advisory: true,
        options: [{ rank: 1, title: 'Cue', summary: 'Look closer.', citations: ['entity:R'], marking: {} }],
        lineage: {},
      },
    ],
    'POST /heimdall/workflows': [200, { id: 'wf-9', state: 'proposed' }],
  });
  const g = createHeimdallHttpGateway({ baseUrl: BASE, token: 't' });
  const answer = await g.requestOptions('What now?');
  assert.deepEqual(answer, {
    status: 'options',
    id: 'opt-7',
    options: [{ rank: 1, title: 'Cue', why: 'Look closer.', cites: ['entity:R'] }],
  });
  assert.deepEqual(await g.proposeFromOption('opt-7', 1, 'cue-sensor'), { id: 'wf-9', state: 'proposed' });
  assert.deepEqual(calls[1]!.body, { actionType: 'cue-sensor', options: 'opt-7', rank: 1 });
});

test('a workflow awaiting a decision is gated; decided ones are not', () => {
  const base = {
    id: 'wf-1',
    actionType: 'cue-sensor',
    class: 'consequential',
    rationale: 'Look closer.',
    citations: ['entity:R'],
    proposer: 'user:alice',
    decidedBy: null,
    outcome: null,
    option: 'opt-7#1',
    auditSeqs: [3],
  };
  const proposed = heimdallWorkflow({ ...base, state: 'proposed' });
  assert.equal(proposed.humanGated, true);
  assert.equal(proposed.owner, 'user:alice');
  assert.equal(proposed.opts, 1);
  const authorised = heimdallWorkflow({ ...base, state: 'authorised', decidedBy: 'user:carol' });
  assert.equal(authorised.humanGated, false);
  assert.equal(authorised.statusLabel, 'AUTHORISED');
  assert.equal(authorised.owner, 'user:carol');
});
