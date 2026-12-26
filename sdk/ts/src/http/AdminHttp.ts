/* The admin console against the enclosure: break-glass windows and alerts, read from
 * the gateway. Reading is all a browser can do here. Every change needs an
 * administrator's passkey, which `mg-admin` holds and a browser does not. [RF-CA-11] */

import type { PolicyContext } from '../types';
import type { AdminLiveGateway, BreakGlassView } from '../products/adminBreakGlass';
import { GatewayError } from '../errors';
import { assertSafeBaseUrl } from './baseUrl';

export interface AdminHttpOptions {
  /** Base URL of the HTTP/JSON edge: https://, or http:// on loopback.
   *  [VLD-ANB-MIDGARD-0014] */
  baseUrl: string;
  /** The session's bearer token. */
  token: string;
  /** The signed-in session's identity, as `whoami` reports it. */
  policy: PolicyContext;
  /** Called when the edge answers 401. */
  onUnauthorized?: () => void;
}

/** The admin console's HTTP gateway. */
export function createAdminHttpGateway(opts: AdminHttpOptions): AdminLiveGateway {
  const base = assertSafeBaseUrl(opts.baseUrl).replace(/\/$/, '');
  return {
    policy: () => opts.policy,
    async getBreakGlassView() {
      const res = await fetch(`${base}/admin/alerts`, {
        headers: { Authorization: `Bearer ${opts.token}` },
      });
      if (!res.ok) {
        const j = (await res.json().catch(() => ({}))) as { error?: string };
        if (res.status === 401) opts.onUnauthorized?.();
        throw new GatewayError(res.status, j.error ?? `http-gateway /admin/alerts → ${res.status}`);
      }
      return (await res.json()) as BreakGlassView;
    },
  };
}
