/* The Forge console against the enclosure: the jobs the Forge worker last reported to the
 * gateway (`GET /api/v1/forge/jobs`), those whose records the signed-in user is cleared
 * for. It is read only. The report has each job's source, columns, mapping and last run,
 * and no rows, quality scores or transforms, so there are none here. [RC-37] [FR-F-2]
 * [AC-M-4] */

import { sharedRead, type SharedRead, type SharedReadOptions } from './sharedRead';

/** How a run ended. Times are seconds since 1970. */
export interface ForgeRun {
  at: number;
  outcome: 'synced' | 'unchanged' | 'nothing new' | 'failed';
  /** Why it failed. */
  reason?: string;
  /** What a run that did not fail read: a source read in parts gives the last part. */
  version?: string;
  rows?: number;
  objects?: number;
  links?: number;
}

export interface ForgeJobReport {
  id: string;
  /** `BAND[:COMPARTMENT,...]`, the marking of the objects it writes. */
  marking: string;
  /** Seconds between runs. */
  every: number;
  /** When it runs next; `null` when the worker has not said. */
  due: number | null;
  /** What is read. Its address and user are not reported. */
  source: { kind: 'file' | 'postgres' | 's3' | 'kafka'; name: string };
  columns: { name: string; type: string; nullable: boolean }[];
  object: { type: string; key: string; properties: { name: string; column: string }[] };
  links: { type: string; from: string; to: string }[];
  /** The last run, and when records last reached the enclosure, since the worker started. */
  last: ForgeRun | null;
  synced: number | null;
  /** Runs failed in a row. */
  failures: number;
}

export interface ForgeView {
  /** The server's clock when it answered. */
  now: number;
  workers: { name: string; reportedAt: number; jobs: ForgeJobReport[] }[];
}

/** The connected Forge console's gateway. */
export const createForgeHttpGateway = (opts: SharedReadOptions): SharedRead<ForgeView> =>
  sharedRead<ForgeView>(opts, '/forge/jobs', ['workers']);
