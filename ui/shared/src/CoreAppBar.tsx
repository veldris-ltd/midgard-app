/* The Windows client's app bar, above whichever console is open: the six consoles to
 * switch between, the data chip, the signed-in persona, the core's sync and custody
 * status, going offline, syncing, and locking. Shown only when a console is built for
 * the app (`VITE_GATEWAY=core`); a web build never renders it. Everything it shows
 * comes from the host's commands (`status`, `set_offline`, `sync_now`, `lock`).
 * [FR-C-1] [FR-C-4] [FR-C-5] [RF-CL-5] */

import * as React from 'react';
import { Button, KeyCustodyChip, ProductMark, SyncStatus, Switch } from '@midgard/design-system';
import type { CoreSession } from '@midgard/sdk/core';
import type { ConsoleProduct } from './nav';

/** The bar's height; the console frame below it takes the rest of the window. */
export const CORE_APP_BAR_HEIGHT = 44;

/** The consoles, in the order the suite lists them. Each is its own page in the app,
 * beside the others (`../<product>/index.html`). */
export const CORE_CONSOLES: readonly ConsoleProduct[] = ['midgard', 'heimdall', 'forge', 'mimir', 'bifrost', 'admin'];

/** The host's status row, as its `status` command gives it. */
export interface CoreChips {
  syncPhase: 'synced' | 'syncing' | 'offline' | 'conflict';
  pending: number;
  lastSync: number | null;
  tier: 'on-device' | 'remote' | 'hybrid' | 'disabled';
  tierReason: string;
  custodyFloor: string;
  hardwareWrapped: boolean;
}

/** How often the bar refreshes the status row. */
const STATUS_POLL_MS = 5000;

export interface CoreAppBarProps {
  session: CoreSession;
  /** The console open now. */
  product: ConsoleProduct;
}

export function CoreAppBar({ session, product }: CoreAppBarProps): React.ReactElement {
  const [chips, setChips] = React.useState<CoreChips | null>(null);
  const [busy, setBusy] = React.useState(false);
  const [problem, setProblem] = React.useState<string | null>(null);

  React.useEffect(() => {
    document.documentElement.style.setProperty('--midgard-app-bar', `${CORE_APP_BAR_HEIGHT}px`);
    let live = true;
    const refresh = () =>
      session
        .invoke<CoreChips>('status')
        .then((c) => live && setChips(c))
        .catch(() => {
          // Locked elsewhere (another console page locked): back to sign-in.
          if (live) window.location.replace('../index.html');
        });
    void refresh();
    const timer = setInterval(refresh, STATUS_POLL_MS);
    return () => {
      live = false;
      clearInterval(timer);
    };
  }, [session]);

  const run = async (step: () => Promise<CoreChips>) => {
    setBusy(true);
    setProblem(null);
    try {
      setChips(await step());
    } catch (e) {
      setProblem(e instanceof Error ? e.message : String((e as { message?: string })?.message ?? e));
    } finally {
      setBusy(false);
    }
  };

  const offline = chips?.syncPhase === 'offline';
  const syncState: 'offline' | 'syncing' | 'synced' | 'merged' =
    chips === null ? 'syncing' : chips.syncPhase === 'conflict' ? 'merged' : chips.syncPhase;

  return (
    <header
      role="banner"
      aria-label="Midgard app"
      style={{
        height: CORE_APP_BAR_HEIGHT,
        display: 'flex',
        alignItems: 'center',
        gap: 12,
        padding: '0 12px',
        borderBottom: '1px solid var(--border-subtle, #2a2c31)',
        background: 'var(--bg-elevated, #111216)',
        fontFamily: 'var(--font-sans, system-ui, sans-serif)',
        fontSize: 12,
        position: 'sticky',
        top: 0,
        zIndex: 1100,
      }}
    >
      <nav aria-label="Consoles" style={{ display: 'flex', gap: 4 }}>
        {CORE_CONSOLES.map((p) => (
          <a
            key={p}
            href={`../${p}/index.html`}
            aria-current={p === product ? 'page' : undefined}
            title={p === product ? `${p} (open)` : `Open ${p}`}
            style={{
              display: 'inline-flex',
              alignItems: 'center',
              padding: '4px 6px',
              borderRadius: 6,
              textDecoration: 'none',
              outlineOffset: 2,
              background: p === product ? 'var(--bg-selected, rgba(255,255,255,0.08))' : 'transparent',
            }}
          >
            <ProductMark product={p} size="sm" showDescriptor={false} />
          </a>
        ))}
      </nav>
      <span
        role="status"
        title="The release's built-in sample data. Import your own, or connect a gateway, to see live data."
        style={{
          padding: '2px 8px',
          borderRadius: 4,
          fontWeight: 600,
          letterSpacing: '0.04em',
          color: 'var(--ink-950, #050506)',
          background: 'var(--warn, #f0a824)',
        }}
      >
        SAMPLE WORKSPACE
      </span>
      <span style={{ flex: 1 }} />
      {problem !== null && (
        <span role="alert" style={{ color: 'var(--accent-danger, #e5484d)', maxWidth: 360, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }} title={problem}>
          {problem}
        </span>
      )}
      <span title={`${session.persona.display} · ${session.persona.clearanceLabel}`}>
        {session.persona.display} · {session.persona.role}
      </span>
      <SyncStatus state={syncState} queued={chips?.pending ?? 0} />
      <span title={chips ? `${chips.custodyFloor}${chips.hardwareWrapped ? ' · TPM' : ' · software (DPAPI)'}` : undefined}>
        <KeyCustodyChip platform="windows" />
      </span>
      <Switch
        label="Offline"
        checked={offline}
        disabled={busy || chips === null}
        onChange={(next) => void run(() => session.invoke<CoreChips>('set_offline', { offline: next }))}
      />
      <Button
        size="sm"
        variant="secondary"
        disabled={busy || offline}
        onClick={() => void run(async () => (await session.invoke<{ chips: CoreChips }>('sync_now')).chips)}
      >
        Sync
      </Button>
      <Button
        size="sm"
        variant="secondary"
        disabled={busy}
        onClick={() => {
          setBusy(true);
          session
            .invoke('lock')
            .then(() => window.location.replace('../index.html'))
            .catch((e) => {
              setBusy(false);
              setProblem(String((e as { message?: string })?.message ?? e));
            });
        }}
      >
        Lock
      </Button>
    </header>
  );
}
