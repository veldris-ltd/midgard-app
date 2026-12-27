/* The status lights of a connected console: only what its server has said. The lights in
 * `NAV` are the demonstration's. [NFR-PRV-1] */
import type { Seal } from './nav';

/** Whether the server is cut off from outside networks, as far as it knows. */
export type NetworkState = 'isolated' | 'open' | 'unknown';

export const NETWORK_EVERY_MS = 10 * 60 * 1000;

/** Green only for a server whose own check found no way out. */
export function connectedSeals(network: NetworkState): Seal[] {
  if (network === 'isolated') return [['online', 'AIR-GAP', false]];
  if (network === 'open') return [['warn', 'NOT AIR-GAPPED', false]];
  return [['offline', 'NETWORK NOT CHECKED', false]];
}
