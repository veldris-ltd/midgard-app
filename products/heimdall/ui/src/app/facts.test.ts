import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { HeimdallQueuedWorkflow } from '@midgard/sdk';
import { isFinished, isLow, meanConfidence, motion, percent, workflowRecord, workflowStages } from './facts.ts';

const wf = (change: Partial<HeimdallQueuedWorkflow> = {}): HeimdallQueuedWorkflow => ({
  id: 'wf-1', title: 'cue', stage: 'proposed', owner: 'user:a', opts: 0, age: '—',
  status: 'gated', statusLabel: 'AWAITING DECISION', humanGated: true, ...change,
});
const at = (state: 'proposed' | 'ready' | 'expired' | 'unconfirmed' | 'done' | 'failed') => ({
  state, actionType: 'cue', mode: 'direct' as const, receiver: 'r', params: {}, until: null, proposer: 'user:a', outcome: null,
});

/** [AC-M-4] */
test('what nobody said is a dash, not a number', () => {
  assert.equal(percent(undefined), '—');
  assert.equal(percent(0), '0%');
  assert.equal(isLow(undefined), false);
  assert.equal(isLow(54), true);
  assert.equal(meanConfidence([undefined, undefined]), '—');
  assert.equal(meanConfidence([90, undefined, 80]), '85.0%');
  assert.equal(motion({ alt: '—' }), '');
  assert.equal(motion({ hdg: 7, spd: 420, alt: '—' }), '007° · 420');
  assert.equal(motion({ hdg: 78, spd: 460, alt: 'FL340' }, ' KT'), '078° · 460 KT · FL340');
});

/** [RF-H-4] [NFR-AI-1] */
test('a denied workflow is never shown as authorised or carried out', () => {
  for (const w of [wf({ stage: 'denied', denied: true, humanGated: false }), wf({ stage: 'denied', humanGated: false })]) {
    assert.deepEqual(workflowStages(w), [['Proposed', 'done'], ['Denied by a person', 'stopped'], ['Carried out', 'stopped']]);
    assert.equal(isFinished(w), true);
  }
  assert.equal(workflowStages(wf(), 'rejected')[1]![1], 'stopped');
});

test('each stage is ticked only once it has happened', () => {
  const states = (w: HeimdallQueuedWorkflow, d: 'authorised' | null = null) => workflowStages(w, d).map(([, s]) => s);
  assert.deepEqual(states(wf({ execution: at('proposed') })), ['done', 'waiting', 'waiting']);
  assert.deepEqual(states(wf({ execution: at('proposed') }), 'authorised'), ['done', 'done', 'waiting']);
  assert.deepEqual(states(wf({ humanGated: false, execution: at('ready') })), ['done', 'done', 'waiting']);
  assert.deepEqual(states(wf({ humanGated: false, execution: at('unconfirmed') })), ['done', 'done', 'waiting']);
  assert.deepEqual(states(wf({ humanGated: true, execution: at('expired') }), 'authorised'), ['done', 'waiting', 'waiting']);
  assert.deepEqual(states(wf({ humanGated: false, execution: at('done') })), ['done', 'done', 'done']);
  assert.deepEqual(states(wf({ humanGated: false, execution: at('failed') })), ['done', 'done', 'stopped']);
});

test('a record holds only what is known', () => {
  assert.deepEqual(workflowRecord(wf()), ['workflow   wf-1']);
  assert.deepEqual(
    workflowRecord(wf({ humanGated: false, denied: true, owner: 'user:c', citations: ['entity:R'], auditSeqs: [3, 9] })),
    ['workflow   wf-1', 'denied by  user:c', 'evidence   entity:R', 'ledger     #3 #9'],
  );
});
