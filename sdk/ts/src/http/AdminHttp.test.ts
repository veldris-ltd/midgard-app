/* The admin console's HTTP gateway reads break-glass from the enclosure with the
 * session's token, and a refusal is an error, never an empty list. [RF-CA-11] */
import { test } from 'node:test';
import assert from 'node:assert/strict';

import { createAdminHttpGateway } from './AdminHttp.ts';
import { GatewayError } from '../errors.ts';
import type { PolicyContext } from '../types.ts';

const policy: PolicyContext = { subject: 'sam', purpose: 'operations', clearance: 'internal', roles: ['auditor'] };

function gateway(status: number, body: unknown, onUnauthorized?: () => void) {
  const calls: { url: string; auth: string | null }[] = [];
  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    calls.push({ url: String(input), auth: new Headers(init?.headers).get('Authorization') });
    return new Response(JSON.stringify(body), { status });
  }) as typeof fetch;
  const baseUrl = 'http://127.0.0.1:7710/api/v1/';
  return { calls, g: createAdminHttpGateway({ baseUrl, token: 't', policy, onUnauthorized }) };
}

test('the view is read with the session token', async () => {
  const view = { pending: [], windows: [], alerts: [] };
  const { calls, g } = gateway(200, view);
  assert.deepEqual(await g.getBreakGlassView(), view);
  assert.deepEqual(calls, [{ url: 'http://127.0.0.1:7710/api/v1/admin/alerts', auth: 'Bearer t' }]);
});

test('a refusal is an error with its status, and only a 401 ends the session', async () => {
  let ended = 0;
  const denied = gateway(403, { error: 'no' }, () => (ended += 1));
  await assert.rejects(denied.g.getBreakGlassView(), (e: unknown) => e instanceof GatewayError && e.status === 403);
  assert.equal(ended, 0);
  const expired = gateway(401, { error: 'expired' }, () => (ended += 1));
  await assert.rejects(expired.g.getBreakGlassView());
  assert.equal(ended, 1);
});
