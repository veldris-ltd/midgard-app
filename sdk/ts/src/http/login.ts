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

/** An organisation people may sign in from with their Microsoft 365 account. */
export interface MicrosoftOrganisation {
  id: string;
  /** Its name, as its button shows it. */
  name: string;
}

/**
 * The organisations whose people can sign in with Microsoft on a page opened at
 * `origin` (`GET /auth/options`). Microsoft sends the browser back to one address only,
 * and the attempt is kept in a cookie of that address, so a page opened anywhere else —
 * through the tunnel, say — is offered none; nor is one on an edge too old to say.
 * [RF-IAM-4]
 */
export async function microsoftOrganisations(baseUrl: string, origin: string): Promise<MicrosoftOrganisation[]> {
  try {
    const base = assertSafeBaseUrl(baseUrl).replace(/\/$/, '');
    if (new URL(base).origin !== origin) return [];
    const res = await fetch(`${base}/auth/options`, { cache: 'no-store' });
    if (!res.ok) return [];
    const j = (await res.json()) as { microsoft?: MicrosoftOrganisation[]; origin?: string };
    return j.origin === origin ? (j.microsoft ?? []) : [];
  } catch {
    return [];
  }
}

/** Where the browser goes to sign in with Microsoft: the edge, which sends it on. */
export function microsoftStart(baseUrl: string, organisation: string): string {
  const base = assertSafeBaseUrl(baseUrl).replace(/\/$/, '');
  return `${base}/auth/microsoft/start?organisation=${encodeURIComponent(organisation)}`;
}

/** What came of signing in with Microsoft. */
export type MicrosoftAnswer =
  | ({ state: 'signed-in' } & LoginResult)
  /** Midgard's own one-time code is wanted as well. */
  | { state: 'code'; wrong: boolean }
  /** The same, the first time: the authenticator link to set it up with. */
  | { state: 'set-code'; wrong: boolean; subject: string; totpUri: string }
  /** Nobody here knows them: they are on the administrators' list. */
  | { state: 'asking' }
  | { state: 'refused'; reason: string };

/**
 * Collect the sign-in this browser has just come back from Microsoft with
 * (`POST /auth/microsoft/finish`), giving Midgard's one-time `code` when asked for it.
 * The edge knows the browser by a cookie no script can read. [RF-IAM-4]
 */
export async function microsoftFinish(baseUrl: string, code?: string): Promise<MicrosoftAnswer> {
  const base = assertSafeBaseUrl(baseUrl).replace(/\/$/, '');
  const res = await fetch(`${base}/auth/microsoft/finish`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(code === undefined ? {} : { code }),
  });
  if (!res.ok) {
    const j = (await res.json().catch(() => ({}))) as { error?: string };
    throw new GatewayError(res.status, j.error ?? `sign-in failed: ${res.status}`);
  }
  return (await res.json()) as MicrosoftAnswer;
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

/**
 * The apps with screens at `site` whose services this server runs. Two answers are put
 * together, so that an app is offered only when it will open: the edge's (`GET /apps`),
 * and the site's own list of the screens it holds (`apps.json`). Either missing, none.
 */
export async function installedApps(baseUrl: string, token: string, site: string): Promise<string[]> {
  const list = async (url: string, init?: RequestInit): Promise<string[]> => {
    const res = await fetch(url, init);
    const apps = res.ok ? ((await res.json()) as { apps?: unknown }).apps : undefined;
    return Array.isArray(apps) ? apps.filter((a): a is string => typeof a === 'string') : [];
  };
  try {
    const base = assertSafeBaseUrl(baseUrl).replace(/\/$/, '');
    const [running, held] = await Promise.all([
      list(`${base}/apps`, { headers: { Authorization: `Bearer ${token}` } }),
      list(new URL('apps.json', site).href),
    ]);
    return running.filter((id) => held.includes(id));
  } catch {
    return [];
  }
}

/**
 * A code for this session, for the page of `app` to open with (`POST /session/leave`):
 * good for that app, once, and for a few seconds. It is what goes through the browser's
 * storage; the token never does. [AC-RF-IAM-2d]
 */
export function leaveFor(baseUrl: string, token: string, app: string): Promise<string> {
  return handoff(baseUrl, 'leave', { app }, 'code', { Authorization: `Bearer ${token}` });
}

/** The session `code` was given for `app` (`POST /session/arrive`): its token. */
export function arriveAt(baseUrl: string, code: string, app: string): Promise<string> {
  return handoff(baseUrl, 'arrive', { app, code }, 'token');
}

async function handoff(
  baseUrl: string,
  step: 'leave' | 'arrive',
  body: Record<string, string>,
  gives: 'code' | 'token',
  headers: Record<string, string> = {},
): Promise<string> {
  const base = assertSafeBaseUrl(baseUrl).replace(/\/$/, '');
  const res = await fetch(`${base}/session/${step}`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', ...headers },
    body: JSON.stringify(body),
  });
  const j = (await res.json().catch(() => ({}))) as Record<string, unknown>;
  const given = j[gives];
  if (!res.ok || typeof given !== 'string' || given === '') {
    throw new GatewayError(res.status, typeof j.error === 'string' ? j.error : `session ${step} failed: ${res.status}`);
  }
  return given;
}

/** The policy context a session acts under. */
export function sessionPolicy(s: Session): PolicyContext {
  return { subject: s.subject, purpose: s.purpose, clearance: s.clearance, roles: s.roles };
}
