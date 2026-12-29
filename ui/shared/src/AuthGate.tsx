import * as React from 'react';
import { DataProvider } from './DataProvider';
import { WEB_APPS, appHref, handOver, HANDOVER_MS, isWebApp, takeOver, withdraw, type WebApp } from './apps';
import { FrontDoor, type Credentials, type FrontDoorProps } from './frontdoor/FrontDoor';
import type { MicrosoftAnswer, MicrosoftOrganisation, MicrosoftSignIn } from './frontdoor/microsoft';
import { alreadyOver, CLOCK_AHEAD } from './frontdoor/problems';
import { NETWORK_EVERY_MS, type NetworkState } from './seals';
import { signOutAtServer, type Logout } from './signOut';

/* AuthGate — the login boundary for a production console.
 *
 * In `http` mode (the default in production) the app is gated behind a login: the
 * operator exchanges credentials for a PQ-signed token, and only then is the
 * authenticated `HttpGateway` injected and the console rendered against live
 * enclosure data. In `mock` mode (explicit offline demos only) it passes straight
 * through with the in-process mock — no auth. A principal enrolled with a TOTP second
 * factor adds the code from their authenticator app; it is sent only when entered.
 * `FrontDoor` is the page itself; the session is made and kept here.
 *
 * The token is held in React state only, never in web storage, so no script on the
 * origin can read it back from there. A reload therefore returns to sign-in, by
 * design. A move to another app of the same server takes the session along by a code
 * the edge gives for it, which works once and for seconds (`apps.ts`). Signing out tells the edge first (`logout`), which revokes the token so a
 * copy of it is refused too, and only then clears the session here.
 * [RC-37] [RC-29] [VLD-ANB-MIDGARD-0021]
 *
 * The mock client is optional so that an http build need not construct, or bundle, a
 * mock: a console in mock mode loads one from `@midgard/sdk/mock` and passes it here.
 * [VLD-ANB-MIDGARD-0086] [AC-25.2] */

const EXPIRED = 'Your session has ended. Sign in again.';

/** Who is signed in, as the edge reads it from the token. */
export interface SessionIdentity {
  subject: string;
  roles: string[];
  clearance: string;
  compartments: string[];
  purpose: string;
  /** Token expiry (unix seconds). */
  expiresAt: number;
}

export interface AuthGateProps<C, S extends SessionIdentity = SessionIdentity> {
  /** `http` = authenticate against the edge; `mock` = offline demo, no auth. */
  mode: 'http' | 'mock';
  /** The edge API base, e.g. `http://127.0.0.1:7710/api/v1`. */
  baseUrl: string;
  /** The client used in `mock` mode; required there, and never needed in `http` mode. */
  mockClient?: C;
  /** Build the authenticated client for a session (http mode, post-login). It must
   *  call `onUnauthorized` when the edge answers 401, which ends the session. */
  makeClient: (token: string, session: S, onUnauthorized: () => void) => C;
  /** Exchange credentials for a token (the SDK `login`). */
  login: (
    baseUrl: string,
    creds: { username: string; password: string; totp?: string },
  ) => Promise<{ token: string; subject: string }>;
  /** Who a token belongs to (the SDK `whoami`); rejects with `status` 401 for a token
   *  that has expired or no longer verifies. */
  whoami: (baseUrl: string, token: string) => Promise<S>;
  /** End a session at the edge (the SDK `logout`), so the token is revoked there and
   *  not merely forgotten here. Without it, signing out only clears this console. */
  logout?: Logout;
  /** Activate an approved account (the SDK `activate`). Without it the sign-in page
   *  offers no activation. */
  activate?: (
    baseUrl: string,
    details: { username: string; activationCode: string; password: string },
  ) => Promise<{ otpauth?: string }>;
  /** Sign in with Microsoft (the SDK's three calls). Without it the page never offers
   *  it. [RF-IAM-4] */
  microsoft?: {
    organisations: (baseUrl: string, origin: string) => Promise<MicrosoftOrganisation[]>;
    start: (baseUrl: string, organisation: string) => string;
    finish: (
      baseUrl: string,
      code?: string,
    ) => Promise<Exclude<MicrosoftAnswer, { state: 'signed-in' }> | { state: 'signed-in'; token: string }>;
  };
  /** Whether the edge answers (the SDK `health`). Without it the page does not say. */
  health?: (baseUrl: string) => Promise<boolean>;
  /** What the edge knows of its server's connection (the SDK `networkState`), for the
   *  frame's status light. Without it the light says it was not checked. */
  network?: (baseUrl: string, token: string) => Promise<NetworkState>;
  /** Which app this is, which its server runs (the SDK `installedApps`), and how a
   *  session moves between them (the SDK `leaveFor` and `arriveAt`). With all three, the
   *  frame offers the others, and moving to one keeps the session. */
  app?: WebApp;
  apps?: (baseUrl: string, token: string, site: string) => Promise<string[]>;
  move?: {
    /** A code for this session, for the page of `app`. */
    leave: (baseUrl: string, token: string, app: string) => Promise<string>;
    /** The session a code was given for: its token. */
    arrive: (baseUrl: string, code: string, app: string) => Promise<string>;
  };
  children: React.ReactNode;
}

interface SessionState {
  /** The signed-in identity; `null` in mock mode. */
  session: SessionIdentity | null;
  /** End the session at the edge, then return to sign-in; `null` in mock mode. */
  signOut: (() => void) | null;
  /** Whether the server is cut off from outside networks; `null` in mock mode. */
  network: NetworkState | null;
  /** The server's apps, this one included; empty until they are known, and in mock mode. */
  apps: InstalledApp[];
}

/** An app this person can move to. */
export interface InstalledApp {
  id: WebApp;
  href: string;
  /** Open it in this tab, signed in as now. */
  open: () => void;
}

const NONE: SessionState = { session: null, signOut: null, network: null, apps: [] };
const SessionContext = React.createContext<SessionState>(NONE);

/** The code another app left for this page, read once however often React asks. */
let left: { code: string | null } | null = null;
function sessionLeft(app: WebApp | undefined): string | null {
  left ??= { code: takeOver(window.sessionStorage, app, Date.now()) };
  return left.code;
}

/** The signed-in session and a way to end it, for the console frame (the Account
 *  menu) and any screen that shows who is acting. [RC-37] */
export function useSession(): SessionState {
  return React.useContext(SessionContext);
}

export function AuthGate<C, S extends SessionIdentity = SessionIdentity>(
  props: AuthGateProps<C, S>,
): React.ReactElement {
  const { mode, baseUrl, mockClient, makeClient, login, whoami, logout, activate, microsoft, health, network, app, apps, move, children } = props;
  if (mode === 'mock' && mockClient === undefined) {
    throw new Error(
      "AuthGate: mode 'mock' needs a mockClient; load one with await import('@midgard/sdk/mock')",
    );
  }

  // Memory only: a reload starts at sign-in.
  const [token, setToken] = React.useState<string | null>(null);
  const [session, setSession] = React.useState<S | null>(null);
  const [notice, setNotice] = React.useState<string | null>(null);
  const [net, setNet] = React.useState<NetworkState>('unknown');
  // The front door stays over the console while its wall opens, then goes.
  const [atDoor, setAtDoor] = React.useState(true);
  // Coming from another app, there is no door unless its session is refused.
  const [arriving, setArriving] = React.useState(() => {
    const code = sessionLeft(app); // whatever this page is, nothing stays in storage
    return mode === 'http' && move !== undefined && code !== null;
  });
  const [ids, setIds] = React.useState<WebApp[]>([]);

  const end = React.useCallback((message: string | null) => {
    setToken(null);
    setSession(null);
    setNotice(message);
    setAtDoor(true);
  }, []);
  const expire = React.useCallback(() => end(EXPIRED), [end]);
  const signOut = React.useCallback(() => {
    void signOutAtServer(logout, baseUrl, token, end);
  }, [logout, baseUrl, token, end]);

  // The token's own expiry ends the session on time, not at the next failed request.
  React.useEffect(() => {
    if (!session) return undefined;
    const ms = session.expiresAt * 1000 - Date.now();
    if (ms <= 0) {
      expire();
      return undefined;
    }
    const t = setTimeout(expire, Math.min(ms, 2 ** 31 - 1));
    return () => clearTimeout(t);
  }, [session, expire]);

  // Asked at sign-in and now and then: each answer is a request the ledger records.
  React.useEffect(() => {
    setNet('unknown');
    if (!network || !token) return undefined;
    let gone = false;
    const ask = async () => {
      const state = await network(baseUrl, token);
      if (!gone) setNet(state);
    };
    void ask();
    const timer = setInterval(() => void ask(), NETWORK_EVERY_MS);
    return () => {
      gone = true;
      clearInterval(timer);
    };
  }, [network, baseUrl, token]);

  // What else the server runs. Unanswered, nothing is offered.
  React.useEffect(() => {
    setIds([]);
    const site = app && appHref(app, 'midgard', window.location.href);
    if (!apps || !token || !site) return undefined;
    let gone = false;
    void apps(baseUrl, token, site).then((found) => {
      if (!gone) setIds(WEB_APPS.filter((id) => found.includes(id)));
    });
    return () => {
      gone = true;
    };
  }, [apps, app, baseUrl, token]);
  const installed = React.useMemo<InstalledApp[]>(() => {
    if (!app || !token || !move || !isWebApp(app)) return [];
    return ids.flatMap((id) => {
      const href = appHref(app, id, window.location.href);
      if (href === null) return [];
      const open = () => {
        void move
          .leave(baseUrl, token, id)
          .then((code) => {
            handOver(window.sessionStorage, code, id, Date.now());
            // If this page is still here, the move did not happen.
            setTimeout(() => withdraw(window.sessionStorage), HANDOVER_MS);
          })
          // Without a code the app still opens, and asks for a sign-in.
          .catch(() => undefined)
          .then(() => window.location.assign(href));
      };
      return [{ id, href, open }];
    });
  }, [app, token, ids, move, baseUrl]);

  const client = React.useMemo<C | undefined>(
    () => (mode === 'mock' || !token || !session ? mockClient : makeClient(token, session, expire)),
    [mode, token, session, mockClient, makeClient, expire],
  );
  const state = React.useMemo<SessionState>(
    () => (mode === 'mock' ? NONE : { session, signOut, network: net, apps: installed }),
    [mode, session, signOut, net, installed],
  );

  const begin = React.useCallback(
    async (fresh: string) => {
      const s = await whoami(baseUrl, fresh);
      if (alreadyOver(s.expiresAt, Date.now())) {
        // Never opened here, so end it at the edge too, where it may still be good.
        void logout?.(baseUrl, fresh).catch(() => undefined);
        throw new Error(CLOCK_AHEAD);
      }
      setNotice(null);
      setSession(s);
      setToken(fresh);
    },
    [whoami, logout, baseUrl],
  );
  // The session brought from another app: the server says whose it is, or it is over.
  React.useEffect(() => {
    if (!arriving) return;
    const brought = sessionLeft(app);
    left = { code: null };
    if (brought === null || !app || !move) return;
    move
      .arrive(baseUrl, brought, app)
      .then(begin)
      .then(() => setAtDoor(false))
      .catch(() => setNotice(EXPIRED))
      .finally(() => setArriving(false));
  }, [arriving, app, move, baseUrl, begin]);
  const signIn = React.useCallback(
    async (creds: Credentials) => {
      const res = await login(baseUrl, creds);
      await begin(res.token);
    },
    [login, begin, baseUrl],
  );
  const viaMicrosoft = React.useMemo<MicrosoftSignIn | undefined>(
    () =>
      microsoft && {
        organisations: () => microsoft.organisations(baseUrl, window.location.origin),
        leave: (organisation) => window.location.assign(microsoft.start(baseUrl, organisation)),
        finish: async (code) => {
          const answer = await microsoft.finish(baseUrl, code);
          if (answer.state !== 'signed-in') return answer;
          await begin(answer.token);
          return { state: 'signed-in' };
        },
      },
    [microsoft, begin, baseUrl],
  );
  const activateHere = React.useMemo<FrontDoorProps['activate']>(
    () => activate && ((details) => activate(baseUrl, details)),
    [activate, baseUrl],
  );
  const checkHealth = React.useMemo(() => health && (() => health(baseUrl)), [health, baseUrl]);
  const opened = React.useCallback(() => setAtDoor(false), []);

  const inside = mode === 'mock' || (token !== null && session !== null);
  return (
    <>
      {inside && (
        <SessionContext.Provider value={state}>
          <DataProvider client={client}>{children}</DataProvider>
        </SessionContext.Provider>
      )}
      {mode === 'http' && !arriving && (atDoor || !inside) && (
        <FrontDoor
          key="front-door"
          signIn={signIn}
          activate={activateHere}
          microsoft={viaMicrosoft}
          checkHealth={checkHealth}
          notice={notice}
          open={inside}
          onOpened={opened}
        />
      )}
    </>
  );
}
