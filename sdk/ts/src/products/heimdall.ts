/* Heimdall product slice — operational fusion (common operating picture).
 *
 * One product-scoped gateway interface (`HeimdallGateway`) plus an in-memory
 * mock (`HeimdallMock`) and its compact, deterministic fixtures. All symbols are
 * product-prefixed so they coexist with the other product slices under the
 * shared `@midgard/sdk` barrel.
 *
 * Shared governance types are reused from `../types` (Marking levels, the policy
 * context, and the ML-DSA-signed `AuditRecord` that carries decision lineage).
 * The human-gate error is the same class the Midgard fabric throws, so gate
 * flows read identically across products.
 *
 * The mock models the enclosure closely enough to exercise every screen: PQ
 * source-signature verification on feeds (ML-DSA / SLH-DSA), classification +
 * markings on entities/tracks, marking-filtered picture sync, human-gated action
 * workflows that emit signed audit ids, and a live decision-lineage stream. No
 * network, no persistence — swap for a real bridge behind this same interface.
 *
 * The mock and its fixtures live in ../mock/heimdall.ts and are exported from
 * `@midgard/sdk/mock` only, so a console's main bundle never holds them.
 * [VLD-ANB-MIDGARD-0086] [AC-25.2]
 */

import type { HeimdallControls, HeimdallExecutionResult, HeimdallQueuedWorkflow } from './heimdallOrders';
import type { AuditRecord, MarkingLevel, PolicyContext } from '../types';
import type { HeimdallCatalogueEntity, HeimdallListedFeed, HeimdallPictureView } from './heimdallPicture';

// ---- shared enums -----------------------------------------------------------

/** Live-state key shared by feeds, sites and workflows (maps 1:1 to StatusPill). */
export type HeimdallState = 'online' | 'secure' | 'healthy' | 'offline' | 'warn' | 'danger' | 'gated';

/** Track quality for a fused entity. */
export type HeimdallTrackState = 'stable' | 'anomalous';

/** Post-quantum source-signature scheme a feed authenticates each frame with. */
export type HeimdallSignatureScheme = 'ML-DSA' | 'SLH-DSA';

/** Picture layers the operator can toggle. */
export type HeimdallLayerId = 'air' | 'maritime' | 'ground' | 'feeds';

// ---- domain types (product-prefixed) ----------------------------------------

/** A live sensor/data feed fused into the common picture. `auth === false`
 *  means the PQ source-signature check failed and the feed is quarantined. */
export interface HeimdallFeed {
  name: string;
  kind: string;
  rate: string;
  latency: string;
  weight: 'high' | 'medium' | 'low';
  /** PQ source-signature verified (per-frame ML-DSA / SLH-DSA). */
  auth: boolean;
  scheme: HeimdallSignatureScheme;
  status: HeimdallState;
  statusLabel: string;
}

/** A tracked, classified entity in the fusion catalogue (Entity Browser). */
export interface HeimdallEntity {
  id: string;
  /** Classification label, e.g. AIRCRAFT / VESSEL / GROUND UNIT / UNKNOWN. */
  cls: string;
  /** Classification confidence, 0–100. */
  conf: number;
  /** Number of corroborating feeds. */
  feeds: number;
  track: HeimdallTrackState;
  firstSeen: string;
  marking: MarkingLevel;
  compartment: string | null;
  status: HeimdallState;
  statusLabel: string;
}

/** A ranked, cited, advisory option for improving/handling a track (AI is
 *  advisory only — never executes; a human authorises via a workflow). */
export interface HeimdallOption {
  rank: number;
  title: string;
  why: string;
  cites: string[];
}

/** What a request for options got back. Options are advisory: `options` lists them
 *  only when `status` is `options`, every one grounded in the part of the picture the
 *  requester may read; `rejected` means the model's answer was refused whole (one
 *  option cited nothing, or cited what the picture does not hold); `unavailable` means
 *  decision support could not answer and the picture is unaffected. `id` names the
 *  answer, to propose from and in the ledger. [RF-CA-10] */
export interface HeimdallOptionsAnswer {
  status: 'options' | 'insufficient-evidence' | 'rejected' | 'unavailable';
  id: string;
  options: HeimdallOption[];
  reason?: string;
}

/** A positioned track on the operating-picture canvas (blueprint-grid region).
 *  Coordinates are percentages within the picture region; `hdg` in degrees. */
export interface HeimdallTrack {
  id: string;
  cls: string;
  /** Classification confidence, 0–1. */
  conf: number;
  /** Horizontal position, 0–100 (% of picture region). */
  x: number;
  /** Vertical position, 0–100 (% of picture region). */
  y: number;
  /** Latitude in degrees (WGS 84), when the track has a geographic position. Optional
   *  and additive: the 2D reference layout uses `x`/`y`; the 3D globe places only
   *  tracks that carry both `lat` and `lon`. [FR-H-1] */
  lat?: number;
  /** Longitude in degrees (WGS 84, east positive), paired with `lat`. [FR-H-1] */
  lon?: number;
  layer: HeimdallLayerId;
  track: HeimdallTrackState;
  /** Heading in degrees (0 = north). */
  hdg: number;
  /** Speed in knots. */
  spd: number;
  alt: string;
  feeds: number;
  /** Ranked advisory options attached to a focused/anomalous track. */
  options?: HeimdallOption[];
}

/** A toggleable picture layer. */
export interface HeimdallLayer {
  id: HeimdallLayerId;
  label: string;
  active: boolean;
}

/** A human-gated action workflow: AI ranks options, a named human authorises,
 *  the authorisation + basis + outcome become one signed decision record. */
export interface HeimdallWorkflow {
  id: string;
  title: string;
  stage: string;
  owner: string;
  /** Number of cited options that were generated. */
  opts: number;
  age: string;
  status: HeimdallState;
  statusLabel: string;
  /** Consequential actions require a human gate before execution. */
  humanGated: boolean;
}

/** A signed, replayable decision record (from evidence to outcome). */
export interface HeimdallDecision {
  id: string;
  action: string;
  authoriser: string;
  basis: string;
  outcome: string;
  when: string;
  signature: string;
}

/** A site the common picture replicates to, marking-filtered per clearance. */
export interface HeimdallSyncSite {
  name: string;
  role: 'primary' | 'replica' | 'air-gap';
  lag: string;
  entities: string;
  markings: string;
  status: HeimdallState;
  statusLabel: string;
}

/** The fused common operating picture: toggleable layers, positioned tracks and
 *  the classified entity catalogue behind them. */
export interface HeimdallPicture {
  layers: HeimdallLayer[];
  tracks: HeimdallTrack[];
  entities: HeimdallEntity[];
}

// ---- gateway seam -----------------------------------------------------------

/**
 * The single transport seam for the Heimdall console. Every screen talks to this
 * interface — never a concrete client — so the picture source can be swapped
 * (mock today, an HTTP/gRPC-web bridge over the enclosure's PQ-mTLS crates
 * tomorrow) without touching UI code.
 *
 * The key flow is `authoriseWorkflow`: an action awaiting a human decision is
 * decided by someone other than whoever proposed it, with a fresh one-time code from
 * their own authenticator. Called without one for a gated workflow it throws
 * `HumanGateRequiredError` (the same class the Midgard fabric throws); with one it
 * records a PQ-signed decision and returns its audit id. `rejectWorkflow` records a
 * denial the same way. [NFR-AI-1] [RF-H-4]
 */
export interface HeimdallGateway {
  /** The active policy context (subject/purpose/clearance/roles) for this session. */
  policy(): PolicyContext;

  // Picture ------------------------------------------------------------------
  /** The fused common operating picture (layers + positioned tracks + entities); in the
   *  Windows client, with the user's own layers beside them (`./heimdallPicture`). */
  getPicture(): Promise<HeimdallPictureView>;
  /** Registered feeds with PQ source-signature verification state. */
  listFeeds(): Promise<HeimdallListedFeed[]>;
  /** The classified entity catalogue. */
  listEntities(): Promise<HeimdallCatalogueEntity[]>;
  /** Sites the picture replicates to (marking-filtered per site clearance). */
  listSyncSites(): Promise<HeimdallSyncSite[]>;

  // Decide -------------------------------------------------------------------
  /** Human-gated action workflows (queue / approvals / execution). */
  listWorkflows(): Promise<HeimdallQueuedWorkflow[]>;
  /** Authorise a workflow, with the decider's one-time code. Gated workflows refuse a
   *  call without one. Returns the decision's PQ-signed audit id. */
  authoriseWorkflow(id: string, oneTimeCode?: string): Promise<{ auditId: string; applied: boolean }>;
  /** Deny a workflow, with the decider's one-time code; recorded like an
   *  authorisation. */
  rejectWorkflow(id: string, oneTimeCode?: string): Promise<{ auditId: string }>;
  /** Ask decision support for ranked, cited options on `decisionPoint`. */
  requestOptions(decisionPoint: string): Promise<HeimdallOptionsAnswer>;
  /** Propose option `rank` of answer `optionsId` as an action of `actionType`; someone
   *  else then decides it. */
  proposeFromOption(
    optionsId: string,
    rank: number,
    actionType: string,
    params?: Record<string, string>,
  ): Promise<{ id: string }>;
  /** What may be proposed and carried out, and whether orders are held. */
  getControls(): Promise<HeimdallControls>;
  /** Carry out an authorised action, or ask again for the receipt of one already sent.
   *  Anyone permitted but its proposer may; an approver sends a one-time code. Rejects
   *  when nothing was sent, or when it was sent and its outcome is not known. */
  executeWorkflow(id: string, oneTimeCode?: string): Promise<HeimdallExecutionResult>;
  /** Stop every order leaving Heimdall, at once. An order already sent cannot be
   *  recalled: the answer is the actions still executing that the user may see. */
  holdOrders(): Promise<{ executing: string[] }>;
  /** Let orders go again, with a one-time code: not by whoever held them. */
  releaseOrders(oneTimeCode?: string): Promise<void>;
  /** Signed, replayable decision records. */
  listDecisions(): Promise<HeimdallDecision[]>;

  // Lineage ------------------------------------------------------------------
  /** Snapshot of the most recent decision-lineage records (newest first). */
  getAudit(limit?: number): Promise<AuditRecord[]>;
  /** Subscribe to the live decision lineage; returns an unsubscribe function. */
  auditStream(onRecord: (record: AuditRecord) => void): () => void;
}
