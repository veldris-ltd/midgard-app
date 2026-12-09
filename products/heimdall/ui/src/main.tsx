import * as React from 'react';
import { createRoot } from 'react-dom/client';
import { RouterProvider } from 'react-router'; // v7, one router package [AC-P4.2]
import { initMode } from '@midgard/design-system';
import { AuthGate, CoreAppBar, DemonstrationBanner } from '@midgard/ui-shared';
import { login, whoami, type HeimdallGateway, type Session } from '@midgard/sdk';
import { router } from './app/routes';
import { DATA_MODE } from './dataMode';

import '@midgard/design-system/tokens.css';

// Apply persisted colour mode + wire the OS listener.
initMode();

/* The data seam. Today the console runs on the in-enclosure mock. To point it
 * at real fused-picture data, replace this one line with a Heimdall HTTP gateway
 * once a browser-reachable bridge exists — no screen changes required.
 *
 * Until then it runs in mock mode, behind `AuthGate mode="mock"` and the demonstration
 * banner, with `HeimdallMock` loaded by dynamic import from `@midgard/sdk/mock`; the
 * switch to http is the `DATA_MODE` line in ./dataMode.ts. [AC-25.2] [VLD-ANB-MIDGARD-0086] */
const mode = DATA_MODE;
const baseUrl = import.meta.env.VITE_GATEWAY_URL ?? 'http://127.0.0.1:7710/api/v1';

/** No HTTP HeimdallGateway exists yet, so http mode has no client to build. */
function noHttpGateway(): never {
  throw new Error('The Heimdall console has no HTTP gateway yet: run it in mock mode.');
}

async function bootstrap() {
  let mockClient: HeimdallGateway | undefined;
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
    mockClient = new core.HeimdallCore(session);
    appBar = <CoreAppBar session={session} product="heimdall" />;
    // The user's feeds are polled only while Heimdall is open, as on the Mac. [NFR-PRV-1]
    void session.invoke('follow_feeds', { on: true }).catch(() => undefined);
    window.addEventListener('pagehide', () => void session.invoke('follow_feeds', { on: false }).catch(() => undefined));
  } else if (mode === 'mock') {
    const { HeimdallMock } = await import('@midgard/sdk/mock');
    mockClient = new HeimdallMock();
  }
  createRoot(document.getElementById('root')!).render(
    <React.StrictMode>
      {appBar ?? (mode === 'mock' && <DemonstrationBanner />)}
      <AuthGate<HeimdallGateway, Session>
        mode={mode}
        baseUrl={baseUrl}
        mockClient={mockClient}
        makeClient={noHttpGateway}
        login={login}
        whoami={whoami}
      >
        <RouterProvider router={router} />
      </AuthGate>
    </React.StrictMode>,
  );
}

void bootstrap();
