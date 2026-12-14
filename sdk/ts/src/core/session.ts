/* The client core, as the consoles reach it from a native shell's webview (the Windows
 * client, clients/shells/desktop-tauri): the shell's host owns the core and offers a
 * fixed list of commands; this file is the one place that calls them. [FR-C-1] [DD-6]
 * [RF-CL-5] [AC-C-13]
 *
 * Every read is a collection of the core's (`rows`), clearance-filtered there: a row
 * above the signed-in persona arrives withheld, with no content, and is left out here.
 * Every action is a core verb (`request_action`), decided and audited by the core with
 * its human gates and roles, then sent (`sync_now`) and read back (`action_status`).
 * The collections and verbs are the ones the web mocks were extracted to and ported to
 * (clients/demo/tools/extract-fixtures.mjs, clients/core/src/demo/actions/), so each
 * console's gateway maps method for method. */

import { GatewayError, HumanGateRequiredError } from '../errors';
import type { AuditRecord, MarkingLevel, PolicyContext } from '../types';

/** The host's command call: Tauri's `invoke`, or a test's fake. */
export type CoreInvoke = <T>(command: string, args?: Record<string, unknown>) => Promise<T>;

/** A row as the host's `rows` command gives it. */
export interface CoreRow {
  position: number;
  id: string | null;
  markingLevel: MarkingLevel;
  markingLabel: string;
  withheld: boolean;
  signature: 'verified' | 'device' | 'unsigned' | null;
  item: unknown;
}

/** The signed-in persona, as the host's `sign_in` gives it. */
export interface CorePersona {
  id: string;
  display: string;
  role: string;
  clearanceLabel: string;
  roles: string[];
}

interface Queued {
  actionId: string;
}

interface ActionState {
  actionId: string;
  state: 'queued' | 'applied' | 'refused' | 'conflict' | 'unknown';
  reason: string | null;
  auditId: string | null;
  result: string | null;
}

/** The webview's own `invoke`, from the internals Tauri puts in every page of the app.
 * No `@tauri-apps/api` dependency: the one function is all this needs. */
export function tauriInvoke(): CoreInvoke {
  const internals = (globalThis as { __TAURI_INTERNALS__?: { invoke: CoreInvoke } }).__TAURI_INTERNALS__;
  if (!internals) {
    throw new Error('The client core is reached only from the Midgard app: no host here.');
  }
  return (command, args) => internals.invoke(command, args);
}

/** The persona's clearance level, from its label (`CONFIDENTIAL // OPS-N, SIG`). */
export function clearanceOf(label: string): MarkingLevel {
  const word = label.split(/[\s/]/)[0]?.toLowerCase();
  if (word === 'confidential' || word === 'restricted' || word === 'internal' || word === 'open') return word;
  return 'open';
}

/** How often an audit stream looks for new records. */
export const AUDIT_POLL_MS = 4000;

/** The session the host has signed in, or `null` when the client is locked (the page
 * then sends the user to sign in). */
export async function openCoreSession(invoke: CoreInvoke): Promise<CoreSession | null> {
  const persona = await invoke<CorePersona | null>('persona');
  return persona ? new CoreSession(invoke, persona) : null;
}

/** One signed-in session of the core, shared by every console's gateway. */
export class CoreSession {
  readonly invoke: CoreInvoke;
  readonly persona: CorePersona;

  constructor(invoke: CoreInvoke, persona: CorePersona) {
    this.invoke = invoke;
    this.persona = persona;
  }

  /** The policy context the mocks give, with this persona as subject. */
  policy(purpose: string): PolicyContext {
    return {
      subject: this.persona.id,
      purpose,
      clearance: clearanceOf(this.persona.clearanceLabel),
      roles: [...this.persona.roles],
    };
  }

  /** A collection's rows this persona may see, in order. */
  async rows<T>(collection: string): Promise<{ id: string; item: T }[]> {
    const rows = await this.invoke<CoreRow[]>('rows', { collection });
    return rows
      .filter((r) => !r.withheld && r.id !== null)
      .sort((a, b) => a.position - b.position)
      .map((r) => ({ id: r.id as string, item: r.item as T }));
  }

  /** A collection's items. */
  async items<T>(collection: string): Promise<T[]> {
    return (await this.rows<T>(collection)).map((r) => r.item);
  }

  /** A one-row collection's item (`admin.overview`, `forge.transform`, …). */
  async one<T>(collection: string): Promise<T> {
    const [first] = await this.items<T>(collection);
    if (first === undefined) throw new GatewayError(404, `${collection} is not available to this persona`);
    return first;
  }

  /** Audit records, as the consoles show them: the core's signature status in words
   * (`ML-DSA ✓` only where a signature verified: on this device, or in the signed
   * dataset), never the source's own claim. */
  async audit(collection: string, limit?: number): Promise<AuditRecord[]> {
    const rows = await this.invoke<CoreRow[]>('rows', { collection });
    const records = rows
      .filter((r) => !r.withheld && r.id !== null)
      .sort((a, b) => a.position - b.position)
      .map((r) => ({
        ...(r.item as AuditRecord),
        pqSignature: r.signature === 'verified' || r.signature === 'device' ? 'ML-DSA ✓' : 'unsigned',
      }));
    return limit === undefined ? records : records.slice(0, limit);
  }

  /** New records as they appear in `collection`, looked for every `AUDIT_POLL_MS`; the
   * returned function stops it. Records already there when it starts are not sent. */
  auditStream(collection: string, onRecord: (record: AuditRecord) => void): () => void {
    let seen: Set<string> | null = null;
    let stopped = false;
    const look = async () => {
      try {
        const records = await this.audit(collection);
        if (stopped) return;
        if (seen === null) {
          seen = new Set(records.map((r) => r.id));
          return;
        }
        for (const r of [...records].reverse()) {
          if (!seen.has(r.id)) {
            seen.add(r.id);
            onRecord(r);
          }
        }
      } catch {
        // Locked, or offline with nothing cached: the next look tries again.
      }
    };
    void look();
    const timer = setInterval(() => void look(), AUDIT_POLL_MS);
    return () => {
      stopped = true;
      clearInterval(timer);
    };
  }

  /** Run a core verb on `target` (`<collection>/<row id>`, or `<collection>/*`): the
   * target's collection is read first (the core acts only on what this persona has
   * read), then the action is queued, sent and read back. Its result (the mock
   * method's answer, as JSON) comes back with the audit id beside it.
   *
   * A refusal is thrown in the gateways' own terms: the human gate as
   * `HumanGateRequiredError` (or what `gate` makes of it), anything else as a
   * `GatewayError` (403 refused, 409 conflict, 503 still queued offline). */
  async act(
    verb: string,
    target: string,
    params: Record<string, string> = {},
    gate?: (reason: string) => Error,
  ): Promise<{ result: unknown; auditId: string | null }> {
    const collection = target.slice(0, target.indexOf('/'));
    await this.invoke('rows', { collection });
    const queued = await this.invoke<Queued>('request_action', {
      action: { verb, target, params: Object.entries(params) },
    });
    await this.invoke('sync_now');
    const s = await this.invoke<ActionState>('action_status', { actionId: queued.actionId });
    switch (s.state) {
      case 'applied':
        return { result: s.result === null ? null : JSON.parse(s.result), auditId: s.auditId };
      case 'refused': {
        const reason = s.reason ?? `${verb} was refused`;
        if (/^Human gate required/.test(reason)) {
          throw gate ? gate(reason) : new HumanGateRequiredError(verb, reason);
        }
        throw new GatewayError(403, reason);
      }
      case 'conflict':
        throw new GatewayError(409, s.reason ?? `${verb}: the target changed`);
      case 'queued':
        throw new GatewayError(503, 'Queued: the action is sent when this device is back online.');
      default:
        throw new GatewayError(404, `${verb}: no such action`);
    }
  }

  /** `act`, with the result an object and the audit id merged into it, as the mock
   * methods answer. */
  async actFor<T>(
    verb: string,
    target: string,
    params: Record<string, string> = {},
    gate?: (reason: string) => Error,
  ): Promise<T> {
    const { result, auditId } = await this.act(verb, target, params, gate);
    const base = result !== null && typeof result === 'object' && !Array.isArray(result) ? result : {};
    return { ...(base as object), ...(auditId === null ? {} : { auditId }) } as T;
  }
}
