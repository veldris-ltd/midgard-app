/* The Mimir console against the enclosure: Agent Studio's turns and proposals go to
 * the gateway's governed agent loop (`/api/v1/agent/...`), and a proposal's approval
 * to `/api/v1/approvals`. What the agent did, its checks and its model are in `reads`.
 * The demonstration's agent catalogue, Logic, feedback, and its shapes of sessions,
 * evals, guardrails and models read as empty or refuse (501) here, rather than showing
 * fixtures as if they were the enclosure's. [RF-MI-4] [NFR-AI-1] */

import type { AuditRecord, PolicyContext } from '../types';
import type {
  MimirAgent,
  MimirAgentProposal,
  MimirAgentTurn,
  MimirEval,
  MimirEvalRun,
  MimirFeedbackItem,
  MimirGateway,
  MimirGuardrail,
  MimirGuardrailCheck,
  MimirLogicFn,
  MimirModel,
  MimirSession,
} from '../products/mimir';
import { GatewayError, HumanGateRequiredError } from '../errors';
import { assertSafeBaseUrl } from './baseUrl';
import { createMimirReads, type MimirReads } from './MimirReads';

export interface MimirHttpOptions {
  /** Base URL of the HTTP/JSON edge: https://, or http:// on loopback.
   *  [VLD-ANB-MIDGARD-0014] */
  baseUrl: string;
  /** The session's bearer token. */
  token?: string;
  /** The signed-in session's identity, as `whoami` reports it. */
  policy?: PolicyContext;
  /** Called when the edge answers 401. */
  onUnauthorized?: () => void;
}

const NO_SESSION: PolicyContext = { subject: '', purpose: 'investigation', clearance: 'open', roles: [] };

const notHosted = (what: string) =>
  Promise.reject(new GatewayError(501, `${what} is not hosted by the gateway yet`));

class MimirHttp implements MimirGateway {
  private readonly base: string;
  private readonly token?: string;
  private readonly ctx: PolicyContext;
  private readonly onUnauthorized?: () => void;
  readonly reads: MimirReads;

  constructor(opts: MimirHttpOptions) {
    this.base = assertSafeBaseUrl(opts.baseUrl).replace(/\/$/, '');
    this.token = opts.token;
    this.ctx = opts.policy ?? NO_SESSION;
    this.onUnauthorized = opts.onUnauthorized;
    this.reads = createMimirReads(opts, (path, body) => this.send('POST', path, body));
  }

  policy(): PolicyContext {
    return this.ctx;
  }

  private async send<T>(method: 'GET' | 'POST', path: string, body?: unknown): Promise<T> {
    const headers: Record<string, string> = { 'Content-Type': 'application/json' };
    if (this.token) headers.Authorization = `Bearer ${this.token}`;
    const res = await fetch(`${this.base}${path}`, {
      method,
      headers,
      ...(body === undefined ? {} : { body: JSON.stringify(body) }),
    });
    if (!res.ok) {
      const j = (await res.json().catch(() => ({}))) as { error?: string };
      const message = j.error ?? `http-gateway ${path} → ${res.status}`;
      if (res.status === 401) this.onUnauthorized?.();
      if (res.status === 403 && /one-time code/.test(message)) throw new HumanGateRequiredError(path, message);
      throw new GatewayError(res.status, message);
    }
    return (await res.json()) as T;
  }

  // Act ------------------------------------------------------------------------
  async agentTurn(message: string): Promise<MimirAgentTurn> {
    try {
      return await this.send<MimirAgentTurn>('POST', '/agent/turn', { message });
    } finally {
      // It is one more turn, for the screens that list and count them.
      this.reads.turns.forget();
      this.reads.checks.forget();
    }
  }

  listAgentActions(): Promise<MimirAgentProposal[]> {
    return this.send<MimirAgentProposal[]>('GET', '/agent/actions');
  }

  async decideAgentApproval(approvalId: string, approve: boolean, oneTimeCode?: string): Promise<void> {
    const verb = approve ? 'approve' : 'reject';
    await this.send('POST', `/approvals/${encodeURIComponent(approvalId)}/${verb}`, oneTimeCode ? { totp: oneTimeCode } : {});
  }

  private step(id: string, step: 'execute' | 'withdraw' | 'undo'): Promise<MimirAgentProposal> {
    return this.send<MimirAgentProposal>('POST', `/agent/actions/${encodeURIComponent(id)}/${step}`);
  }

  executeAgentAction(id: string): Promise<MimirAgentProposal> {
    return this.step(id, 'execute');
  }

  withdrawAgentAction(id: string): Promise<MimirAgentProposal> {
    return this.step(id, 'withdraw');
  }

  undoAgentAction(id: string): Promise<MimirAgentProposal> {
    return this.step(id, 'undo');
  }

  // Not hosted yet -------------------------------------------------------------
  listAgents(): Promise<MimirAgent[]> {
    return Promise.resolve([]);
  }
  getLogic(_agentId: string): Promise<MimirLogicFn> {
    return notHosted('The Logic builder');
  }
  listSessions(): Promise<MimirSession[]> {
    return Promise.resolve([]);
  }
  getSessionTrace(_id: string): Promise<MimirSession> {
    return notHosted('Session traces');
  }
  listEvals(): Promise<MimirEval[]> {
    return Promise.resolve([]);
  }
  runEval(_id: string): Promise<MimirEvalRun> {
    return notHosted('Running an eval');
  }
  listGuardrails(): Promise<MimirGuardrail[]> {
    return Promise.resolve([]);
  }
  simulateGuardrail(_input: string): Promise<MimirGuardrailCheck> {
    return notHosted('The guardrail check');
  }
  listFeedback(): Promise<MimirFeedbackItem[]> {
    return Promise.resolve([]);
  }
  listModels(): Promise<MimirModel[]> {
    return Promise.resolve([]);
  }

  /** A poll of the gateway's ledger view, emitting rows not seen before. */
  auditStream(onRecord: (record: AuditRecord) => void): () => void {
    const seen = new Set<string>();
    let stopped = false;
    const read = () => this.send<AuditRecord[]>('GET', '/audit?limit=40');
    const tick = async () => {
      try {
        for (const rec of [...(await read())].reverse()) {
          if (!seen.has(rec.id)) {
            seen.add(rec.id);
            if (!stopped && rec.resource !== '/api/v1/audit') onRecord(rec);
          }
        }
      } catch {
        /* transient; retry on the next tick */
      }
    };
    read()
      .then((r) => r.forEach((x) => seen.add(x.id)))
      .catch(() => {});
    const timer = setInterval(tick, 4200);
    return () => {
      stopped = true;
      clearInterval(timer);
    };
  }
}

/** The Mimir console's HTTP gateway. */
export function createMimirHttpGateway(opts: MimirHttpOptions): MimirGateway {
  return new MimirHttp(opts);
}
