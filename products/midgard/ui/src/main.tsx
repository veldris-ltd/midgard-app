import * as React from 'react';
import { createRoot } from 'react-dom/client';
import { RouterProvider } from 'react-router'; // v7, one router package [AC-P4.2]
import { initMode } from '@midgard/design-system';
import { AuthGate, CoreAppBar, DemonstrationBanner } from '@midgard/ui-shared';
import {
  assertSafeBaseUrl,
  createHttpGateway,
  gatewayBaseUrl,
  activate,
  health,
  login,
  logout,
  microsoftFinish,
  microsoftOrganisations,
  microsoftStart,
  installedApps,
  leaveFor,
  arriveAt,
  networkState,
  sessionPolicy,
  whoami,
  type GatewayClient,
  type Session,
} from '@midgard/sdk';
import { router } from './app/routes';

import '@midgard/design-system/tokens.css';

// Apply persisted colour mode + wire the OS listener.
initMode();

/* The data seam.
 *
 * By DEFAULT the console authenticates against the real Rust HTTP/JSON edge
 * (`cargo run -p http-gateway -- --dev`, 127.0.0.1:7710): `AuthGate` presents a login,
 * exchanges credentials for a PQ-signed token, and injects the authenticated
 * `HttpGateway` so screens render live enclosure data — not fixtures. [RC-37]
 *
 * Set `VITE_GATEWAY=mock` for an OFFLINE DEMO only (no auth, seeded fixtures via
 * `MockGateway`, under a demonstration banner). Screens are unchanged either way —
 * they depend only on the GatewayClient interface. The mock is loaded by dynamic
 * import in mock mode only, so Vite emits it as a separate chunk that an http build
 * never references. [RC-37] [AC-25.2] [VLD-ANB-MIDGARD-0086]
 *
 * The edge speaks plaintext HTTP, so `VITE_GATEWAY_URL` must be https://, or http://
 * on loopback (the SSH tunnel). Any other URL is refused here, before a login form is
 * shown, as it is when the console is built (vite.config.ts) and inside the SDK.
 * [RC-24] [VLD-ANB-MIDGARD-0014] */
// `core` is the Windows client: its gateway is supplied as a mock-mode client is, with no
// login (the app signed in) and no demonstration banner (the app bar names the data).
const mode: 'http' | 'mock' =
  import.meta.env.VITE_GATEWAY === 'mock' || import.meta.env.VITE_GATEWAY === 'core' ? 'mock' : 'http';
// Served over https:// by the server's TLS proxy (mg-install publish), a console built
// for the tunnel's loopback edge reaches the gateway on its own origin. [RC-33]
const baseUrl = gatewayBaseUrl(import.meta.env.VITE_GATEWAY_URL, window.location);
let refusal: string | null = null;
if (mode === 'http') {
  try {
    assertSafeBaseUrl(baseUrl);
  } catch (e) {
    refusal = e instanceof Error ? e.message : String(e);
  }
}

const MICROSOFT = { organisations: microsoftOrganisations, start: microsoftStart, finish: microsoftFinish };
const MOVE = { leave: leaveFor, arrive: arriveAt };

async function bootstrap() {
  let mockClient: GatewayClient | undefined;
  let appBar: React.ReactNode = null;
  // In the Windows client (`VITE_GATEWAY=core`): the core-backed gateway of the session
  // the app signed in, under the app's bar; with the client locked, back to sign-in.
  // [FR-C-1] [RF-CL-5]
  if (import.meta.env.VITE_GATEWAY === 'core') {
    const core = await import('@midgard/sdk/core');
    const session = await core.openCoreSession(core.tauriInvoke());
    if (session === null) {
      window.location.replace('../index.html');
      return;
    }
    mockClient = new core.MidgardCore(session);
    appBar = <CoreAppBar session={session} product="midgard" />;
  }
  // Tested on the build-time value itself, not on `mode`, so that every bundler folds
  // it to false in an http build and drops the import, not just leaves it unreached.
  if (import.meta.env.VITE_GATEWAY === 'mock') {
    const { MockGateway } = await import('@midgard/sdk/mock');
    mockClient = new MockGateway();
  }
  createRoot(document.getElementById('root')!).render(
    <React.StrictMode>
      {appBar ?? (mode === 'mock' && <DemonstrationBanner />)}
      {refusal !== null ? (
        <main role="alert" style={{ padding: 24, fontSize: 14, color: 'var(--accent-danger, #e5484d)' }}>
          <h1 style={{ fontSize: 16 }}>This console cannot connect to its gateway</h1>
          <p>{refusal}</p>
        </main>
      ) : (
        <AuthGate<GatewayClient, Session>
          mode={mode}
          baseUrl={baseUrl}
          mockClient={mockClient}
        makeClient={(token, session, onUnauthorized) =>
          createHttpGateway({ baseUrl, token, policy: sessionPolicy(session), onUnauthorized })
        }
        login={login}
        whoami={whoami}
          logout={logout}
          activate={activate}
          microsoft={MICROSOFT}
          health={health}
          network={networkState}
          app="midgard"
          apps={installedApps}
          move={MOVE}
        >
          <RouterProvider router={router} />
        </AuthGate>
      )}
    </React.StrictMode>,
  );
}

void bootstrap();
