/* The Mimir console's HTTP gateway: a turn and each proposal step go to the
 * gateway's agent routes, a proposal's approval to /approvals with the decider's
 * one-time code, a missing code surfaces as the human gate, and what the gateway does
 * not host reads as empty or refuses rather than showing fixtures. Run with
 * `pnpm --filter @midgard/sdk test`. [RF-MI-4] */
import { test } from 'node:test';
import assert from 'node:assert/strict';

import { createMimirHttpGateway } from './MimirHttp.ts';
import { GatewayError, HumanGateRequiredError } from '../errors.ts';

interface Call {
  path: string;
  method: string;
  body: unknown;
}

function fakeFetch(routes: Record<string, [number, unknown]>): Call[] {
  const calls: Call[] = [];
  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = new URL(String(input));
    const method = init?.method ?? 'GET';
    const path = url.pathname.replace('/api/v1', '');
    calls.push({ path, method, body: init?.body ? JSON.parse(String(init.body)) : undefined });
    const [status, body] = routes[`${method} ${path}`] ?? [404, { error: 'no route' }];
    return new Response(JSON.stringify(body), { status });
  }) as typeof fetch;
  return calls;
}

const BASE = 'http://127.0.0.1:7710/api/v1';
const proposal = { id: 'P-1', actionType: 'ground_aircraft', title: 'Ground aircraft', target: 'aircraft/AC-1', rationale: 'r', citations: [], humanGated: true, approvalId: 'APR-1', state: 'pending', reason: null, undoable: false };

test('a turn and each proposal step go to the agent routes', async () => {
  const calls = fakeFetch({
    'POST /agent/turn': [200, { plan: [], answer: 'a', citations: [], inferences: [], refusal: null, halted: null, proposals: [proposal] }],
    'POST /agent/actions/P-1/execute': [200, { ...proposal, state: 'executed', undoable: true }],
    'POST /agent/actions/P-1/undo': [200, { ...proposal, state: 'undone' }],
    'POST /agent/actions/P-1/withdraw': [409, { error: 'P-1 is undone: it cannot be withdraw' }],
  });
  const g = createMimirHttpGateway({ baseUrl: BASE, token: 't' });
  const turn = await g.agentTurn('ground it');
  assert.equal(turn.proposals[0]!.approvalId, 'APR-1');
  assert.deepEqual(calls[0]!.body, { message: 'ground it' });
  assert.equal((await g.executeAgentAction('P-1')).state, 'executed');
  assert.equal((await g.undoAgentAction('P-1')).state, 'undone');
  await assert.rejects(g.withdrawAgentAction('P-1'), (e: unknown) => e instanceof GatewayError && e.status === 409);
});

test('an approval is decided with the one-time code, and without one surfaces the human gate', async () => {
  const calls = fakeFetch({
    'POST /approvals/APR-1/approve': [200, { id: 'APR-1', status: 'approved' }],
    'POST /approvals/APR-2/reject': [403, { error: 'a decision needs a one-time code from your authenticator' }],
  });
  const g = createMimirHttpGateway({ baseUrl: BASE, token: 't' });
  await g.decideAgentApproval('APR-1', true, '123456');
  assert.deepEqual(calls[0]!.body, { totp: '123456' });
  await assert.rejects(g.decideAgentApproval('APR-2', false), (e: unknown) => e instanceof HumanGateRequiredError);
});

test('what the gateway does not host is empty or refused, never fixtures', async () => {
  fakeFetch({});
  const g = createMimirHttpGateway({ baseUrl: BASE, token: 't' });
  assert.deepEqual(await g.listAgents(), []);
  assert.deepEqual(await g.listModels(), []);
  await assert.rejects(g.runEval('x'), (e: unknown) => e instanceof GatewayError && e.status === 501);
});

test('what the agent did is read from its own routes, afresh after a turn, and never made up', async () => {
  const turns = { now: 1, keeps: 50, turns: [] };
  const calls = fakeFetch({
    'GET /agent/turns': [200, turns],
    'GET /agent/checks': [200, { now: 1 }],
    'POST /agent/turn': [500, { error: 'no' }],
    'POST /agent/guardrail': [200, { verdict: 'block', categories: ['injection'], rewritten: null }],
    'POST /agent/evals': [200, {}],
  });
  const g = createMimirHttpGateway({ baseUrl: BASE, token: 't' });
  const reads = g.reads!;
  await reads.turns.read();
  assert.deepEqual(await reads.turns.read(), turns);
  assert.equal(calls.length, 1, 'shared');
  await assert.rejects(g.agentTurn('q'));
  await reads.turns.read();
  assert.equal(calls.filter((c) => c.path === '/agent/turns').length, 2, 'read again after a turn');
  assert.equal((await reads.judge('x')).verdict, 'block');
  assert.deepEqual(calls.at(-1)!.body, { text: 'x' });
  await assert.rejects(reads.checks.read(), (e: unknown) => e instanceof GatewayError && e.status === 502);
  await assert.rejects(reads.runEvals(), (e: unknown) => e instanceof GatewayError && e.status === 502);
});
