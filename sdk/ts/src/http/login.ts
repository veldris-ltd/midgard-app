import type { MarkingLevel, PolicyContext } from '../types';
import { GatewayError } from '../errors';
import { assertSafeBaseUrl } from './baseUrl';

/* Login: exchange operator credentials for a PQ-signed bearer token at the
 * authenticated HTTP/JSON edge (`services/http-gateway` `/api/v1/login`). The token
 * is then attached to every `HttpGateway` request (`Authorization: Bearer <token>`),
 * so the console renders authenticated enclosure data — not client-side fixtures.
 * A principal enrolled with a TOTP second factor also sends the current code.
 * Neither call sends anything to a plaintext URL off loopback (`assertSafeBaseUrl`).
 * [RC-37] [RC-29] [VLD-ANB-MIDGARD-0014] */

export interface LoginCredentials {
  username: string;
  password: string;
  /** The current authenticator code, for a principal enrolled with a second factor. */
  totp?: string;
}

export interface LoginResult {
  /** The hex-encoded PQ-signed IdP token to use as the bearer. */
  token: string;
  /** The authenticated subject. */
  subject: string;
  /** Token expiry (unix seconds, as a string). */
  expiresAt: string;
}

/**
 * POST credentials to the gateway's login endpoint and return the issued token.
 * `baseUrl` is the edge's API base (e.g. `http://127.0.0.1:7710/api/v1`). Throws on
 * invalid credentials, an unreachable edge, or a plaintext `baseUrl` off loopback; a
 * refusal is a `GatewayError` with its status.
 */
export async function login(baseUrl: string, creds: LoginCredentials): Promise<LoginResult> {
  const base = assertSafeBaseUrl(baseUrl).replace(/\/$/, '');
  const res = await fetch(`${base}/login`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(
      creds.totp
        ? { username: creds.username, password: creds.password, totp: creds.totp }
        : { username: creds.username, password: creds.password },
    ),
  });
  if (res.status === 401) throw new GatewayError(401, 'Invalid credentials');
  if (res.status === 429) {
    // Too many failed logins for this name: the edge says how long to wait.
    const j = (await res.json().catch(() => ({}))) as { error?: string };
    const wait = res.headers.get('Retry-After');
    throw new GatewayError(429, j.error ?? `Too many failed logins${wait ? `: try again in ${wait} seconds` : ''}`);
  }
  if (!res.ok) throw new GatewayError(res.status, `login failed: ${res.status}`);
  return (await res.json()) as LoginResult;
}

export interface ActivationDetails {
  username: string;
  /** The single-use code an administrator handed over when the account was approved. */
  activationCode: string;
  /** The password the person chooses; the edge says what it accepts. */
  password: string;
}

/**
 * Activate an approved account: `POST /activate` sets its password and spends the code.
 * The answer holds the authenticator link (`otpauth://`) once, for an account with a
 * second factor; the edge never gives it again. A refusal is a `GatewayError`.
 * [RC-29] [VLD-ANB-MIDGARD-0002]
 */
export async function activate(baseUrl: string, details: ActivationDetails): Promise<{ otpauth?: string }> {
  const base = assertSafeBaseUrl(baseUrl).replace(/\/$/, '');
  const res = await fetch(`${base}/activate`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({
      username: details.username,
      activationCode: details.activationCode,
      password: details.password,
    }),
  });
  const j = (await res.json().catch(() => ({}))) as { error?: string; otpauth?: string };
  if (!res.ok) throw new GatewayError(res.status, j.error ?? `activation failed: ${res.status}`);
  return j.otpauth === undefined ? {} : { otpauth: j.otpauth };
}

/** Whether the edge answers its liveness check (`GET /health`). */
export async function health(baseUrl: string): Promise<boolean> {
  try {
    const base = assertSafeBaseUrl(baseUrl).replace(/\/$/, '');
    const res = await fetch(`${base}/health`, { cache: 'no-store' });
    return res.ok && ((await res.json()) as { status?: string }).status === 'ok';
  } catch {
    return false;
  }
}

/**
 * End a session at the edge: `POST /logout` with the token as the bearer, so the
 * gateway revokes it and refuses it from then on, even if a copy survives. A 401
 * means the token was already dead (expired, revoked or re-keyed) and is not an
 * error: the caller clears its own state either way. Throws on any other failure.
 * [VLD-ANB-MIDGARD-0021]
 */
export async function logout(baseUrl: string, token: string): Promise<void> {
  const base = baseUrl.replace(/\/$/, '');
  const res = await fetch(`${base}/logout`, {
    method: 'POST',
    headers: { Authorization: `Bearer ${token}` },
  });
  if (res.ok || res.status === 401) return;
  const j = (await res.json().catch(() => ({}))) as { error?: string };
  throw new GatewayError(res.status, j.error ?? `logout failed: ${res.status}`);
}

/** The signed-in session as the edge reads it from the token (`GET /whoami`). */
export interface Session {
  subject: string;
  roles: string[];
  /** The clearance band. */
  clearance: MarkingLevel;
  compartments: string[];
  /** The purpose the token authorises. */
  purpose: string;
  /** Token expiry (unix seconds). */
  expiresAt: number;
}

/**
 * Ask the edge who `token` belongs to. Throws a `GatewayError` with status 401 when
 * the token has expired or no longer verifies — the session is over — and a plain
 * `Error` when the edge cannot be reached.
 */
export async function whoami(baseUrl: string, token: string): Promise<Session> {
  const base = assertSafeBaseUrl(baseUrl).replace(/\/$/, '');
  const res = await fetch(`${base}/whoami`, { headers: { Authorization: `Bearer ${token}` } });
  if (!res.ok) {
    const j = (await res.json().catch(() => ({}))) as { error?: string };
    throw new GatewayError(res.status, j.error ?? `whoami failed: ${res.status}`);
  }
  return (await res.json()) as Session;
}

/** Whether the server is cut off from outside networks, as far as it knows. */
export type NetworkState = 'isolated' | 'open' | 'unknown';

/**
 * Ask the edge whether its server is cut off from outside networks (`GET /network`).
 * Anything but its plain answer is 'unknown', an edge too old to say included, so an
 * air gap is never shown on a guess. [NFR-PRV-1]
 */
export async function networkState(baseUrl: string, token: string): Promise<NetworkState> {
  try {
    const base = assertSafeBaseUrl(baseUrl).replace(/\/$/, '');
    const res = await fetch(`${base}/network`, { headers: { Authorization: `Bearer ${token}` } });
    const state = res.ok ? ((await res.json()) as { state?: string }).state : undefined;
    return state === 'isolated' || state === 'open' ? state : 'unknown';
  } catch {
    return 'unknown';
  }
}

/** The policy context a session acts under. */
export function sessionPolicy(s: Session): PolicyContext {
  return { subject: s.subject, purpose: s.purpose, clearance: s.clearance, roles: s.roles };
}
