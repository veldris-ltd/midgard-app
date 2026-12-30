/* What Mimir's connected screens say of a turn, a text and the model. [AC-M-4] [FR-MI-7] */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { MimirModelStatus, MimirTurnRecord } from '@midgard/sdk';
import { checkName, ended, modelState, steps, took, verdict } from './facts.ts';

const check = { id: 'EV-A1-ground', checks: 'answers cite only injected grounding', passed: true, critical: true };
const turn: MimirTurnRecord = {
  id: 'T-1', at: 1, question: 'q', found: 3, prompt: { facts: 2, leftOut: 1, cleaned: 0 }, took: { ground: 5, think: 1200, gate: 1 },
  served: { model: 'llama-cpp/granite', firstTokenMs: 400, promptTokens: 900, completionTokens: 1 }, modelServer: true,
  evals: [check], stopped: null, answer: 'a', citations: ['obj:x'], refusal: null, proposals: [], audit: [1],
};

test('an answered turn passed every step', () => {
  assert.deepEqual(ended(turn), ['healthy', 'ANSWERED']);
  const s = steps(turn);
  assert.ok(s.every((x) => x.ok === true));
  assert.match(s[0]!.detail, /3 objects.*2 given.*1 left out/);
  assert.match(s[2]!.detail, /900 tokens in, 1 out/);
});

test('nothing after a stop is said to have happened', () => {
  const blocked = steps({ ...turn, stopped: 'input-guardrail', prompt: null, served: null, evals: [], answer: null });
  assert.deepEqual(blocked.map((x) => x.ok), [true, false, null, null, null, null]);
  const failed = steps({ ...turn, stopped: 'eval', evals: [{ ...check, passed: false }] });
  assert.deepEqual(failed.map((x) => x.ok), [true, true, true, true, false, null]);
  const budget = steps({ ...turn, stopped: 'catalogue' });
  assert.deepEqual(budget.map((x) => x.ok), [true, true, true, true, true, false]);
  const long = steps({ ...turn, stopped: 'prompt-budget', prompt: null, served: null, evals: [] });
  assert.deepEqual(long.map((x) => x.ok), [true, true, false, null, null, null]);
});

test('a model server that gave no answer is not said to have answered', () => {
  const silent = steps({ ...turn, served: null, answer: null, refusal: { code: 'UNGROUNDED', detail: 'd' } });
  assert.deepEqual([silent[2]!.ok, silent[2]!.detail], [false, 'The model server gave no answer']);
  assert.match(steps({ ...turn, served: null, modelServer: false })[2]!.detail, /reference agent/);
});

test('a refusal and a proposal are not stops', () => {
  assert.deepEqual(ended({ ...turn, refusal: { code: 'UNGROUNDED', detail: 'd' } }), ['warn', 'REFUSED']);
  assert.deepEqual(ended({ ...turn, proposals: ['P-1'] }), ['healthy', 'PROPOSED']);
});

test('a text is judged by what was found in it', () => {
  assert.equal(verdict({ verdict: 'allow', categories: [], rewritten: null }).said[1], 'LET THROUGH');
  assert.match(verdict({ verdict: 'block', categories: ['injection'], rewritten: null }).why, /override/);
});

test('the model is serving only when it says so and is ready', () => {
  const status: MimirModelStatus = {
    engine: 'e', model: { id: 'g', version: '1', family: 'Granite', sha256: 'ab' }, quant: 'gguf', accreditation: { level: 'open', compartments: [] },
    stopped: null, checks: [{ name: 'model-sidecar', healthy: true }], inFlight: 0, maxConcurrent: 4, maxTokens: 1024, maxPromptBytes: 1,
  };
  const of = (s: Partial<MimirModelStatus>) => modelState({ source: 'mimir', asked: 1, status: { ...status, ...s } }).said[1];
  assert.equal(of({}), 'SERVING');
  assert.equal(of({ checks: [{ name: 'model-sidecar', healthy: false }] }), 'NOT READY');
  assert.equal(of({ stopped: 'MODEL_REVOKED' }), 'STOPPED');
  assert.equal(modelState({ source: 'mimir', asked: 1, why: 'silent' }).said[0], 'danger');
  assert.equal(modelState({ source: 'reference' }).said[1], 'NO MODEL');
});

test('a check the console does not know keeps the name the server gave it', () => {
  assert.match(checkName(check), /only evidence/);
  assert.equal(checkName({ id: 'EV-new', checks: 'new' }), 'new');
});

test('times read as a person says them', () => {
  assert.deepEqual([took(5), took(1250), took(65_000)], ['5 ms', '1.3 s', '1 min 5 s']);
});
