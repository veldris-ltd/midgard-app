/* `logout` ends a session at the edge: one `POST /logout` with the token as the
 * bearer. A 401 (the token was already dead) still resolves, so the console clears
 * its state; any other failure is reported. Run with `pnpm --filter @midgard/sdk test`.
 * [RC-37] [VLD-ANB-MIDGARD-0021] */
import { test } from 'node:test';
import assert from 'node:assert/strict';

import {
  activate,
  arriveAt,
  health,
  leaveFor,
  login,
  logout,
  microsoftFinish,
  microsoftOrganisations,
  microsoftStart,
  networkState,
} from './login.ts';

interface Call {
  url: string;
  method: string;
  authorization: string | null;
}

/** Replace `fetch` with one that answers every call with `status`, recording them. */
function fakeFetch(status: number, body: unknown = {}): Call[] {
  const calls: Call[] = [];
  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    calls.push({
      url: String(input),
      method: init?.method ?? 'GET',
      authorization: new Headers(init?.headers).get('Authorization'),
    });
    return new Response(status === 204 ? null : JSON.stringify(body), { status });
  }) as typeof fetch;
  return calls;
}

test('logout posts the bearer to /logout', async () => {
  const calls = fakeFetch(204);
  await logout('http://127.0.0.1:7710/api/v1/', 'abcd');
  assert.deepEqual(calls, [
    { url: 'http://127.0.0.1:7710/api/v1/logout', method: 'POST', authorization: 'Bearer abcd' },
  ]);
});

test('a session moves by a code, and only leaving carries the token [AC-RF-IAM-2d]', async () => {
  const base = 'http://127.0.0.1:7710/api/v1/';
  let calls = fakeFetch(200, { code: 'c0de' });
  assert.equal(await leaveFor(base, 'abcd', 'mimir'), 'c0de');
  assert.deepEqual(calls, [
    { url: 'http://127.0.0.1:7710/api/v1/session/leave', method: 'POST', authorization: 'Bearer abcd' },
  ]);
  calls = fakeFetch(200, { token: 'abcd' });
  assert.equal(await arriveAt(base, 'c0de', 'mimir'), 'abcd');
  assert.deepEqual(calls, [
    { url: 'http://127.0.0.1:7710/api/v1/session/arrive', method: 'POST', authorization: null },
  ]);
  fakeFetch(401, { error: 'no session was left here' });
  await assert.rejects(arriveAt(base, 'c0de', 'mimir'), /no session was left here/);
  // An answer without one is no answer.
  fakeFetch(200, {});
  await assert.rejects(leaveFor(base, 'abcd', 'mimir'));
});

test('logout tolerates 401: an already-dead token still signs out locally', async () => {
  const calls = fakeFetch(401, { error: 'token revoked' });
  await logout('http://127.0.0.1:7710/api/v1', 'abcd');
  assert.equal(calls.length, 1);
});

test('logout reports any other failure', async () => {
  fakeFetch(500, { error: 'sign-out not recorded: disk full' });
  await assert.rejects(logout('http://127.0.0.1:7710/api/v1', 'abcd'), (e: unknown) => {
    assert.equal((e as { status?: number }).status, 500);
    assert.match(String(e), /sign-out not recorded/);
    return true;
  });
});

test('a refused login carries its status, so the page can say what to do', async () => {
  for (const status of [401, 429, 501]) {
    fakeFetch(status, { error: 'try again in 30 seconds' });
    await assert.rejects(login('http://127.0.0.1:7710/api/v1', { username: 'a', password: 'b' }), { status });
  }
});

test('activate posts the three fields and returns the authenticator link', async () => {
  const calls = fakeFetch(200, { activated: 'a', otpauth: 'otpauth://totp/Midgard:a?secret=ABCD' });
  const details = { username: 'a', activationCode: 'c0de', password: 'twelve chars' };
  assert.deepEqual(await activate('http://127.0.0.1:7710/api/v1/', details), {
    otpauth: 'otpauth://totp/Midgard:a?secret=ABCD',
  });
  assert.deepEqual(calls, [
    { url: 'http://127.0.0.1:7710/api/v1/activate', method: 'POST', authorization: null },
  ]);
  fakeFetch(200, { activated: 'a' });
  assert.deepEqual(await activate('http://127.0.0.1:7710/api/v1', details), {});
  fakeFetch(401, { error: 'invalid activation' });
  await assert.rejects(activate('http://127.0.0.1:7710/api/v1', details), { status: 401 });
});

test('nothing typed is sent to a plaintext address off this machine', async () => {
  const calls = fakeFetch(200);
  const details = { username: 'a', activationCode: 'c', password: 'p' };
  await assert.rejects(activate('http://midgard.example.org/api/v1', details));
  assert.equal(calls.length, 0);
});

test('health is true only for the gateway saying so', async () => {
  fakeFetch(200, { status: 'ok' });
  assert.equal(await health('http://127.0.0.1:7710/api/v1'), true);
  fakeFetch(503, { status: 'ok' });
  assert.equal(await health('http://127.0.0.1:7710/api/v1'), false);
  globalThis.fetch = (async () => new Response('<html>')) as typeof fetch;
  assert.equal(await health('http://127.0.0.1:7710/api/v1'), false);
});

test('Microsoft is offered only on the page Microsoft sends people back to', async () => {
  const at = 'https://midgard.example.org/api/v1';
  const acme = { id: 'acme', name: 'Acme' };
  const calls = fakeFetch(200, { password: true, microsoft: [acme], origin: 'https://midgard.example.org' });
  assert.deepEqual(await microsoftOrganisations(at, 'https://midgard.example.org'), [acme]);
  assert.equal(calls[0].url, `${at}/auth/options`);
  // Another address: through the tunnel, or a console served apart from its gateway.
  assert.deepEqual(await microsoftOrganisations('http://127.0.0.1:7710/api/v1', 'http://127.0.0.1:5173'), []);
  assert.deepEqual(await microsoftOrganisations('http://localhost:7710/api/v1', 'http://localhost:7710'), []);
  // Switched off, or an edge from before it.
  fakeFetch(200, { password: true });
  assert.deepEqual(await microsoftOrganisations(at, 'https://midgard.example.org'), []);
  fakeFetch(404, { error: 'not found' });
  assert.deepEqual(await microsoftOrganisations(at, 'https://midgard.example.org'), []);
  assert.equal(microsoftStart(`${at}/`, 'a&b'), `${at}/auth/microsoft/start?organisation=a%26b`);
});

test('finishing with Microsoft gives the answer, and a refusal its status', async () => {
  const at = 'https://midgard.example.org/api/v1';
  const calls = fakeFetch(200, { state: 'code', wrong: false });
  assert.deepEqual(await microsoftFinish(at), { state: 'code', wrong: false });
  assert.equal(calls[0].url, `${at}/auth/microsoft/finish`);
  fakeFetch(403, { error: 'this page may not sign in here' });
  await assert.rejects(microsoftFinish(at, '123456'), { status: 403 });
  await assert.rejects(microsoftFinish('http://midgard.example.org/api/v1'));
});

test('an air gap is only what the edge plainly says', async () => {
  const at = 'http://127.0.0.1:7710/api/v1';
  for (const [status, body, expected] of [
    [200, { state: 'isolated' }, 'isolated'],
    [200, { state: 'open' }, 'open'],
    [200, { state: 'air-gapped' }, 'unknown'],
    [200, {}, 'unknown'],
    [404, { state: 'isolated' }, 'unknown'],
  ] as const) {
    fakeFetch(status, body);
    assert.equal(await networkState(at, 't'), expected);
  }
});
