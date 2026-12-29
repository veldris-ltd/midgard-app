/* The Bifrost console against the enclosure: the fleet as bifrost-fleet holds it, which
 * the gateway relays for the signed-in user (`GET /api/v1/bifrost/fleet`). It is read
 * only. bifrost-fleet knows versions, check-ins and rollouts; it has no artefact
 * registry, SBOMs or offline bundles, so there are none here. [RC-37] [FR-B-3] [AC-M-4] */

import { sharedRead, type SharedRead, type SharedReadOptions } from './sharedRead';

/** A release channel and the version its installations should run. */
export interface FleetChannel {
  name: string;
  desired: string;
}

/** An installation, by what it last reported. Times are seconds since 1970. */
export interface FleetInstallation {
  id: string;
  channel: string;
  version: string;
  /** `stale`: silent for longer than `staleAfter`. `absent`: never checked in. */
  status: 'live' | 'unhealthy' | 'stale' | 'absent';
  lastSeen: number | null;
}

/** An installation that does not run its channel's version. */
export interface FleetDrift {
  installId: string;
  channel: string;
  from: string;
  to: string;
}

export interface FleetRollout {
  id: number;
  channel: string;
  version: string;
  state: 'active' | 'completed' | 'rolled-back';
  /** The ring it is at, from 0. */
  ring: number;
  /** The installations in each ring. */
  rings: string[][];
  /** Seconds a ring must stay healthy before the next begins. */
  soak: number;
  maxInFlight: number;
  inFlight: number;
  startedBy: string;
  /** What an active rollout is waiting for. */
  waiting?: string;
  /** Why it was rolled back, and the installation that failed. */
  reason?: string;
  failedInstall?: string;
}

/** The switch that stops every rollout: one operator asks, another approves. */
export interface FleetKillSwitch {
  engaged: boolean;
  by?: string;
  approvedBy?: string;
  reason?: string;
  /** Asked for, and waiting for a second operator. */
  request?: { action: 'engage' | 'clear'; by: string; reason: string };
}

export interface FleetView {
  /** The server's clock when it answered. */
  now: number;
  staleAfter: number;
  channels: FleetChannel[];
  installations: FleetInstallation[];
  drift: FleetDrift[];
  converged: boolean;
  rollouts: FleetRollout[];
  killSwitch: FleetKillSwitch;
}

/** The connected Bifrost console's gateway. */
export const createBifrostHttpGateway = (opts: SharedReadOptions): SharedRead<FleetView> =>
  sharedRead<FleetView>(opts, '/bifrost/fleet', ['channels', 'installations', 'drift', 'rollouts']);
