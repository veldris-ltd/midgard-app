/* Carrying out authorised Heimdall actions: which types can be carried out and within
 * what limits, where each workflow stands on its way, and the hold on outgoing orders.
 * heimdall-feed enforces all of it; a client uses these to ask for the right values and
 * to show what is true. [RF-H-4] [FR-H-5] */

import type { HeimdallWorkflow } from './heimdall';

/** What one parameter may be. */
export type HeimdallParam =
  | { kind: 'number'; min: number; max: number }
  | { kind: 'choice'; choices: string[] }
  | { kind: 'text'; maxLength: number };

/** How an action type is carried out: as a note inside Heimdall, as an order handed to a
 *  receiving system's own people, or by driving equipment at once. */
export type HeimdallMode = 'note' | 'handoff' | 'direct';

/** An action type that may be proposed. */
export interface HeimdallActionType {
  id: string;
  /** `null` when nothing carries this type out: it can be decided, never executed. */
  mode: HeimdallMode | null;
  /** Who receives its orders; `null` for a note. */
  receiver: string | null;
  params: Record<string, HeimdallParam>;
}

/** What the session may propose, and whether orders are held. */
export interface HeimdallControls {
  /** Whether this session can execute actions and hold orders at all. */
  available: boolean;
  /** Who holds every outgoing order, if anyone does. */
  heldBy: string | null;
  actionTypes: HeimdallActionType[];
}

/** What an action will do, to whom and with what values, and where it stands. Whoever
 *  authorises it sees the same as whoever executes it. [NFR-AI-1] */
export interface HeimdallExecution {
  /** `proposed`: awaiting a decision; `ready` to execute; `expired`, to be authorised again; `unconfirmed`: sent, with no
   *  receipt yet; `done` or `failed`: final. */
  state: 'proposed' | 'ready' | 'expired' | 'unconfirmed' | 'done' | 'failed';
  actionType: string;
  mode: HeimdallMode | null;
  receiver: string | null;
  params: Record<string, string>;
  /** When the authorisation ends, Unix seconds. */
  until: number | null;
  proposer: string | null;
  /** What came of it, as the receiver said. */
  outcome: string | null;
}

/** A workflow as the web console's queue shows it. Its own type, as the picture's is:
 *  `HeimdallWorkflow` is the read model the native clients' types are generated from. */
export interface HeimdallQueuedWorkflow extends HeimdallWorkflow {
  /** Set unless it was denied, where actions can be carried out. */
  execution?: HeimdallExecution;
  /** Whether it was denied. */
  denied?: boolean;
  /** The evidence it cites, where its server lists it. */
  citations?: string[];
  /** Its entries in the workflow ledger. */
  auditSeqs?: number[];
}

/** What executing an action came to. */
export interface HeimdallExecutionResult {
  succeeded: boolean;
  detail: string;
}

/** Why `value` is not allowed for a parameter, or `null` if it is: the same rule
 *  heimdall-feed and the receiver apply. */
export function heimdallParamProblem(spec: HeimdallParam, value: string): string | null {
  switch (spec.kind) {
    case 'number': {
      const n = /^-?(\d+\.?\d*|\.\d+)$/.test(value) ? Number(value) : NaN;
      return n >= spec.min && n <= spec.max ? null : `Enter a number from ${spec.min} to ${spec.max}`;
    }
    case 'choice':
      return spec.choices.includes(value) ? null : 'Choose one';
    case 'text': {
      const length = [...value].length;
      // eslint-disable-next-line no-control-regex
      const printable = !/[\u0000-\u001f\u007f-\u009f]/.test(value);
      return length >= 1 && length <= spec.maxLength && printable
        ? null
        : `Enter 1 to ${spec.maxLength} characters`;
    }
  }
}

/** Whether `subject` is who heimdall-feed recorded as `actor`: a signed-in user is
 *  recorded as `user:<subject>`. */
export function isHeimdallActor(subject: string, actor: string | null): boolean {
  return actor !== null && subject !== '' && (actor === subject || actor === `user:${subject}`);
}
