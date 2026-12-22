/* Break-glass as the gateway serves it: the requests waiting for an officer, every
 * window and every alert. Kept apart from `./admin`, whose read models generate the
 * core's Rust types (clients/demo/tools/gen-read-models.mjs) for the demonstration
 * consoles: this is the wire shape of `GET /api/v1/admin/alerts`. [RF-AD-2] [RF-CA-11] */

import type { PolicyContext } from '../types';

/** A window asked for, waiting for a Security-Officer. Times are Unix seconds. */
export interface BreakGlassRequest {
  id: string;
  holder: string;
  minutes: number;
  justification: string;
  requestedAt: number;
}

export type BreakGlassWindowState = 'open' | 'review-due' | 'reviewed';

/** A window: who holds it, who opened it, what it unlocks, and its review. */
export interface BreakGlassWindow {
  id: string;
  holder: string;
  approvedBy: string;
  scope: string;
  capability: string;
  justification: string;
  openedAt: number;
  endsAt: number;
  state: BreakGlassWindowState;
  reviewedBy?: string;
  reviewedAt?: number;
  reviewNote?: string;
}

/** An alert. It is never removed: a person acknowledges having seen it. */
export interface BreakGlassAlert {
  id: string;
  at: number;
  kind: 'opened' | 'ended-unreviewed' | 'reviewed';
  window: string;
  holder: string;
  detail: string;
  acknowledgedBy?: string;
  acknowledgedAt?: number;
}

/** Everything break-glass, newest first. */
export interface BreakGlassView {
  pending: BreakGlassRequest[];
  windows: BreakGlassWindow[];
  alerts: BreakGlassAlert[];
}

/** What the admin console reads from an enclosure. The rest of `AdminGateway` has no
 *  route yet, so it is not here: a screen the gateway cannot fill is not shown. */
export interface AdminLiveGateway {
  policy(): PolicyContext;
  /** Needs `ReadAlerts` on `breakglass-alerts` in the enclosure's policy. */
  getBreakGlassView(): Promise<BreakGlassView>;
}
