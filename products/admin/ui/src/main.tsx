import * as React from 'react';
import { createRoot } from 'react-dom/client';
import { RouterProvider } from 'react-router'; // v7, one router package [AC-P4.2]
import { initMode } from '@midgard/design-system';
import { AuthGate, CoreAppBar, DemonstrationBanner } from '@midgard/ui-shared';
import {
  assertSafeBaseUrl,
  createAdminHttpGateway,
  gatewayBaseUrl,
  activate,
  health,
  login,
  logout,
  microsoftFinish,
  microsoftOrganisations,
  microsoftStart,
  networkState,
  sessionPolicy,
  whoami,
  type AdminGateway,
  type AdminLiveGateway,
  type Session,
} from '@midgard/sdk';

import '@midgard/design-system/tokens.css';

// Apply persisted colour mode + wire the OS listener.
initMode();

/* The data seam. Built with `VITE_GATEWAY=http`, the console signs in at the gateway
 * and shows what it serves an administrator's console: break-glass windows and alerts
 * (`./live`). The demonstration's screens and fixtures are a separate router, imported
 * only by the other builds, so an http build holds neither. Otherwise it runs on the
 * in-enclosure mock, behind `AuthGate mode="mock"` and the demonstration banner, with
 * `AdminMock` loaded by dynamic import from `@midgard/sdk/mock`. [AC-25.2]
 * [VLD-ANB-MIDGARD-0086] [RF-CA-11] */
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

async function bootstrap() {
  let mockClient: AdminGateway | undefined;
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
    mockClient = new core.AdminCore(session);
    appBar = <CoreAppBar session={session} product="admin" />;
  } else if (import.meta.env.VITE_GATEWAY !== 'http') {
    const { AdminMock } = await import('@midgard/sdk/mock');
    mockClient = new AdminMock();
  }
  const { router } =
    import.meta.env.VITE_GATEWAY === 'http' ? await import('./live/routes') : await import('./app/routes');
  createRoot(document.getElementById('root')!).render(
    <React.StrictMode>
      {appBar ?? (mode === 'mock' && <DemonstrationBanner />)}
      {refusal !== null ? (
        <main role="alert" style={{ padding: 24, fontSize: 14, color: 'var(--accent-danger, #e5484d)' }}>
          <h1 style={{ fontSize: 16 }}>This console cannot connect to its gateway</h1>
          <p>{refusal}</p>
        </main>
      ) : (
        <AuthGate<AdminGateway | AdminLiveGateway, Session>
          mode={mode}
          baseUrl={baseUrl}
          mockClient={mockClient}
          makeClient={(token, session, onUnauthorized) =>
            createAdminHttpGateway({ baseUrl, token, policy: sessionPolicy(session), onUnauthorized })
          }
          login={login}
          whoami={whoami}
          logout={logout}
          activate={activate}
          microsoft={MICROSOFT}
          health={health}
          network={networkState}
        >
          <RouterProvider router={router} />
        </AuthGate>
      )}
    </React.StrictMode>,
  );
}

void bootstrap();
