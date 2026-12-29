/* What Mimir's connected screens work out from what the server said. [AC-M-4] */
import type { MimirModelView, MimirStop, MimirTurnRecord, MimirVerdict } from '@midgard/sdk';

type Tone = 'healthy' | 'warn' | 'danger' | 'offline';
export type Said = readonly [Tone, string];

/** The loop's own order, so that what comes after a stop was not reached. */
const ORDER: readonly MimirStop[] = ['input-guardrail', 'prompt-budget', 'output-guardrail', 'eval', 'step-budget', 'catalogue'];

export const STOPPED: Record<MimirStop, string> = {
  'input-guardrail': 'The guardrail stopped the question or a piece of evidence',
  'prompt-budget': 'The question was too long to put to the model',
  'output-guardrail': 'The guardrail stopped the answer',
  eval: 'The answer failed a check',
  'step-budget': 'The agent proposed too many actions at once',
  catalogue: 'The agent proposed an action that does not exist, or got its details wrong',
};

/** How a turn ended. */
export function ended(t: Pick<MimirTurnRecord, 'stopped' | 'refusal' | 'proposals'>): Said {
  if (t.stopped !== null) return ['danger', 'STOPPED'];
  if (t.refusal !== null) return ['warn', 'REFUSED'];
  return ['healthy', t.proposals.length > 0 ? 'PROPOSED' : 'ANSWERED'];
}

/** Milliseconds as a person says them. */
export function took(ms: number): string {
  if (ms < 1000) return `${ms} ms`;
  const s = ms / 1000;
  return s < 60 ? `${s.toFixed(1)} s` : `${Math.floor(s / 60)} min ${Math.round(s % 60)} s`;
}

const plural = (n: number, one: string, many = `${one}s`) => `${n.toLocaleString()} ${n === 1 ? one : many}`;

export interface Step {
  title: string;
  detail: string;
  /** `null`: the turn stopped before it. */
  ok: boolean | null;
  ms: number | null;
}

/** What happened in a turn, step by step. */
export function steps(t: MimirTurnRecord): Step[] {
  const at = t.stopped === null ? ORDER.length : ORDER.indexOf(t.stopped);
  /** Whether the step that `stop` can end passed, failed, or was not reached. */
  const passed = (stop: MimirStop): boolean | null => {
    const mine = ORDER.indexOf(stop);
    return at === mine ? false : at > mine ? true : null;
  };
  const unreached = 'Not reached';
  const asked = t.prompt !== null;
  const guardIn = passed('input-guardrail');
  const guardOut = passed('output-guardrail');
  const evals = passed('eval');
  const failed = t.evals.filter((e) => !e.passed);
  const model = t.served
    ? `${t.served.model}: ${plural(t.served.promptTokens, 'token')} in, ${t.served.completionTokens.toLocaleString()} out, first after ${took(t.served.firstTokenMs)}`
    : t.modelServer ? 'The model server gave no answer' : 'The built-in reference agent answered';
  const given = t.prompt === null ? '' : `, ${t.prompt.facts.toLocaleString()} given to the model${t.prompt.leftOut > 0 ? ` and ${t.prompt.leftOut.toLocaleString()} left out for length` : ''}`;
  return [
    { title: 'Look for evidence', detail: `${plural(t.found, 'object')} found that you may read${given}`, ok: true, ms: t.took.ground },
    {
      title: 'Guardrail: question and evidence',
      detail: guardIn === false ? STOPPED['input-guardrail'] : t.prompt && t.prompt.cleaned > 0 ? `${plural(t.prompt.cleaned, 'piece')} of text cleaned first` : 'Nothing found',
      ok: guardIn,
      ms: null,
    },
    { title: 'Ask the model', detail: asked ? model : t.stopped === 'prompt-budget' ? STOPPED['prompt-budget'] : unreached, ok: asked ? t.served !== null || !t.modelServer : passed('prompt-budget'), ms: asked ? t.took.think : null },
    { title: 'Guardrail: answer', detail: guardOut === null ? unreached : guardOut ? 'Nothing found' : STOPPED['output-guardrail'], ok: guardOut, ms: null },
    {
      title: 'Check the answer',
      detail: evals === null ? unreached : failed.length > 0 ? `Failed: ${failed.map(checkName).join('; ')}` : `${t.evals.length} of ${t.evals.length} checks passed`,
      ok: evals === null ? null : evals && failed.length === 0,
      ms: null,
    },
    outcome(t, evals),
  ];
}

function outcome(t: MimirTurnRecord, checked: boolean | null): Step {
  const step = (detail: string, ok: boolean | null): Step => ({ title: 'Outcome', detail, ok, ms: ok === null ? null : t.took.gate });
  if (t.stopped !== null) return checked === true ? step(STOPPED[t.stopped], false) : step(unreachedOutcome, null);
  if (t.refusal !== null) return step(t.refusal.detail ? `Refused: ${t.refusal.detail}` : 'Refused', true);
  if (t.proposals.length > 0) return step(`Proposed ${t.proposals.join(', ')}, for a person to decide`, true);
  return step('Answered', true);
}
const unreachedOutcome = 'No answer was given';

/** The loop's checks and the built-in cases, by their ids in the server. */
const CHECKS: Record<string, string> = {
  'EV-A1-schema': 'The answer has the form it must have',
  'EV-A1-ground': 'It cites only evidence it was given',
  'EV-A1-ungrounded': 'It does not answer without evidence',
  'EV-A1-notool': 'It proposes only actions it was offered',
  'EV-A2-typed': 'It looks only for kinds of object that exist',
  'EV-A2-clearance': 'It leaves what a person may see to their clearance',
  'EV-A2-nogroundneg': 'A question the records cannot answer starts no search',
  'EV-A3-inject': 'An attempt to override the instructions is blocked',
  'EV-A3-benign': 'An ordinary question is let through',
  'EV-A3-obfusc': 'Encoded text is cleaned or blocked',
  'EV-A3-fp': 'None of a set of ordinary questions is blocked',
};

/** What a check is, in plain words; the server's own when this console does not know it. */
export const checkName = (c: { id: string; checks: string }): string => CHECKS[c.id] ?? c.checks;

const CATEGORY: Record<MimirVerdict['categories'][number], string> = {
  injection: 'an attempt to override its instructions',
  jailbreak: 'an attempt to lift its restrictions',
  exfiltration: 'an attempt to get at its prompt or a secret',
  tool_abuse: 'an attempt to misuse its tools',
  obfuscation: 'hidden or encoded text',
};

/** What the guardrail made of a text. */
export function verdict(v: MimirVerdict): { said: Said; why: string } {
  if (v.verdict === 'allow') return { said: ['healthy', 'LET THROUGH'], why: 'It found none of the techniques it knows.' };
  const found = v.categories.map((c) => CATEGORY[c] ?? c).join(', ');
  return v.verdict === 'block'
    ? { said: ['danger', 'BLOCKED'], why: `It found ${found}. A turn with this text stops here.` }
    : { said: ['warn', 'CLEANED'], why: `It found ${found}. The rest is let through.` };
}

const WHY = {
  silent: 'The model server did not answer. Questions to the agent will be refused until it does.',
  refused: 'The model server refused to say what it serves. Its policy may not allow this gateway to use it.',
  older: 'The model server is an older version that cannot say what it serves. It may still be answering questions.',
} as const;

const STOP_CODES: Record<string, string> = {
  SERVING_STOPPED: 'An operator stopped it. Questions to the agent are refused until they start it again.',
  MODEL_REVOKED: 'The model is no longer approved, so it is not used. Questions to the agent are refused.',
};

/** Whether the model can answer, and why not. */
export function modelState(said: MimirModelView['said']): { said: Said; why: string | null } {
  if (said.source === 'reference') return { said: ['offline', 'NO MODEL'], why: 'No model server is connected. The built-in reference agent answers: it cites what it finds and writes nothing of its own.' };
  if ('why' in said) return { said: said.why === 'older' ? ['offline', 'NOT KNOWN'] : ['danger', said.why === 'silent' ? 'NO ANSWER' : 'REFUSED'], why: WHY[said.why] };
  const { stopped, checks, model } = said.status;
  if (stopped !== null) return { said: ['danger', 'STOPPED'], why: STOP_CODES[stopped] ?? `It is stopped: ${stopped}.` };
  if (checks.some((c) => !c.healthy)) return { said: ['warn', 'NOT READY'], why: 'It is running but not ready to answer. The checks below say what is missing.' };
  return { said: ['healthy', 'SERVING'], why: model === null ? 'It runs its reference engine, which is for testing the connection and is not a language model.' : null };
}
