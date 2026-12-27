/* What the screens may say, worked out from what the server said and nothing else: an
 * unknown value is a dash, and a count is a count of rows. [AC-M-4] */
import type { HeimdallQueuedWorkflow } from '@midgard/sdk';

export const UNKNOWN = '—';

/** A confidence of 0–100 as text, or a dash when nobody gave one. */
export function percent(conf: number | undefined): string {
  return conf === undefined || !Number.isFinite(conf) ? UNKNOWN : `${Math.round(conf)}%`;
}

/** Whether a known confidence is low. An unknown one is not low: it is unknown. */
export function isLow(conf: number | undefined): boolean {
  return conf !== undefined && conf < 70;
}

/** The mean of the known confidences, or a dash. */
export function meanConfidence(confs: readonly (number | undefined)[]): string {
  const known = confs.filter((c): c is number => c !== undefined && Number.isFinite(c));
  return known.length === 0 ? UNKNOWN : `${(known.reduce((a, b) => a + b, 0) / known.length).toFixed(1)}%`;
}

/** Heading, speed and altitude, each only where it is known. The server gives speed no
 *  unit, so `unit` is given only by the demonstration. */
export function motion(t: { hdg?: number; spd?: number; alt: string }, unit = ''): string {
  const parts: string[] = [];
  if (t.hdg !== undefined && Number.isFinite(t.hdg)) parts.push(`${String(Math.round(t.hdg)).padStart(3, '0')}°`);
  if (t.spd !== undefined && Number.isFinite(t.spd)) parts.push(`${t.spd}${unit}`);
  if (t.alt !== '' && t.alt !== UNKNOWN) parts.push(t.alt);
  return parts.join(' · ');
}

export type StageState = 'done' | 'waiting' | 'stopped';

/** How far a workflow has come. `decided` is a decision made on this screen that the
 *  next read of the queue will show. A denied one stops where it was denied. */
export function workflowStages(
  w: HeimdallQueuedWorkflow,
  decided: 'authorised' | 'rejected' | null = null,
): [string, StageState][] {
  const denied = isDenied(w) || decided === 'rejected';
  const at = w.execution?.state;
  const waiting = w.humanGated && (decided !== 'authorised' || at === 'expired');
  const decision: [string, StageState] = denied
    ? ['Denied by a person', 'stopped']
    : ['Authorised by a person', waiting ? 'waiting' : 'done'];
  const carried: StageState =
    denied || at === 'failed' ? 'stopped' : at === 'done' || (!at && w.stage === 'complete') ? 'done' : 'waiting';
  return [['Proposed', 'done'], decision, [at === 'failed' ? 'Execution failed' : 'Carried out', carried]];
}

export function isDenied(w: HeimdallQueuedWorkflow): boolean {
  return w.denied === true || w.stage === 'denied';
}

/** Whether nothing more will happen to it. */
export function isFinished(w: HeimdallQueuedWorkflow): boolean {
  const at = w.execution?.state;
  return isDenied(w) || at === 'done' || at === 'failed' || (!at && w.stage === 'complete');
}

/** The record of a workflow, a line for each thing known about it. */
export function workflowRecord(w: HeimdallQueuedWorkflow): string[] {
  const line = (k: string, v: string | undefined) => (v ? [`${k.padEnd(10)} ${v}`] : []);
  return [
    ...line('workflow', w.id),
    ...line('proposer', w.execution?.proposer ?? undefined),
    ...line(isDenied(w) ? 'denied by' : 'decided by', w.humanGated ? undefined : w.owner),
    ...line('evidence', w.citations?.join(', ')),
    ...line('ledger', w.auditSeqs?.length ? w.auditSeqs.map((n) => `#${n}`).join(' ') : undefined),
  ];
}
