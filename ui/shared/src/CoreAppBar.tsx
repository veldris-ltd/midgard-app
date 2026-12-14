/* The Windows client's app bar, above whichever console is open: the six consoles to
 * switch between, the data chip, the signed-in persona, the core's sync and custody
 * status, going offline, syncing, and locking. Shown only when a console is built for
 * the app (`VITE_GATEWAY=core`); a web build never renders it. Everything it shows
 * comes from the host's commands (`status`, `data_chip`, `set_offline`, `sync_now`,
 * `lock`, and `touch` for the idle lock). Below the console, the Mac app's invitation over the sample workspace, until
 * the user dismisses it or brings data of their own.
 * [FR-C-1] [FR-C-4] [FR-C-5] [RF-CL-5] */

import * as React from 'react';
import { Button, ProductMark, SyncStatus, Switch } from '@midgard/design-system';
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

/** The data chip and the invitation, as the host's `data_chip` command gives them. */
export interface CoreDataChip {
  imported: boolean;
  feeds: number;
  invite: boolean;
}

/** Your Data, on the app's own page. */
export const YOUR_DATA_HREF = '../index.html#your-data';

/** The live gateway, as the host's `gateway_status` command gives it (never a token). */
export interface CoreLive {
  host: string;
  transport: string;
  subject: string;
  clearance: string;
  compartments: string[];
  purpose: string;
}

/** How often the bar refreshes the status row. */
const STATUS_POLL_MS = 5000;

/** The shortest gap between two reports of input to the idle lock. */
const TOUCH_EVERY_MS = 5000;

export interface CoreAppBarProps {
  session: CoreSession;
  /** The console open now. */
  product: ConsoleProduct;
}

export function CoreAppBar({ session, product }: CoreAppBarProps): React.ReactElement {
  const [chips, setChips] = React.useState<CoreChips | null>(null);
  const [live, setLive] = React.useState<CoreLive | null>(null);
  const [data, setData] = React.useState<CoreDataChip | null>(null);
  const [busy, setBusy] = React.useState(false);
  const [problem, setProblem] = React.useState<string | null>(null);

  React.useEffect(() => {
    document.documentElement.style.setProperty('--midgard-app-bar', `${CORE_APP_BAR_HEIGHT}px`);
    let mounted = true;
    const refresh = () => {
      session
        .invoke<CoreChips>('status')
        .then((c) => mounted && setChips(c))
        .catch(() => {
          // Locked elsewhere (another console page locked): back to sign-in.
          if (mounted) window.location.replace('../index.html');
        });
      session
        .invoke<{ live: CoreLive | null }>('gateway_status')
        .then((g) => mounted && setLive(g.live))
        .catch(() => undefined);
      session
        .invoke<CoreDataChip>('data_chip')
        .then((d) => mounted && setData(d))
        .catch(() => undefined);
    };
    void refresh();
    const timer = setInterval(refresh, STATUS_POLL_MS);
    // The user's input postpones the host's idle lock (five minutes, as on the Mac);
    // reported at most every few seconds. Once it locks, `status` fails and the page
    // returns to sign-in.
    let last = 0;
    const touch = () => {
      const now = Date.now();
      if (now - last < TOUCH_EVERY_MS) return;
      last = now;
      void session.invoke('touch').catch(() => undefined);
    };
    const events = ['pointerdown', 'keydown', 'wheel', 'pointermove'] as const;
    for (const e of events) window.addEventListener(e, touch, { passive: true });
    return () => {
      mounted = false;
      clearInterval(timer);
      for (const e of events) window.removeEventListener(e, touch);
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
        borderBottom: '1px solid var(--border, #2a2c31)',
        background: 'var(--surface-raised, #111216)',
        fontFamily: 'var(--font-sans, system-ui, sans-serif)',
        fontSize: 12,
        position: 'sticky',
        top: 0,
        zIndex: 1100,
        // Never wider than the window: what does not fit is clipped, not scrolled.
        overflow: 'hidden',
        whiteSpace: 'nowrap',
      }}
    >
      <nav aria-label="Consoles" style={{ display: 'flex', gap: 2, flex: 'none' }}>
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
              background: p === product ? 'var(--accent-tint, rgba(255,255,255,0.08))' : 'transparent',
            }}
          >
            {/* The open console by name; the others by their letter tile alone. */}
            <span style={p === product ? undefined : { width: 26, overflow: 'hidden', display: 'inline-flex' }}>
              <ProductMark product={p} size="sm" showDescriptor={false} aria-label={p} />
            </span>
          </a>
        ))}
      </nav>
      {/* The data chip, as the Mac app's: LIVE on Midgard's screens while a gateway is
          connected (the only ones it serves), the sample workspace everywhere else. */}
      {live && product === 'midgard' ? (
        <span
          role="status"
          title={`Midgard's screens read ${live.host} (${live.transport}). The other consoles show the sample workspace, not live data.`}
          style={{ padding: '2px 8px', borderRadius: 4, fontWeight: 600, letterSpacing: '0.04em', color: 'var(--ink-950, #050506)', background: 'var(--secure, #3ecf8e)' }}
        >
          LIVE · {live.host}
        </span>
      ) : (
        <span
          role="status"
          aria-label={data?.imported ? 'Data: the sample workspace and your imported files' : 'Data: the sample workspace, built into the app'}
          title="The release's built-in sample data. Import your own, or connect a gateway, to see live data."
          style={{ padding: '2px 8px', borderRadius: 4, fontWeight: 600, letterSpacing: '0.04em', color: 'var(--ink-950, #050506)', background: 'var(--info, #5b8def)' }}
        >
          {data?.imported ? 'SAMPLE WORKSPACE + IMPORTED' : 'SAMPLE WORKSPACE'}
        </span>
      )}
      {live && product !== 'midgard' && (
        <span style={{ color: 'var(--secure, #3ecf8e)' }} title={`Midgard's screens read ${live.host}; this console shows the sample workspace.`}>
          LIVE · {live.host} · Midgard only
        </span>
      )}
      <span style={{ flex: 1 }} />
      {problem !== null && (
        <span role="alert" style={{ color: 'var(--danger, #e5484d)', maxWidth: 360, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }} title={problem}>
          {problem}
        </span>
      )}
      <span
        title={`${session.persona.display} · ${session.persona.role} · ${session.persona.clearanceLabel}`}
        style={{ overflow: 'hidden', textOverflow: 'ellipsis', minWidth: 0, flex: '0 1 auto' }}
      >
        {/* Connected, the subject the gateway signed in, never a sample persona's name. */}
        {live ? live.subject : session.persona.display}
      </span>
      <SyncStatus
        state={syncState}
        queued={chips?.pending ?? 0}
        detail={chips === null ? '…' : chips.pending > 0 ? `${chips.pending} queued` : 'up to date'}
      />
      {/* What holds this device's keys, as the core reports it: the TPM, or DPAPI
          (software) where there is none. */}
      {chips !== null && (
        <span
          title={chips.custodyFloor}
          style={{
            padding: '2px 8px',
            borderRadius: 4,
            border: '1px solid var(--border-strong, #3a3d44)',
            color: chips.hardwareWrapped ? 'var(--secure, #3ecf8e)' : 'var(--warn, #f0a824)',
            fontFamily: 'var(--font-mono, monospace)',
          }}
        >
          {chips.hardwareWrapped ? 'TPM' : 'DPAPI · SOFTWARE'}
        </span>
      )}
      <a
        href={YOUR_DATA_HREF}
        title="Import your own files, connect a gateway, or add feeds"
        style={{ color: 'inherit', padding: '4px 8px', borderRadius: 6, border: '1px solid var(--border-strong, #3a3d44)', textDecoration: 'none' }}
      >
        Your data
      </a>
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
      {live && (
        <Button
          size="sm"
          variant="secondary"
          disabled={busy}
          onClick={() =>
            void run(async () => {
              await session.invoke('disconnect_gateway');
              setLive(null);
              return session.invoke<CoreChips>('status');
            })
          }
        >
          Disconnect
        </Button>
      )}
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
      {data?.invite && (
        <SampleInvite
          onDismiss={() => {
            setData({ ...data, invite: false });
            void session.invoke('dismiss_invite').catch(() => undefined);
          }}
        />
      )}
    </header>
  );
}

/** The Mac app's invitation over the sample workspace (owner decision 25 Nov 2026), in
 * its words: what the user is looking at, and the way to their own data. Closing it
 * dismisses it for good; it goes by itself once the user's own data is there.
 * [AC-C-13] */
function SampleInvite({ onDismiss }: { onDismiss: () => void }): React.ReactElement {
  return (
    <aside
      aria-label="Sample workspace"
      style={{
        position: 'fixed',
        left: '50%',
        bottom: 16,
        transform: 'translateX(-50%)',
        width: 'min(760px, calc(100vw - 32px))',
        display: 'flex',
        alignItems: 'center',
        gap: 12,
        padding: '8px 8px 8px 14px',
        borderRadius: 10,
        border: '1px solid var(--border-strong, #3a3d44)',
        background: 'var(--surface-raised, #111216)',
        boxShadow: '0 8px 24px rgba(0,0,0,0.45)',
        whiteSpace: 'normal',
        fontSize: 13,
        zIndex: 1200,
      }}
    >
      <span style={{ flex: 1 }}>Exploring the sample workspace. Connect your own data server or import JSON to see your data.</span>
      <a
        href={YOUR_DATA_HREF}
        style={{ padding: '6px 12px', borderRadius: 6, fontWeight: 600, textDecoration: 'none', color: 'var(--ink-950, #050506)', background: 'var(--info, #5b8def)' }}
      >
        Connect your data
      </a>
      <button
        type="button"
        aria-label="Dismiss"
        title="Hides this invitation. The data chip still names the sample workspace."
        onClick={onDismiss}
        style={{ width: 32, height: 32, border: 0, borderRadius: 6, background: 'transparent', color: 'inherit', fontSize: 18, cursor: 'pointer' }}
      >
        ×
      </button>
    </aside>
  );
}
