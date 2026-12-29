/* One read that every screen of a connected console shows a part of. Its server audits
 * each read, so the screens share an answer for a few seconds rather than ask again on
 * every click; `forget` makes the next read a new one. [AC-M-4] */

import type { PolicyContext } from '../types';
import { GatewayError } from '../errors';
import { assertSafeBaseUrl } from './baseUrl';

export interface SharedReadOptions {
  /** Base URL of the HTTP/JSON edge: https://, or http:// on loopback.
   *  [VLD-ANB-MIDGARD-0014] */
  baseUrl: string;
  /** The session's bearer token. */
  token?: string;
  /** The signed-in session's identity, as `whoami` reports it. */
  policy?: PolicyContext;
  /** Called when the edge answers 401. */
  onUnauthorized?: () => void;
}

export interface SharedRead<T> {
  policy(): PolicyContext;
  /** The answer, no older than [`KEEP_MS`]. */
  read(): Promise<T>;
  /** Ask the server at the next `read`. */
  forget(): void;
}

/** How long an answer is shared. */
export const KEEP_MS = 10_000;

const NO_SESSION: PolicyContext = { subject: '', purpose: 'investigation', clearance: 'open', roles: [] };

/** Read `path`, whose answer must hold a list under each of `lists`: another answer is an
 *  error, never an empty screen. A failed read is not kept. */
export function sharedRead<T>(opts: SharedReadOptions, path: string, lists: readonly (keyof T & string)[]): SharedRead<T> {
  const base = assertSafeBaseUrl(opts.baseUrl).replace(/\/$/, '');
  let held: { answer: Promise<T>; at: number } | null = null;

  const ask = async (): Promise<T> => {
    const res = await fetch(`${base}${path}`, opts.token ? { headers: { Authorization: `Bearer ${opts.token}` } } : {});
    const body = (await res.json().catch(() => null)) as Record<string, unknown> | null;
    if (!res.ok) {
      if (res.status === 401) opts.onUnauthorized?.();
      throw new GatewayError(res.status, typeof body?.error === 'string' ? body.error : `http-gateway ${path} → ${res.status}`);
    }
    if (body === null || lists.some((l) => !Array.isArray(body[l]))) {
      throw new GatewayError(502, 'the server sent an answer this console does not know');
    }
    return body as T;
  };

  return {
    policy: () => opts.policy ?? NO_SESSION,
    read() {
      if (held !== null && Date.now() - held.at < KEEP_MS) return held.answer;
      const mine = { answer: ask(), at: Date.now() };
      held = mine;
      mine.answer.catch(() => {
        if (held === mine) held = null;
      });
      return mine.answer;
    },
    forget() {
      held = null;
    },
  };
}
