/* The Heimdall console against the enclosure: the gateway's `/api/v1/heimdall/...`
 * routes, which it relays for the signed-in user to heimdall-feed over PQ-mTLS. The
 * picture holds only what the user's clearance dominates; options are generated only
 * from that, and refused whole when ungrounded; a decision needs the decider's one-time
 * code and someone other than the proposer. [RF-CA-10] [RF-H-4] [NFR-AI-1] [NFR-SEC-2]
 *
 * heimdall-feed serves the fused picture and the workflow. It has no feed telemetry
 * (rates, latency), no replica sites and no tactical fields beyond an entity's
 * attributes, so those are absent or empty here rather than invented. [AC-M-4] */

import type { AuditRecord, MarkingLevel, PolicyContext } from '../types';
import type {
  HeimdallDecision,
  HeimdallGateway,
  HeimdallLayerId,
  HeimdallOption,
  HeimdallOptionsAnswer,
  HeimdallState,
  HeimdallSyncSite,
} from '../products/heimdall';
import type {
  HeimdallActionType,
  HeimdallControls,
  HeimdallExecution,
  HeimdallExecutionResult,
  HeimdallMode,
  HeimdallParam,
  HeimdallQueuedWorkflow,
} from '../products/heimdallOrders';
import type {
  HeimdallCatalogueEntity,
  HeimdallListedFeed,
  HeimdallPictureLayer,
  HeimdallPictureTrack,
  HeimdallPictureView,
} from '../products/heimdallPicture';
import { GatewayError, HumanGateRequiredError } from '../errors';
import { assertSafeBaseUrl } from './baseUrl';

export interface HeimdallHttpOptions {
  /** Base URL of the HTTP/JSON edge, e.g. http://127.0.0.1:7710/api/v1: https://, or
   *  http:// on loopback. [VLD-ANB-MIDGARD-0014] */
  baseUrl: string;
  /** The session's bearer token. */
  token?: string;
  /** The signed-in session's identity, as `whoami` reports it. */
  policy?: PolicyContext;
  /** Called when the edge answers 401. */
  onUnauthorized?: () => void;
}

/** An entity as heimdall-feed sends it. */
interface WireEntity {
  id: string;
  kind: string;
  layer: string;
  sources: string[];
  firstSeen: number;
  lastSeen: number;
  stale: boolean;
  observations: number;
  classification: { label: string; source: string; rationale: string } | null;
  marking: { band: string; compartments: string[] };
  attributes: Record<string, string | number | boolean>;
  notes?: { text: string; by: string | null }[];
}

interface WirePage {
  layers: { id: string; name: string; visible: boolean }[];
  entities: WireEntity[];
  total: number;
  truncated: boolean;
}

interface WireWorkflow {
  id: string;
  actionType: string;
  class: string;
  rationale: string;
  citations: string[];
  state: 'proposed' | 'authorised' | 'denied' | 'executing' | 'executed';
  proposer: string | null;
  decidedBy: string | null;
  outcome: string | null;
  option: string | null;
  auditSeqs: number[];
  params?: Record<string, string>;
  mode?: HeimdallMode | null;
  authorisedUntil?: number | null;
  expired?: boolean;
}

interface WireActionType {
  actionType: string;
  mode: HeimdallMode | null;
  receiver: string | null;
  params: Record<string, { min: number; max: number } | { choice: string[] } | { text: number }>;
}

interface WireWorkflows {
  workflows: WireWorkflow[];
  ordersHeldBy?: string | null;
  actionTypes?: WireActionType[];
}

interface WireOptions {
  status: HeimdallOptionsAnswer['status'];
  id: string;
  reason?: string;
  options?: { rank: number; title: string; summary: string; citations: string[] }[];
}

const NO_SESSION: PolicyContext = { subject: '', purpose: 'operations', clearance: 'open', roles: [] };
const LAYERS: readonly HeimdallLayerId[] = ['air', 'maritime', 'ground', 'feeds'];
const LAYER_LABELS: Record<HeimdallLayerId, string> = { air: 'Air', maritime: 'Maritime', ground: 'Ground', feeds: 'Other' };
const BANDS: readonly MarkingLevel[] = ['open', 'internal', 'restricted', 'confidential'];
/** The most picture pages one read follows. */
const MAX_PAGES = 20;

function layerOf(id: string): HeimdallLayerId {
  const known = LAYERS.find((l) => l === id);
  if (known) return known;
  if (/sea|marit|vessel|ais/i.test(id)) return 'maritime';
  if (/air|adsb|radar/i.test(id)) return 'air';
  if (/ground|land/i.test(id)) return 'ground';
  return 'feeds';
}

function num(v: unknown): number | undefined {
  return typeof v === 'number' && Number.isFinite(v) ? v : undefined;
}

function when(seconds: number): string {
  return Number.isFinite(seconds) && seconds > 0 ? new Date(seconds * 1000).toISOString().replace('.000Z', 'Z') : '—';
}

/** The entity as the catalogue lists it. */
export function heimdallEntity(e: WireEntity): HeimdallCatalogueEntity {
  const conf = num(e.attributes.confidence);
  return {
    id: e.id,
    cls: (e.classification?.label ?? 'unknown').toUpperCase(),
    ...(conf === undefined ? {} : { conf: Math.round(conf <= 1 ? conf * 100 : conf) }),
    feeds: e.sources.length,
    track: e.attributes.anomalous === true ? 'anomalous' : 'stable',
    firstSeen: when(e.firstSeen),
    lastSeen: when(e.lastSeen),
    layer: layerOf(e.layer),
    sources: e.sources,
    ...(e.classification
      ? { classifiedBy: { source: e.classification.source, rationale: e.classification.rationale } }
      : {}),
    marking: BANDS.find((b) => b === e.marking.band) ?? 'confidential',
    compartment: e.marking.compartments.length ? e.marking.compartments.join(',') : null,
    status: e.stale ? 'warn' : 'online',
    statusLabel: e.stale ? 'STALE' : 'LIVE',
  };
}

/** The entity as the picture draws it: placed by its `lat`/`lon` attributes when it
 *  has them, and otherwise left off the 2D layout and the globe. */
export function heimdallTrack(e: WireEntity): HeimdallPictureTrack {
  const lat = num(e.attributes.lat ?? e.attributes.latitude);
  const lon = num(e.attributes.lon ?? e.attributes.longitude);
  const placed = lat !== undefined && lon !== undefined;
  const alt = num(e.attributes.altitude ?? e.attributes.alt);
  const entity = heimdallEntity(e);
  const hdg = num(e.attributes.heading);
  const spd = num(e.attributes.speed);
  return {
    id: e.id,
    cls: entity.cls,
    ...(entity.conf === undefined ? {} : { conf: entity.conf / 100 }),
    x: placed ? ((lon + 180) / 360) * 100 : Number.NaN,
    y: placed ? ((90 - lat) / 180) * 100 : Number.NaN,
    ...(placed ? { lat, lon } : {}),
    layer: layerOf(e.layer),
    track: entity.track,
    ...(hdg === undefined ? {} : { hdg }),
    ...(spd === undefined ? {} : { spd }),
    alt: alt === undefined ? '—' : String(alt),
    feeds: e.sources.length,
    ...(e.notes?.length ? { notes: e.notes.map(({ text, by }) => ({ text, by })) } : {}),
  };
}

const WORKFLOW_STATE: Record<WireWorkflow['state'], [HeimdallState, string]> = {
  proposed: ['gated', 'AWAITING DECISION'],
  authorised: ['secure', 'AUTHORISED'],
  denied: ['offline', 'DENIED'],
  // The order may have left and its receipt is not in: executing again asks for it.
  executing: ['warn', 'AWAITING RECEIPT'],
  executed: ['healthy', 'EXECUTED'],
};

function param(p: WireActionType['params'][string]): HeimdallParam {
  if ('choice' in p) return { kind: 'choice', choices: p.choice };
  if ('text' in p) return { kind: 'text', maxLength: p.text };
  return { kind: 'number', min: p.min, max: p.max };
}

function actionType(t: WireActionType): HeimdallActionType {
  return {
    id: t.actionType,
    mode: t.mode,
    receiver: t.receiver,
    params: Object.fromEntries(Object.entries(t.params).map(([name, p]) => [name, param(p)])),
  };
}

/** What a workflow will do, and where it stands on its way to being carried out: from
 *  its proposal on, so whoever authorises it sees its values and receiver. [NFR-AI-1] */
function execution(w: WireWorkflow, receiver: string | null): HeimdallExecution | undefined {
  if (w.state === 'denied') return undefined;
  const failed = w.outcome?.startsWith('failed') ?? false;
  const state =
    w.state === 'proposed' ? 'proposed'
    : w.state === 'executed' ? (failed ? 'failed' : 'done')
    : w.state === 'executing' ? 'unconfirmed'
    : w.expired ? 'expired'
    : 'ready';
  return {
    state,
    actionType: w.actionType,
    mode: w.mode ?? null,
    receiver,
    params: w.params ?? {},
    until: w.authorisedUntil ?? null,
    proposer: w.proposer,
    outcome: w.outcome,
  };
}

/** A workflow as the queue lists it, its orders going to `receiver`. An authorisation
 *  that has expired awaits a decision again. */
export function heimdallWorkflow(w: WireWorkflow, receiver: string | null = null): HeimdallQueuedWorkflow {
  const at = execution(w, receiver);
  const [status, statusLabel]: [HeimdallState, string] =
    at?.state === 'expired' ? ['gated', 'AUTHORISATION EXPIRED']
    : at?.state === 'failed' ? ['warn', 'FAILED']
    : WORKFLOW_STATE[w.state] ?? ['warn', w.state.toUpperCase()];
  return {
    id: w.id,
    title: `${w.actionType} · ${w.rationale}`,
    stage: w.state,
    owner: w.decidedBy ?? w.proposer ?? '—',
    opts: w.option ? 1 : 0,
    age: '—',
    status,
    statusLabel,
    humanGated: w.state === 'proposed' || at?.state === 'expired',
    denied: w.state === 'denied',
    citations: w.citations,
    auditSeqs: w.auditSeqs,
    ...(at ? { execution: at } : {}),
  };
}

class HeimdallHttp implements HeimdallGateway {
  private readonly base: string;
  private readonly token?: string;
  private readonly ctx: PolicyContext;
  private readonly onUnauthorized?: () => void;

  constructor(opts: HeimdallHttpOptions) {
    this.base = assertSafeBaseUrl(opts.baseUrl).replace(/\/$/, '');
    this.token = opts.token;
    this.ctx = opts.policy ?? NO_SESSION;
    this.onUnauthorized = opts.onUnauthorized;
  }

  policy(): PolicyContext {
    return this.ctx;
  }

  private headers(): HeadersInit {
    const h: Record<string, string> = { 'Content-Type': 'application/json' };
    if (this.token) h.Authorization = `Bearer ${this.token}`;
    return h;
  }

  private async send<T>(method: 'GET' | 'POST', path: string, body?: unknown): Promise<T> {
    const res = await fetch(`${this.base}${path}`, {
      method,
      headers: this.headers(),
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

  /** Every page of the picture the user may read. */
  private async entities(): Promise<{ page: WirePage; entities: WireEntity[] }> {
    let offset = 0;
    let first: WirePage | undefined;
    const all: WireEntity[] = [];
    for (let i = 0; i < MAX_PAGES; i++) {
      const page = await this.send<WirePage>('GET', `/heimdall/picture?offset=${offset}`);
      first ??= page;
      all.push(...page.entities);
      if (!page.truncated || page.entities.length === 0) break;
      offset += page.entities.length;
    }
    return { page: first!, entities: all };
  }

  async getPicture(): Promise<HeimdallPictureView> {
    const { page, entities } = await this.entities();
    const layers = new Map<HeimdallLayerId, boolean>();
    for (const l of page.layers) {
      const id = layerOf(l.id);
      layers.set(id, (layers.get(id) ?? false) || l.visible);
    }
    for (const e of entities) if (!layers.has(layerOf(e.layer))) layers.set(layerOf(e.layer), true);
    const pictureLayers: HeimdallPictureLayer[] = [...layers].map(([id, active]) => ({ id, label: LAYER_LABELS[id], active }));
    return { layers: pictureLayers, tracks: entities.map(heimdallTrack), entities: entities.map(heimdallEntity), total: page.total };
  }

  /** The feeds behind the entities the user may read; each was admitted only after
   *  its signature verified against its certified key. */
  async listFeeds(): Promise<HeimdallListedFeed[]> {
    const { entities } = await this.entities();
    const feeds = new Map<string, { kinds: Map<string, number>; entities: number }>();
    for (const e of entities) {
      for (const f of new Set(e.sources)) {
        const seen = feeds.get(f) ?? { kinds: new Map<string, number>(), entities: 0 };
        seen.kinds.set(e.kind, (seen.kinds.get(e.kind) ?? 0) + 1);
        seen.entities += 1;
        feeds.set(f, seen);
      }
    }
    return [...feeds].map(([name, f]) => ({
      name,
      kind: [...f.kinds].sort((a, b) => b[1] - a[1])[0]?.[0] ?? '—',
      entities: f.entities,
      auth: true,
      status: 'secure',
      statusLabel: 'VERIFIED',
    }));
  }

  async listEntities(): Promise<HeimdallCatalogueEntity[]> {
    return (await this.entities()).entities.map(heimdallEntity);
  }

  /** heimdall-feed replicates to no site. */
  listSyncSites(): Promise<HeimdallSyncSite[]> {
    return Promise.resolve([]);
  }

  private workflows(): Promise<WireWorkflows> {
    return this.send<WireWorkflows>('GET', '/heimdall/workflows');
  }

  async listWorkflows(): Promise<HeimdallQueuedWorkflow[]> {
    const { workflows, actionTypes } = await this.workflows();
    const receivers = new Map((actionTypes ?? []).map((t) => [t.actionType, t.receiver]));
    return workflows.map((w) => heimdallWorkflow(w, receivers.get(w.actionType) ?? null));
  }

  async getControls(): Promise<HeimdallControls> {
    const { ordersHeldBy, actionTypes } = await this.workflows();
    return { available: true, heldBy: ordersHeldBy ?? null, actionTypes: (actionTypes ?? []).map(actionType) };
  }

  async executeWorkflow(id: string, oneTimeCode?: string): Promise<HeimdallExecutionResult> {
    const r = await this.send<{ outcome: string; detail: string }>(
      'POST',
      `/heimdall/workflows/${encodeURIComponent(id)}/execute`,
      oneTimeCode ? { totp: oneTimeCode } : {},
    );
    return { succeeded: r.outcome === 'succeeded', detail: r.detail };
  }

  async holdOrders(): Promise<{ executing: string[] }> {
    const r = await this.send<{ executing?: string[] }>('POST', '/heimdall/orders/hold', {});
    return { executing: r.executing ?? [] };
  }

  async releaseOrders(oneTimeCode?: string): Promise<void> {
    await this.send('POST', '/heimdall/orders/release', oneTimeCode ? { totp: oneTimeCode } : {});
  }

  async authoriseWorkflow(id: string, oneTimeCode?: string): Promise<{ auditId: string; applied: boolean }> {
    const r = await this.decide(id, 'authorise', oneTimeCode);
    return { auditId: r, applied: true };
  }

  async rejectWorkflow(id: string, oneTimeCode?: string): Promise<{ auditId: string }> {
    return { auditId: await this.decide(id, 'deny', oneTimeCode) };
  }

  private async decide(id: string, step: 'authorise' | 'deny', oneTimeCode?: string): Promise<string> {
    const body = oneTimeCode ? { totp: oneTimeCode } : {};
    const r = await this.send<{ auditSeq: number | null }>(
      'POST',
      `/heimdall/workflows/${encodeURIComponent(id)}/${step}`,
      body,
    );
    return r.auditSeq === null ? '—' : String(r.auditSeq);
  }

  async requestOptions(decisionPoint: string): Promise<HeimdallOptionsAnswer> {
    const r = await this.send<WireOptions>('POST', '/heimdall/options', { decisionPoint });
    const options: HeimdallOption[] = (r.options ?? []).map((o) => ({
      rank: o.rank,
      title: o.title,
      why: o.summary,
      cites: o.citations,
    }));
    return { status: r.status, id: r.id, options, ...(r.reason ? { reason: r.reason } : {}) };
  }

  proposeFromOption(
    optionsId: string,
    rank: number,
    actionType: string,
    params: Record<string, string> = {},
  ): Promise<{ id: string }> {
    return this.send<{ id: string }>('POST', '/heimdall/workflows', {
      actionType,
      options: optionsId,
      rank,
      ...(Object.keys(params).length ? { params } : {}),
    });
  }

  /** Each decided or executed workflow, with the ledger entries of its lineage. */
  async listDecisions(): Promise<HeimdallDecision[]> {
    return (await this.workflows()).workflows
      .filter((w) => w.decidedBy)
      .map((w) => ({
        id: w.id,
        action: w.actionType,
        authoriser: w.decidedBy ?? '—',
        basis: w.citations.join(', '),
        outcome: w.outcome ?? w.state,
        when: '—',
        signature: `ML-DSA · workflow ledger #${w.auditSeqs.join('/')}`,
      }));
  }

  getAudit(limit = 50): Promise<AuditRecord[]> {
    return this.send<AuditRecord[]>('GET', `/audit?limit=${limit}`);
  }

  /** A poll of the gateway's ledger view, emitting rows not seen before. */
  auditStream(onRecord: (record: AuditRecord) => void): () => void {
    const seen = new Set<string>();
    let stopped = false;
    const tick = async () => {
      try {
        for (const rec of [...(await this.getAudit(40))].reverse()) {
          if (!seen.has(rec.id)) {
            seen.add(rec.id);
            if (!stopped && rec.resource !== '/api/v1/audit') onRecord(rec);
          }
        }
      } catch {
        /* transient; retry on the next tick */
      }
    };
    this.getAudit(40)
      .then((r) => r.forEach((x) => seen.add(x.id)))
      .catch(() => {});
    const timer = setInterval(tick, 4200);
    return () => {
      stopped = true;
      clearInterval(timer);
    };
  }
}

/** The Heimdall console's HTTP gateway. */
export function createHeimdallHttpGateway(opts: HeimdallHttpOptions): HeimdallGateway {
  return new HeimdallHttp(opts);
}
