import * as React from 'react';
import { createRoot } from 'react-dom/client';
import { RouterProvider } from 'react-router'; // v7, one router package [AC-P4.2]
import { initMode } from '@midgard/design-system';
import { AuthGate, CoreAppBar, DemonstrationBanner } from '@midgard/ui-shared';
import {
  assertSafeBaseUrl,
  createForgeHttpGateway,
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
  type ForgeGateway,
  type ForgeView,
  type Session,
  type SharedRead,
} from '@midgard/sdk';
import { router } from './app/routes';

import '@midgard/design-system/tokens.css';

// Apply persisted colour mode + wire the OS listener.
initMode();

/* The data seam. Built with `VITE_GATEWAY=http`, the console signs in at the gateway
 * and shows the jobs the Forge worker reports to it, those the signed-in user is cleared
 * for: read only, and only the screens they can fill (`src/live`). Otherwise it runs
 * the demonstration's screens on the in-enclosure mock, behind `AuthGate mode="mock"` and
 * the demonstration banner, with `ForgeMock` loaded by dynamic import from
 * `@midgard/sdk/mock`. [RC-37] [AC-M-4] [AC-25.2] [VLD-ANB-MIDGARD-0086] */
const mode: 'http' | 'mock' = import.meta.env.VITE_GATEWAY === 'http' ? 'http' : 'mock';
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

/** The demonstration's client, or the connected console's. */
type Client = ForgeGateway | SharedRead<ForgeView>;

async function bootstrap() {
  let mockClient: Client | undefined;
  let appBar: React.ReactNode = null;
  // In the Windows client (`VITE_GATEWAY=core`): the core-backed gateway of the session
  // the app signed in, under the app's bar; with the client locked, back to sign-in.
  // Tested on the build-time value, so a web build drops the import. [FR-C-1] [RF-CL-5]
  if (import.meta.env.VITE_GATEWAY === 'core') {
    const core = await import('@midgard/sdk/core');
    const session = await core.openCoreSession(core.tauriInvoke());
    if (session === null) {
      window.location.replace('../index.html');
      return;
    }
    mockClient = new core.ForgeCore(session);
    appBar = <CoreAppBar session={session} product="forge" />;
  } else if (import.meta.env.VITE_GATEWAY !== 'http') {
    const { ForgeMock } = await import('@midgard/sdk/mock');
    mockClient = new ForgeMock();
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
        <AuthGate<Client, Session>
          mode={mode}
          baseUrl={baseUrl}
          mockClient={mockClient}
          makeClient={(token, session, onUnauthorized) =>
            createForgeHttpGateway({ baseUrl, token, policy: sessionPolicy(session), onUnauthorized })
          }
          login={login}
          whoami={whoami}
          logout={logout}
          activate={activate}
          microsoft={MICROSOFT}
          health={health}
          network={networkState}
          app="forge"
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
