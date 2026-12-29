/* The connected Bifrost and Forge consoles' one read each: asked for with the session's
 * token, shared by the screens for seconds because each is audited, asked again after
 * `forget`, and never an empty answer in place of a failure. [RC-37] [AC-M-4] */
import { afterEach, test } from 'node:test';
import assert from 'node:assert/strict';

import { createBifrostHttpGateway } from './BifrostHttp.ts';
import { createForgeHttpGateway } from './ForgeHttp.ts';
import { createHttpGateway } from './HttpGateway.ts';
import { KEEP_MS } from './sharedRead.ts';
import { GatewayError } from '../errors.ts';

const BASE = 'http://127.0.0.1:7710/api/v1';
const FLEET = { now: 100, staleAfter: 60, channels: [], installations: [], drift: [], converged: true, rollouts: [], killSwitch: { engaged: false } };
const realNow = Date.now;
afterEach(() => {
  Date.now = realNow;
});

function answering(...answers: [number, unknown][]) {
  const asked: { url: string; auth: string | null }[] = [];
  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    asked.push({ url: String(input), auth: new Headers(init?.headers).get('Authorization') });
    const [status, body] = answers[Math.min(asked.length, answers.length) - 1]!;
    return new Response(typeof body === 'string' ? body : JSON.stringify(body), { status });
  }) as typeof fetch;
  return asked;
}

test('each console asks its own route, as the session', async () => {
  let asked = answering([200, FLEET]);
  assert.deepEqual(await createBifrostHttpGateway({ baseUrl: BASE, token: 't' }).read(), FLEET);
  assert.deepEqual(asked, [{ url: `${BASE}/bifrost/fleet`, auth: 'Bearer t' }]);
  asked = answering([200, { now: 1, workers: [] }]);
  await createForgeHttpGateway({ baseUrl: `${BASE}/`, token: 't' }).read();
  assert.equal(asked[0]!.url, `${BASE}/forge/jobs`);
  // The Midgard console's platform pages: one client, a read for each source.
  const { server, fleet, forge } = createHttpGateway({ baseUrl: BASE, token: 't' }).reads!;
  asked = answering([200, { now: 1, checks: [], keys: [], calls: [] }], [200, FLEET], [200, { now: 1, workers: [] }]);
  await server.read();
  await fleet.read();
  await forge.read();
  assert.deepEqual(asked.map((a) => a.url), [`${BASE}/server`, `${BASE}/bifrost/fleet`, `${BASE}/forge/jobs`]);
});

test('screens share an answer for seconds, and forget asks again', async () => {
  const asked = answering([200, FLEET]);
  let now = 1_000;
  Date.now = () => now;
  const g = createBifrostHttpGateway({ baseUrl: BASE });
  await Promise.all([g.read(), g.read()]);
  now += KEEP_MS - 1;
  await g.read();
  assert.equal(asked.length, 1);
  now += 1;
  await g.read();
  assert.equal(asked.length, 2);
  g.forget();
  await g.read();
  assert.equal(asked.length, 3);
});

test('a failure is said, is not kept, and an ended session is reported', async () => {
  let ended = 0;
  const asked = answering([403, { error: 'policy says no' }], [401, { error: 'token expired' }], [502, 'not json'], [200, { now: 1 }], [200, FLEET]);
  const g = createBifrostHttpGateway({ baseUrl: BASE, token: 't', onUnauthorized: () => void ended++ });
  const fails = (status: number, message: RegExp) =>
    assert.rejects(g.read(), (e: unknown) => e instanceof GatewayError && e.status === status && message.test(e.message));
  await fails(403, /policy says no/);
  await fails(401, /token expired/);
  assert.equal(ended, 1);
  await fails(502, /502/);
  await fails(502, /does not know/);
  assert.deepEqual(await g.read(), FLEET);
  assert.equal(asked.length, 5);
});

test('a token is never sent in the clear off loopback', () => {
  assert.throws(() => createForgeHttpGateway({ baseUrl: 'http://midgard.example.org/api/v1', token: 't' }));
});
