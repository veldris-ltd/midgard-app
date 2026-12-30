/* What a connected Mimir console reads of the agent: the user's own turns, what the
 * checks on every turn found, what the model server says it serves, and those checks run
 * on request. Counts and turns start again with the gateway. [FR-MI-3] [FR-MI-7]
 * [AC-M-4] */

import { GatewayError } from '../errors';
import type { MarkingLevel } from '../types';
import { sharedRead, type SharedRead, type SharedReadOptions } from './sharedRead';

/** Where a turn can stop, in the order the loop reaches them. */
export type MimirStop = 'input-guardrail' | 'prompt-budget' | 'output-guardrail' | 'eval' | 'step-budget' | 'catalogue';

/** One of the loop's checks on an answer, and whether it passed. */
export interface MimirCheckResult {
  id: string;
  /** What it checks. */
  checks: string;
  passed: boolean;
  /** Whether a failure stops the turn. */
  critical: boolean;
}

/** One question and what became of it. Times are milliseconds. */
export interface MimirTurnRecord {
  id: string;
  /** Seconds since 1970. */
  at: number;
  question: string;
  /** Objects found that the user may read. */
  found: number;
  /** What the model was given; `null` when it was not asked. */
  prompt: { facts: number; leftOut: number; cleaned: number } | null;
  took: { ground: number; think: number; gate: number };
  /** How the model server answered; `null` when it did not, or there is none. */
  served: { model: string; firstTokenMs: number; promptTokens: number; completionTokens: number } | null;
  /** Whether there is one, rather than the built-in reference agent. */
  modelServer: boolean;
  evals: MimirCheckResult[];
  stopped: MimirStop | null;
  answer: string | null;
  citations: string[];
  refusal: { code: string; detail: string } | null;
  /** The ids of what it proposed. */
  proposals: string[];
  /** Its rows in the audit ledger. */
  audit: number[];
}

export interface MimirTurnsView {
  now: number;
  /** The most kept for one user. */
  keeps: number;
  /** Newest first. */
  turns: MimirTurnRecord[];
}

/** What the checks found over everyone's turns since `since`. */
export interface MimirChecksView {
  now: number;
  since: number;
  turns: number;
  answered: number;
  refused: number;
  /** Pieces of text the guardrail rewrote. */
  cleaned: number;
  stopped: { at: MimirStop; turns: number }[];
  evals: { id: string; checks: string; critical: boolean; passed: number; failed: number }[];
}

/** What the model server says of itself. Sizes are bytes. */
export interface MimirModelStatus {
  engine: string;
  /** The verified model; `null` for the reference engine, which has none. */
  model: { id: string; version: string; family: string; sha256: string } | null;
  quant: string;
  /** The highest marking of data it may be given; `null` if not understood. */
  accreditation: { level: MarkingLevel; compartments: string[] } | null;
  /** Why it serves nothing now, or `null` while it does. */
  stopped: string | null;
  checks: { name: string; healthy: boolean }[];
  inFlight: number;
  maxConcurrent: number;
  maxTokens: number;
  maxPromptBytes: number;
}

export interface MimirModelView {
  now: number;
  /** `reference` for a gateway with no model server: its built-in agent answers. */
  said:
    | { source: 'reference' }
    | { source: 'mimir'; asked: number; status: MimirModelStatus }
    /** It did not answer, refused, or is from before it could say. */
    | { source: 'mimir'; asked: number; why: 'silent' | 'refused' | 'older' };
  /** What refuses this user's questions, a prompt being marked with their clearance: the
   *  model's accreditation or the gateway's certificate is below it. `null` when neither
   *  is known to be. */
  refusesYou: 'model' | 'gateway' | null;
  /** The typical times of the latest answers, as the gateway saw them. */
  measured: { answers: number; firstTokenMs: number | null; answerMs: number | null };
}

export interface MimirVerdict {
  verdict: 'allow' | 'sanitise' | 'block';
  categories: ('injection' | 'jailbreak' | 'exfiltration' | 'tool_abuse' | 'obfuscation')[];
  /** What is left of a text that is let through in part. */
  rewritten: string | null;
}

export interface MimirEvalsRun {
  now: number;
  suites: { suite: 'grounding' | 'guardrail'; results: MimirCheckResult[] }[];
}

export interface MimirReads {
  turns: SharedRead<MimirTurnsView>;
  checks: SharedRead<MimirChecksView>;
  model: SharedRead<MimirModelView>;
  /** The guardrail's verdict on `text`, which goes no further. */
  judge(text: string): Promise<MimirVerdict>;
  /** Run the built-in cases now. The model is not asked. */
  runEvals(): Promise<MimirEvalsRun>;
}

/** The reads, `send` being the console's own way to post to its gateway. */
export function createMimirReads(opts: SharedReadOptions, send: (path: string, body: unknown) => Promise<unknown>): MimirReads {
  const known = <T>(answer: unknown, list: keyof T & string): T => {
    if (!Array.isArray((answer as Record<string, unknown> | null)?.[list])) {
      throw new GatewayError(502, 'the server sent an answer this console does not know');
    }
    return answer as T;
  };
  return {
    turns: sharedRead<MimirTurnsView>(opts, '/agent/turns', ['turns']),
    checks: sharedRead<MimirChecksView>(opts, '/agent/checks', ['stopped', 'evals']),
    model: sharedRead<MimirModelView>(opts, '/agent/model', []),
    judge: async (text) => known<MimirVerdict>(await send('/agent/guardrail', { text }), 'categories'),
    runEvals: async () => known<MimirEvalsRun>(await send('/agent/evals', {}), 'suites'),
  };
}
