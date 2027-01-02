/* The status lights of a connected console: only what its server has said. The lights in
 * `NAV` are the demonstration's. [NFR-PRV-1] */
import type { NavConfig, Seal } from './nav';

/** Whether the server is cut off from outside networks, as far as it knows. */
export type NetworkState = 'isolated' | 'open' | 'unknown';

export const NETWORK_EVERY_MS = 10 * 60 * 1000;

/** Green only for a server whose own check found no way out. */
export function connectedSeals(network: NetworkState): Seal[] {
  if (network === 'isolated') return [['online', 'AIR-GAP', false]];
  if (network === 'open') return [['warn', 'NOT AIR-GAPPED', false]];
  return [['offline', 'NETWORK NOT CHECKED', false]];
}

const LEVELS = ['open', 'internal', 'restricted', 'confidential'] as const;

/** A connected console's banner: what its screens may hold is bounded by the signed-in
 *  user's clearance. One it does not know is treated as the highest. [NFR-SEC-2] */
export function clearanceBanner(clearance: string): NavConfig['banner'] {
  const level = LEVELS.find((l) => l === clearance.toLowerCase()) ?? 'confidential';
  return { level, text: level === 'open' ? 'OPEN' : `UP TO ${level.toUpperCase()}` };
}
