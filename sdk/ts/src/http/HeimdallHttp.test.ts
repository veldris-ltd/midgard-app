/* The Heimdall console's HTTP gateway: it reads the picture page by page from the
 * gateway's relay, maps what heimdall-feed sends without inventing what it does not,
 * sends a decision with the decider's one-time code (and a missing code surfaces as the
 * human gate), and asks for options and proposes from them. Run with
 * `pnpm --filter @midgard/sdk test`. [RF-CA-10] [RF-H-4] */
import { heimdallParamProblem, isHeimdallActor } from '../products/heimdallOrders';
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
  assert.equal(e.conf, undefined, 'no confidence is not a confidence of 0');
  assert.equal(e.classifiedBy, undefined);
  assert.deepEqual(e.sources, ['radar-1']);
  assert.equal(e.marking, 'restricted');
  assert.equal(e.compartment, 'OPS-N');
  assert.equal(e.firstSeen, '2027-01-15T08:00:00Z');
  const unplaced = heimdallTrack(entity('R'));
  assert.ok(Number.isNaN(unplaced.x), 'no position, not drawn');
  assert.equal(unplaced.lat, undefined);
  assert.deepEqual([unplaced.conf, unplaced.hdg, unplaced.spd], [undefined, undefined, undefined]);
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

/** [AC-M-4] */
test('a feed says only what the picture shows of it', async () => {
  const entities = [entity('A'), entity('B', { sources: ['radar-1', 'ais-2'], kind: 'vessel' })];
  fakeFetch({ 'GET /heimdall/picture': [200, { layers: [], entities, total: 2, truncated: false }] });
  const feeds = await createHeimdallHttpGateway({ baseUrl: BASE, token: 't' }).listFeeds();
  assert.deepEqual(feeds, [
    { name: 'radar-1', kind: 'air-track', entities: 2, auth: true, status: 'secure', statusLabel: 'VERIFIED' },
    { name: 'ais-2', kind: 'vessel', entities: 1, auth: true, status: 'secure', statusLabel: 'VERIFIED' },
  ]);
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

const ROW = {
  id: 'wf-1',
  actionType: 'cue-sensor',
  class: 'consequential',
  rationale: 'Look closer.',
  citations: ['entity:R'],
  proposer: 'user:alice',
  decidedBy: 'user:carol',
  outcome: null,
  option: null,
  auditSeqs: [3],
  params: { bearing: '90' },
  mode: 'direct' as const,
  authorisedUntil: 1_800_000_900,
  expired: false,
};

/** [RF-H-4] [FR-H-5] */
test('a workflow says where it stands on its way to being carried out', () => {
  const at = (change: object) => heimdallWorkflow({ ...ROW, state: 'authorised', ...change }, 'sensors');
  const ready = at({});
  assert.equal(ready.execution?.state, 'ready');
  assert.equal(ready.execution?.receiver, 'sensors');
  assert.deepEqual(ready.execution?.params, { bearing: '90' });
  assert.equal(ready.humanGated, false);
  // An expired authorisation awaits a decision again.
  const expired = at({ expired: true });
  assert.equal(expired.execution?.state, 'expired');
  assert.equal(expired.humanGated, true);
  // Sent, with no receipt: never shown as authorised or done.
  const sent = at({ state: 'executing' });
  assert.equal(sent.execution?.state, 'unconfirmed');
  assert.equal(sent.status, 'warn');
  assert.equal(at({ state: 'executed', outcome: 'succeeded: pointed' }).execution?.state, 'done');
  const failed = at({ state: 'executed', outcome: 'failed: jammed' });
  assert.equal(failed.execution?.state, 'failed');
  assert.equal(failed.status, 'warn');
  const denied = at({ state: 'denied' });
  assert.equal(denied.execution, undefined);
  assert.equal(denied.denied, true);
  assert.deepEqual([denied.citations, denied.auditSeqs], [['entity:R'], [3]]);
});

/** [RF-H-4] [NFR-AI-1] */
test('whoever decides sees the values and receiver, proposed or expired', async () => {
  const actionTypes = [{ actionType: 'cue-sensor', class: 'consequential', mode: 'direct', receiver: 'sensors', params: {} }];
  const proposed = { ...ROW, state: 'proposed', decidedBy: null, authorisedUntil: null };
  const expired = { ...ROW, id: 'wf-2', state: 'authorised', expired: true };
  fakeFetch({ 'GET /heimdall/workflows': [200, { workflows: [proposed, expired], ordersHeldBy: null, actionTypes }] });
  const rows = await createHeimdallHttpGateway({ baseUrl: BASE, token: 't' }).listWorkflows();
  assert.deepEqual(rows.map((r) => [r.humanGated, r.execution?.state]), [[true, 'proposed'], [true, 'expired']]);
  for (const { execution } of rows) {
    assert.equal(execution?.actionType, 'cue-sensor');
    assert.equal(execution?.mode, 'direct');
    assert.equal(execution?.receiver, 'sensors');
    assert.deepEqual(execution?.params, { bearing: '90' });
    assert.equal(execution?.proposer, 'user:alice');
  }
});

/** [RF-H-4] [FR-H-5] */
test('executing, holding and releasing say what they are asked to', async () => {
  const calls = fakeFetch({
    'GET /heimdall/workflows': [
      200,
      {
        workflows: [{ ...ROW, state: 'authorised' }],
        ordersHeldBy: 'user:bob',
        actionTypes: [
          { actionType: 'annotate-track', class: 'informational', mode: 'note', receiver: null, params: {} },
          {
            actionType: 'cue-sensor',
            class: 'consequential',
            mode: 'direct',
            receiver: 'sensors',
            params: { bearing: { min: 0, max: 359 }, field: { choice: ['wide'] }, name: { text: 9 } },
          },
        ],
      },
    ],
    'POST /heimdall/workflows/wf-1/execute': [200, { id: 'wf-1', state: 'executed', outcome: 'failed', detail: 'jammed' }],
    'POST /heimdall/orders/hold': [200, { ordersHeldBy: 'user:alice', executing: ['wf-7'] }],
    'POST /heimdall/orders/release': [200, { ordersHeldBy: null }],
    'POST /heimdall/workflows': [200, { id: 'wf-9', state: 'proposed' }],
  });
  const g = createHeimdallHttpGateway({ baseUrl: BASE, token: 't' });
  const controls = await g.getControls();
  assert.equal(controls.heldBy, 'user:bob');
  assert.deepEqual(controls.actionTypes[1]!.params, {
    bearing: { kind: 'number', min: 0, max: 359 },
    field: { kind: 'choice', choices: ['wide'] },
    name: { kind: 'text', maxLength: 9 },
  });
  assert.equal((await g.listWorkflows())[0]!.execution?.receiver, 'sensors');
  calls.length = 0;
  assert.deepEqual(await g.executeWorkflow('wf-1'), { succeeded: false, detail: 'jammed' });
  await g.executeWorkflow('wf-1', '123456');
  assert.deepEqual(await g.holdOrders(), { executing: ['wf-7'] });
  await g.releaseOrders('654321');
  await g.proposeFromOption('opt-7', 1, 'cue-sensor', { bearing: '90' });
  assert.deepEqual(
    calls.map((c) => c.body),
    [
      {},
      { totp: '123456' },
      {},
      { totp: '654321' },
      { actionType: 'cue-sensor', options: 'opt-7', rank: 1, params: { bearing: '90' } },
    ],
  );
});

/** The same values heimdall-feed refuses. [RF-H-4] [FR-H-5] */
test('a parameter outside its limits is caught before it is sent', () => {
  const bearing = { kind: 'number', min: 0, max: 359.9 } as const;
  for (const ok of ['0', '90.5', '359.9', '.5']) assert.equal(heimdallParamProblem(bearing, ok), null, ok);
  for (const bad of ['', '360', '-1', '1e2', '+90', 'NaN', '0x10', '90 ', 'north']) {
    assert.notEqual(heimdallParamProblem(bearing, bad), null, bad);
  }
  const name = { kind: 'text', maxLength: 3 } as const;
  assert.equal(heimdallParamProblem(name, 'abc'), null);
  for (const bad of ['', 'abcd', 'a\n']) assert.notEqual(heimdallParamProblem(name, bad), null);
  assert.notEqual(heimdallParamProblem({ kind: 'choice', choices: ['wide'] }, ''), null);
  assert.equal(isHeimdallActor('alice', 'user:alice'), true);
  assert.equal(isHeimdallActor('alice', 'user:alice2'), false);
  assert.equal(isHeimdallActor('', 'user:'), false);
});
