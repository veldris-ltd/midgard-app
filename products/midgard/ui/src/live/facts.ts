/* What the platform pages work out from what the server said. [AC-M-4] */
import type { ForgeJobReport, ServerCall, ServerReads, ServerView } from '@midgard/sdk';

type Tone = 'healthy' | 'warn' | 'danger' | 'offline';
export type Said = readonly [Tone, string];

/** How long before its end a certificate is worth saying something about. */
export const RENEW_WITHIN = 30 * 86_400;

/** A worker reports at least once a minute; after three missed it has gone quiet. */
export const QUIET_AFTER = 180;

/** Where a certificate is in its life, by the server's clock. */
export function certificateState(c: NonNullable<ServerView['certificate']>, now: number): Said {
  if (now >= c.until) return ['danger', 'EXPIRED'];
  if (now < c.from) return ['warn', 'NOT YET VALID'];
  return c.until - now <= RENEW_WITHIN ? ['warn', 'RENEW SOON'] : ['healthy', 'VALID'];
}

/** The share of requests the server did not fail, or a dash before there is one. It is
 *  cut, not rounded, so that 100% means none failed. */
export function served({ total, failed }: ServerView['requests']): string {
  if (total === 0) return '—';
  return `${Math.floor(((total - failed) / total) * 10_000) / 100}%`;
}

/** Whether as few requests failed as the objective asks. */
export const objectiveMet = ({ total, failed, objective }: ServerView['requests']): boolean =>
  total === 0 || (total - failed) / total >= Number(objective);

/** A size in the largest unit it fills. */
export function size(bytes: number): string {
  const units = ['B', 'KiB', 'MiB', 'GiB', 'TiB'];
  let n = bytes;
  let unit = 0;
  while (n >= 1024 && unit < units.length - 1) {
    n /= 1024;
    unit += 1;
  }
  return `${unit === 0 ? n : n.toFixed(1)} ${units[unit]}`;
}

/** How a job stands, by its last run. */
export function jobState(job: Pick<ForgeJobReport, 'last' | 'failures'>): Said {
  if (job.last === null) return ['offline', 'NOT RUN YET'];
  return job.last.outcome === 'failed' ? ['danger', 'FAILED'] : ['healthy', 'SUCCEEDED'];
}

const NEEDS: Partial<Record<keyof ServerReads, string>> = { fleet: '/api/v1/bifrost/fleet', forge: '/api/v1/forge/jobs' };

/** Read `which`, asking a product only when the server lists the call: `null` when it does
 *  not. */
export async function readConnected(reads: ServerReads, which: keyof ServerReads): Promise<unknown> {
  const needs = NEEDS[which];
  if (needs !== undefined && !(await reads.server.read()).calls.some((c) => c.path === needs)) {
    return null;
  }
  return reads[which].read();
}

/** What part of the server answers a call: the part of its path after the version. */
export function area(call: ServerCall): string {
  const [, api, version, part] = call.path.split('/');
  return api === 'api' && version === 'v1' && part ? part : 'server';
}
