/* What a gateway says of itself (`GET /api/v1/server`), and the reads the Midgard
 * console's platform pages share with the Bifrost and Forge consoles. Each is of the
 * server the user is signed in to; none has examples. [AC-M-4] [RC-33] */

import type { FleetView } from './BifrostHttp';
import type { ForgeView } from './ForgeHttp';
import { sharedRead, type SharedRead, type SharedReadOptions } from './sharedRead';

/** A call the gateway answers. */
export interface ServerCall {
  method: string;
  path: string;
  /** Who may make it: anyone who can reach the server, a signed-in user whom policy also
   *  permits, or an administrator with a passkey. */
  access: 'anyone' | 'signed-in' | 'administrator';
}

/** Times are seconds since 1970, and sizes bytes. */
export interface ServerView {
  /** The server's clock when it answered. */
  now: number;
  /** When the gateway started; its counts are since then. */
  started: number;
  /** What the gateway's readiness rests on. */
  checks: { name: string; healthy: boolean; detail: string }[];
  /** Requests answered, those that failed on the server's side, and the share that must
   *  not fail, as "0.999". */
  requests: { total: number; failed: number; objective: string };
  /** The volume its state is on; `null` when it is not measured. */
  storage: { size: number; available: number; low: boolean } | null;
  /** The public keys what it signs is checked under. */
  keys: { signs: string; alg: string; fingerprint: string }[];
  /** Its certificate for the mesh between services; `null` without one. */
  certificate: { service: string; serial: number; from: number; until: number } | null;
  calls: ServerCall[];
}

/** The reads of a connected Midgard console's platform pages. */
export interface ServerReads {
  server: SharedRead<ServerView>;
  /** 503 when Bifrost is not connected to this server. */
  fleet: SharedRead<FleetView>;
  /** 503 until this server's Forge worker has reported. */
  forge: SharedRead<ForgeView>;
}

export const createServerHttpGateway = (opts: SharedReadOptions): SharedRead<ServerView> =>
  sharedRead<ServerView>(opts, '/server', ['checks', 'keys', 'calls']);
