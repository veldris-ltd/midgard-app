/* The six consoles' gateways over the client core: each implements its console's
 * interface method for method, with a read from the collection the web mock was
 * extracted to (clients/demo/tools/extract-fixtures.mjs, table `C`) and an action
 * through the verb the mock method was ported to (clients/core/src/demo/actions/).
 * The screens are unchanged: they see the same interface, and rows in the shapes the
 * mocks give. [FR-C-1] [DD-6] [RF-CL-5] [AC-C-13] */

import type { HeimdallControls, HeimdallExecutionResult } from '../products/heimdallOrders';
import type { GatewayClient } from '../client';
import type {
  ApplyActionRequest,
  ApplyActionResponse,
  Approval,
  AuditRecord,
  ComputeJob,
  Identity,
  KeyRecord,
  ObjectType,
  PolicyContext,
  PolicyDecision,
  PolicyRule,
  QueryCondition,
  QueryRequest,
  QueryResponse,
  RolloutState,
  RpcSurface,
  SearchGraph,
  SloMetric,
} from '../types';
import type {
  AdminApproval,
  AdminApprovalDecision,
  AdminBinding,
  AdminBreakGlass,
  AdminConfigCommit,
  AdminConfigCommitResult,
  AdminConfigRollbackResult,
  AdminConfigSimulation,
  AdminCopilotTurn,
  AdminGateway,
  AdminLedgerEntry,
  AdminOverview,
  AdminRegistryItem,
  AdminRole,
} from '../products/admin';
import type {
  BifrostArtefact,
  BifrostBundle,
  BifrostChannel,
  BifrostFleetNode,
  BifrostGateway,
  BifrostPromotion,
  BifrostRelease,
  BifrostRing,
  BifrostRingStage,
  BifrostRollback,
} from '../products/bifrost';
import {
  ForgeHumanGateRequiredError,
  type ForgeApplyResult,
  type ForgeBuildResult,
  type ForgeConnector,
  type ForgeDataset,
  type ForgeGateway,
  type ForgeHealthCheck,
  type ForgePipeline,
  type ForgePreviewResult,
  type ForgeProjection,
  type ForgeSchedule,
  type ForgeTransform,
} from '../products/forge';
import type {
  HeimdallDecision,
  HeimdallEntity,
  HeimdallFeed,
  HeimdallGateway,
  HeimdallOptionsAnswer,
  HeimdallPicture,
  HeimdallSyncSite,
  HeimdallTrack,
  HeimdallWorkflow,
} from '../products/heimdall';
import type { HeimdallPictureLayer, HeimdallPictureTrack, HeimdallPictureView } from '../products/heimdallPicture';
import type {
  MimirAgent,
  MimirEval,
  MimirEvalRun,
  MimirFeedbackItem,
  MimirGateway,
  MimirAgentProposal,
  MimirAgentTurn,
  MimirGuardrail,
  MimirGuardrailCheck,
  MimirLogicFn,
  MimirModel,
  MimirSession,
} from '../products/mimir';
import { GatewayError } from '../errors';
import type { CoreSession } from './session';

/** Each console's policy purpose, as its mock names it. */
export const PURPOSES = {
  midgard: 'operations',
  admin: 'administration',
  heimdall: 'operations',
  forge: 'data-operations',
  mimir: 'maintenance',
  bifrost: 'release-management',
} as const;

/** An object id (`aircraft/1000`) split into its type and the id within it. */
function typeOf(objectId: string): [string, string] {
  const i = objectId.indexOf('/');
  return i < 0 ? [objectId, '*'] : [objectId.slice(0, i), objectId.slice(i + 1)];
}

// ---- Midgard ----------------------------------------------------------------------

export class MidgardCore implements GatewayClient {
  private readonly s: CoreSession;

  constructor(s: CoreSession) {
    this.s = s;
  }

  policy(): PolicyContext {
    return this.s.policy(PURPOSES.midgard);
  }

  listObjectTypes(): Promise<ObjectType[]> {
    return this.s.items('midgard.objectTypes');
  }

  query(req: QueryRequest): Promise<QueryResponse> {
    const where: QueryCondition[] = [
      ...(req.where ?? []),
      ...Object.entries(req.filter ?? {}).map(([property, value]) => ({ property, op: 'eq' as const, value })),
    ];
    const params: Record<string, string> = {};
    if (where.length) params.where = JSON.stringify(where);
    if (req.orderBy) params.orderBy = req.orderBy;
    if (req.descending) params.descending = 'true';
    if (req.offset !== undefined) params.offset = String(req.offset);
    if (req.maxResults !== undefined) params.maxResults = String(req.maxResults);
    return this.s.actFor('midgard.query', `midgard.objectTypes/${req.objectType}`, params);
  }

  applyAction(req: ApplyActionRequest): Promise<ApplyActionResponse> {
    const target = req.params?.target ?? '';
    const params: Record<string, string> = { actionType: req.actionType };
    if (req.humanGateToken) params.humanGateToken = req.humanGateToken;
    return this.s.actFor('midgard.applyAction', `midgard.objects/${target}`, params);
  }

  listApprovals(): Promise<Approval[]> {
    return this.s.items('midgard.approvals');
  }

  requestApproval(actionType: string, target: string): Promise<Approval> {
    return this.s.actFor('midgard.requestApproval', `midgard.objects/${target}`, { actionType });
  }

  decideApproval(id: string, approve: boolean): Promise<Approval> {
    return this.s.actFor('midgard.decideApproval', `midgard.approvals/${id}`, { approve: String(approve) });
  }

  searchAround(seedId: string, hops: number, limit?: number): Promise<SearchGraph> {
    const [type, id] = typeOf(seedId);
    const params: Record<string, string> = { seedId: id, hops: String(hops) };
    if (limit !== undefined) params.limit = String(limit);
    return this.s.actFor('midgard.searchAround', `midgard.objectTypes/${type}`, params);
  }

  getAudit(limit?: number): Promise<AuditRecord[]> {
    return this.s.audit('midgard.audit', limit);
  }

  auditStream(onRecord: (record: AuditRecord) => void): () => void {
    return this.s.auditStream('midgard.audit', onRecord);
  }

  listPolicies(): Promise<PolicyRule[]> {
    return this.s.items('midgard.policies');
  }

  simulatePolicy(ctx: PolicyContext, marking: string): Promise<PolicyDecision> {
    return this.s.actFor('midgard.simulatePolicy', 'midgard.policies/*', { purpose: ctx.purpose, marking });
  }

  listIdentities(): Promise<Identity[]> {
    return this.s.items('midgard.identities');
  }

  listKeys(): Promise<KeyRecord[]> {
    return this.s.items('midgard.keys');
  }

  listComputeJobs(): Promise<ComputeJob[]> {
    return this.s.items('midgard.computeJobs');
  }

  getObservability(): Promise<SloMetric[]> {
    return this.s.items('midgard.observability');
  }

  getResilience(): Promise<RolloutState[]> {
    return this.s.items('midgard.resilience');
  }

  getContractSurface(): Promise<RpcSurface[]> {
    return this.s.items('midgard.contractSurface');
  }
}

// ---- Admin ------------------------------------------------------------------------

export class AdminCore implements AdminGateway {
  private readonly s: CoreSession;

  constructor(s: CoreSession) {
    this.s = s;
  }

  policy(): PolicyContext {
    return this.s.policy(PURPOSES.admin);
  }

  getOverview(): Promise<AdminOverview> {
    return this.s.one('admin.overview');
  }

  listApprovals(): Promise<AdminApproval[]> {
    return this.s.items('admin.approvals');
  }

  /** The approver is the persona signed in, whoever the screen names. */
  approve(id: string, _approver: string): Promise<AdminApprovalDecision> {
    return this.s.actFor('admin.approve', `admin.approvals/${id}`);
  }

  listRoles(): Promise<AdminRole[]> {
    return this.s.items('admin.roles');
  }

  listBindings(): Promise<AdminBinding[]> {
    return this.s.items('admin.bindings');
  }

  listConfigCommits(): Promise<AdminConfigCommit[]> {
    return this.s.items('admin.configCommits');
  }

  simulateConfig(commitId: string): Promise<AdminConfigSimulation> {
    return this.s.actFor('admin.simulateConfig', `admin.configCommits/${commitId}`);
  }

  commitConfig(id: string): Promise<AdminConfigCommitResult> {
    return this.s.actFor('admin.commitConfig', `admin.configCommits/${id}`);
  }

  rollbackConfig(id: string): Promise<AdminConfigRollbackResult> {
    return this.s.actFor('admin.rollbackConfig', `admin.configCommits/${id}`);
  }

  listRegistry(): Promise<AdminRegistryItem[]> {
    return this.s.items('admin.registry');
  }

  async searchLedger(query: string): Promise<AdminLedgerEntry[]> {
    const { result } = await this.s.act('admin.searchLedger', 'admin.ledger/*', { query });
    if (!Array.isArray(result)) throw new GatewayError(502, 'admin.searchLedger did not answer with a list');
    return result as AdminLedgerEntry[];
  }

  auditStream(onRecord: (record: AuditRecord) => void): () => void {
    return this.s.auditStream('admin.audit', onRecord);
  }

  getBreakGlass(): Promise<AdminBreakGlass> {
    return this.s.one('admin.breakGlass');
  }

  requestBreakGlass(reason: string): Promise<AdminBreakGlass> {
    return this.s.actFor('admin.requestBreakGlass', 'admin.breakGlass/breakglass', { reason });
  }

  getCopilotThread(): Promise<AdminCopilotTurn[]> {
    return this.s.items('admin.copilot');
  }
}

// ---- Heimdall ---------------------------------------------------------------------

export class HeimdallCore implements HeimdallGateway {
  private readonly s: CoreSession;

  constructor(s: CoreSession) {
    this.s = s;
  }

  policy(): PolicyContext {
    return this.s.policy(PURPOSES.heimdall);
  }

  /** The picture is kept as three collections (its layers, its tracks and its
   * entities, each row marked on its own); it is put back together here. */
  async getPicture(): Promise<HeimdallPictureView> {
    const [picture, tracks, entities, user] = await Promise.all([
      this.s.one<HeimdallPicture>('heimdall.picture'),
      this.s.items<HeimdallTrack>('heimdall.tracks'),
      this.s.items<HeimdallEntity>('heimdall.entities'),
      // The user's own layers (Your Data); none if the host has none to give.
      this.s.invoke<CoreUserLayer[]>('user_layers').catch(() => [] as CoreUserLayer[]),
    ]);
    const mine = userLayersToPicture(user);
    return { ...picture, layers: [...picture.layers, ...mine.layers], tracks: [...tracks, ...mine.tracks], entities };
  }

  listFeeds(): Promise<HeimdallFeed[]> {
    return this.s.items('heimdall.feeds');
  }

  listEntities(): Promise<HeimdallEntity[]> {
    return this.s.items('heimdall.entities');
  }

  listSyncSites(): Promise<HeimdallSyncSite[]> {
    return this.s.items('heimdall.syncSites');
  }

  listWorkflows(): Promise<HeimdallWorkflow[]> {
    return this.s.items('heimdall.workflows');
  }

  /** The core's own gate takes the code as its gate token. */
  authoriseWorkflow(id: string, oneTimeCode?: string): Promise<{ auditId: string; applied: boolean }> {
    return this.s.actFor('heimdall.authoriseWorkflow', `heimdall.workflows/${id}`, {
      ...(oneTimeCode ? { humanGateToken: oneTimeCode } : {}),
    });
  }

  /** Denying, options and proposals run in the enclosure's heimdall-feed, which the
   *  client does not reach: each says so rather than pretending. */
  rejectWorkflow(_id: string, _oneTimeCode?: string): Promise<{ auditId: string }> {
    return Promise.reject(new GatewayError(501, 'Denying a workflow is done in the enclosure, not in the client'));
  }

  requestOptions(_decisionPoint: string): Promise<HeimdallOptionsAnswer> {
    return Promise.resolve({
      status: 'unavailable',
      id: '',
      options: [],
      reason: 'decision support runs in the enclosure, not in the client',
    });
  }

  proposeFromOption(_optionsId: string, _rank: number, _actionType: string): Promise<{ id: string }> {
    return Promise.reject(new GatewayError(501, 'Proposing a workflow is done in the enclosure, not in the client'));
  }

  getControls(): Promise<HeimdallControls> {
    return Promise.resolve({ available: false, heldBy: null, actionTypes: [] });
  }

  executeWorkflow(_id: string, _oneTimeCode?: string): Promise<HeimdallExecutionResult> {
    return Promise.reject(new GatewayError(501, 'Executing an action is done in the enclosure, not in the client'));
  }

  holdOrders(): Promise<{ executing: string[] }> {
    return Promise.reject(new GatewayError(501, 'Holding orders is done in the enclosure, not in the client'));
  }

  releaseOrders(_oneTimeCode?: string): Promise<void> {
    return Promise.reject(new GatewayError(501, 'Releasing orders is done in the enclosure, not in the client'));
  }

  listDecisions(): Promise<HeimdallDecision[]> {
    return this.s.items('heimdall.decisions');
  }

  getAudit(limit?: number): Promise<AuditRecord[]> {
    return this.s.audit('heimdall.audit', limit);
  }

  auditStream(onRecord: (record: AuditRecord) => void): () => void {
    return this.s.auditStream('heimdall.audit', onRecord);
  }
}

// ---- Forge ------------------------------------------------------------------------

export class ForgeCore implements ForgeGateway {
  private readonly s: CoreSession;

  constructor(s: CoreSession) {
    this.s = s;
  }

  policy(): PolicyContext {
    return this.s.policy(PURPOSES.forge);
  }

  listPipelines(): Promise<ForgePipeline[]> {
    return this.s.items('forge.pipelines');
  }

  listConnectors(): Promise<ForgeConnector[]> {
    return this.s.items('forge.connectors');
  }

  listDatasets(): Promise<ForgeDataset[]> {
    return this.s.items('forge.datasets');
  }

  listHealthChecks(): Promise<ForgeHealthCheck[]> {
    return this.s.items('forge.healthChecks');
  }

  listSchedules(): Promise<ForgeSchedule[]> {
    return this.s.items('forge.schedules');
  }

  getTransform(): Promise<ForgeTransform> {
    return this.s.one('forge.transform');
  }

  listProjections(): Promise<ForgeProjection[]> {
    return this.s.items('forge.projections');
  }

  runPipeline(id: string): Promise<ForgeBuildResult> {
    return this.s.actFor('forge.runPipeline', `forge.pipelines/${id}`);
  }

  previewTransform(sql: string): Promise<ForgePreviewResult> {
    return this.s.actFor('forge.previewTransform', 'forge.transform/transform', { sql });
  }

  /** A commit without a human-gate token is refused in the mock's words (`Human gate
   * required to commit "<subject>"`), thrown as the mock throws it. */
  applyTransform(sql: string, humanGateToken?: string): Promise<ForgeApplyResult> {
    return this.s.actFor(
      'forge.applyTransform',
      'forge.transform/transform',
      { sql, ...(humanGateToken ? { humanGateToken } : {}) },
      (reason) => new ForgeHumanGateRequiredError(/"([^"]+)"/.exec(reason)?.[1] ?? 'transform'),
    );
  }

  getAudit(limit?: number): Promise<AuditRecord[]> {
    return this.s.audit('forge.audit', limit);
  }

  auditStream(onRecord: (record: AuditRecord) => void): () => void {
    return this.s.auditStream('forge.audit', onRecord);
  }
}

// ---- Mimir ------------------------------------------------------------------------

export class MimirCore implements MimirGateway {
  private readonly s: CoreSession;

  constructor(s: CoreSession) {
    this.s = s;
  }

  policy(): PolicyContext {
    return this.s.policy(PURPOSES.mimir);
  }

  listAgents(): Promise<MimirAgent[]> {
    return this.s.items('mimir.agents');
  }

  /** One row per agent, keyed by the agent's id. */
  async getLogic(agentId: string): Promise<MimirLogicFn> {
    const row = (await this.s.rows<MimirLogicFn>('mimir.logic')).find((r) => r.id === agentId);
    if (!row) throw new GatewayError(404, `no logic for agent ${agentId}`);
    return row.item;
  }

  listSessions(): Promise<MimirSession[]> {
    return this.s.items('mimir.sessions');
  }

  async getSessionTrace(id: string): Promise<MimirSession> {
    const session = (await this.listSessions()).find((x) => x.id === id);
    if (!session) throw new GatewayError(404, `no session ${id}`);
    return session;
  }

  listEvals(): Promise<MimirEval[]> {
    return this.s.items('mimir.evals');
  }

  runEval(id: string): Promise<MimirEvalRun> {
    return this.s.actFor('mimir.runEval', `mimir.evals/${id}`);
  }

  listGuardrails(): Promise<MimirGuardrail[]> {
    return this.s.items('mimir.guardrails');
  }

  simulateGuardrail(input: string): Promise<MimirGuardrailCheck> {
    return this.s.actFor('mimir.simulateGuardrail', 'mimir.guardrails/*', { input });
  }

  listFeedback(): Promise<MimirFeedbackItem[]> {
    return this.s.items('mimir.feedback');
  }

  listModels(): Promise<MimirModel[]> {
    return this.s.items('mimir.models');
  }

  /** The governed agent loop runs in the enclosure's gateway, which the client does
   *  not reach: a turn says so, and the steps refuse (501) rather than pretend. */
  agentTurn(_message: string): Promise<MimirAgentTurn> {
    return Promise.resolve({
      plan: [],
      answer: null,
      citations: [],
      inferences: [],
      refusal: { code: 'UNAVAILABLE', detail: 'the governed agent runs in the enclosure, not in the client' },
      halted: null,
      proposals: [],
    });
  }

  listAgentActions(): Promise<MimirAgentProposal[]> {
    return Promise.resolve([]);
  }

  decideAgentApproval(_approvalId: string, _approve: boolean, _oneTimeCode?: string): Promise<void> {
    return Promise.reject(new GatewayError(501, 'Agent approvals are decided in the enclosure, not in the client'));
  }

  executeAgentAction(_id: string): Promise<MimirAgentProposal> {
    return Promise.reject(new GatewayError(501, 'Agent actions run in the enclosure, not in the client'));
  }

  withdrawAgentAction(_id: string): Promise<MimirAgentProposal> {
    return Promise.reject(new GatewayError(501, 'Agent actions run in the enclosure, not in the client'));
  }

  undoAgentAction(_id: string): Promise<MimirAgentProposal> {
    return Promise.reject(new GatewayError(501, 'Agent actions run in the enclosure, not in the client'));
  }

  auditStream(onRecord: (record: AuditRecord) => void): () => void {
    return this.s.auditStream('mimir.audit', onRecord);
  }
}

// ---- Bifrost ----------------------------------------------------------------------

export class BifrostCore implements BifrostGateway {
  private readonly s: CoreSession;

  constructor(s: CoreSession) {
    this.s = s;
  }

  policy(): PolicyContext {
    return this.s.policy(PURPOSES.bifrost);
  }

  listReleases(): Promise<BifrostRelease[]> {
    return this.s.items('bifrost.releases');
  }

  listRings(): Promise<BifrostRing[]> {
    return this.s.items('bifrost.rings');
  }

  promoteRelease(releaseId: string, ring: BifrostRingStage): Promise<BifrostPromotion> {
    return this.s.actFor('bifrost.promoteRelease', `bifrost.releases/${releaseId}`, { ring });
  }

  listArtefacts(): Promise<BifrostArtefact[]> {
    return this.s.items('bifrost.artefacts');
  }

  listChannels(): Promise<BifrostChannel[]> {
    return this.s.items('bifrost.channels');
  }

  listBundles(): Promise<BifrostBundle[]> {
    return this.s.items('bifrost.bundles');
  }

  listFleet(): Promise<BifrostFleetNode[]> {
    return this.s.items('bifrost.fleet');
  }

  listRollbacks(): Promise<BifrostRollback[]> {
    return this.s.items('bifrost.rollbacks');
  }

  rollback(id: string): Promise<{ auditId: string }> {
    return this.s.actFor('bifrost.rollback', `bifrost.rollbacks/${id}`);
  }

  getAudit(limit?: number): Promise<AuditRecord[]> {
    return this.s.audit('bifrost.audit', limit);
  }

  auditStream(onRecord: (record: AuditRecord) => void): () => void {
    return this.s.auditStream('bifrost.audit', onRecord);
  }
}

/** Every collection the gateways read, for the test that each is one the core serves. */
export const READS: readonly string[] = [
  'midgard.objectTypes', 'midgard.approvals', 'midgard.audit', 'midgard.policies', 'midgard.identities',
  'midgard.keys', 'midgard.computeJobs', 'midgard.observability', 'midgard.resilience',
  'midgard.contractSurface',
  'admin.overview', 'admin.approvals', 'admin.roles', 'admin.bindings', 'admin.configCommits',
  'admin.registry', 'admin.audit', 'admin.breakGlass', 'admin.copilot',
  'heimdall.picture', 'heimdall.tracks', 'heimdall.entities', 'heimdall.feeds', 'heimdall.syncSites',
  'heimdall.workflows', 'heimdall.decisions', 'heimdall.audit',
  'forge.pipelines', 'forge.connectors', 'forge.datasets', 'forge.healthChecks', 'forge.schedules',
  'forge.transform', 'forge.projections', 'forge.audit',
  'mimir.agents', 'mimir.logic', 'mimir.sessions', 'mimir.evals', 'mimir.guardrails', 'mimir.feedback',
  'mimir.models', 'mimir.audit',
  'bifrost.releases', 'bifrost.rings', 'bifrost.artefacts', 'bifrost.channels', 'bifrost.bundles',
  'bifrost.fleet', 'bifrost.rollbacks', 'bifrost.audit',
];

// ---- Heimdall: the user's own layers ------------------------------------------------

/** One of the user's layers, as the host's `user_layers` command gives it. */
export interface CoreUserLayer {
  id: string;
  /** "<feed> · UNVERIFIED FEED" or "<type> · IMPORTED". */
  name: string;
  origin: 'file' | 'feed' | 'objects';
  total: number;
  points: { id: string; label: string; kind: string; lat: number; lon: number; observedAt: number | null }[];
}

/** Where a position falls on the 2D reference layout (SECTOR NORTH), in its percent
 *  coordinates, by the Mac app's fit of the sample tracks' two layouts
 *  (`HeimdallPictureModel.referencePoint`); null off that view (MAP and 3D place it
 *  exactly). */
export function referencePoint(lat: number, lon: number): { x: number; y: number } | null {
  const x = 8.2421 * lon - 3.2364 * lat + 245.42;
  const y = 0.8949 * lon - 22.69 * lat + 1338.89;
  return x >= 0 && x <= 100 && y >= 0 && y <= 100 ? { x, y } : null;
}

/** The user's layers as picture layers (switched on) and their points as tracks of
 *  those layers, marked with their origin: never fused into the signed tracks. Off the
 *  2D reference layout a point's `x`/`y` are NaN and only MAP and 3D draw it. */
export function userLayersToPicture(layers: readonly CoreUserLayer[]): { layers: HeimdallPictureLayer[]; tracks: HeimdallPictureTrack[] } {
  const out: { layers: HeimdallPictureLayer[]; tracks: HeimdallPictureTrack[] } = { layers: [], tracks: [] };
  // A point's label names it in the lists and the panel; repeated, it is numbered.
  const seen = new Map<string, number>();
  for (const l of layers) {
    const layer = `user:${l.id}` as const;
    out.layers.push({ id: layer, label: l.name, active: true });
    for (const p of l.points) {
      const at = referencePoint(p.lat, p.lon);
      const n = (seen.get(p.label) ?? 0) + 1;
      seen.set(p.label, n);
      out.tracks.push({
        id: n === 1 ? p.label : `${p.label} (${n})`,
        cls: `${p.kind} · ${l.origin === 'objects' ? 'IMPORTED' : 'UNVERIFIED FEED'}`,
        conf: 0,
        x: at ? at.x : Number.NaN,
        y: at ? at.y : Number.NaN,
        lat: p.lat,
        lon: p.lon,
        layer,
        track: 'stable',
        hdg: Number.NaN,
        spd: 0,
        alt: '',
        feeds: 0,
        origin: l.origin,
        ...(p.observedAt !== null ? { observedAt: p.observedAt } : {}),
      });
    }
  }
  return out;
}
