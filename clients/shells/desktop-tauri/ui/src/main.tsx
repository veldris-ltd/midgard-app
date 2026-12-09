/* Midgard for Windows: the app's own page. It signs a persona in through the host
 * (`sign_in`: enrolment on first use, the platform key, the persona's saved state),
 * then opens the first console; each console page carries the app bar from there.
 * Locking (from any console) brings the user back here. [FR-C-1] [FR-C-5] [FR-C-9]
 * [RF-CL-5] */

import * as React from 'react';
import { createRoot } from 'react-dom/client';
import { Button, Card, ProductMark, initMode } from '@midgard/design-system';
import { tauriInvoke, type CoreInvoke, type CorePersona } from '@midgard/sdk/core';

import '@midgard/design-system/tokens.css';

initMode();

/** The console a sign-in opens. */
const FIRST_CONSOLE = 'midgard';

interface SignedIn {
  persona: CorePersona;
  restore: 'fresh' | 'restored' | 'restored-pending-dropped' | 'discarded-stale' | 'discarded-unreadable';
  kept: number;
}

/** What a sign-in says about the persona's saved state, when there is something to say. */
function restoreNote(s: SignedIn): string | null {
  switch (s.restore) {
    case 'restored-pending-dropped':
      return 'Your saved state was restored, but changes queued at a higher clearance could not be kept.';
    case 'discarded-stale':
      return 'An older saved state was found and discarded (it was older than the last one this device kept).';
    case 'discarded-unreadable':
      return 'The saved state could not be opened and was discarded; the workspace is reloaded.';
    default:
      return null;
  }
}

function open(product: string) {
  window.location.assign(`./${product}/index.html`);
}

function SignIn({ invoke }: { invoke: CoreInvoke }): React.ReactElement {
  const [personas, setPersonas] = React.useState<CorePersona[] | null>(null);
  const [current, setCurrent] = React.useState<CorePersona | null>(null);
  const [busy, setBusy] = React.useState<string | null>(null);
  const [problem, setProblem] = React.useState<string | null>(null);
  const [note, setNote] = React.useState<string | null>(null);

  React.useEffect(() => {
    invoke<CorePersona[]>('personas').then(setPersonas, (e) => setProblem(String(e?.message ?? e)));
    invoke<CorePersona | null>('persona').then(setCurrent, () => setCurrent(null));
  }, [invoke]);

  const signIn = async (p: CorePersona) => {
    setBusy(p.id);
    setProblem(null);
    try {
      const s = await invoke<SignedIn>('sign_in', { persona: p.id });
      const n = restoreNote(s);
      if (n) {
        setNote(n);
        setBusy(null);
        setCurrent(s.persona);
        return;
      }
      open(FIRST_CONSOLE);
    } catch (e) {
      setProblem(String((e as { message?: string })?.message ?? e));
      setBusy(null);
    }
  };

  return (
    <main
      style={{
        minHeight: '100vh',
        display: 'flex',
        flexDirection: 'column',
        alignItems: 'center',
        justifyContent: 'center',
        gap: 24,
        padding: 32,
        background: 'var(--bg-page)',
        color: 'var(--text-primary, #e8eaed)',
        fontFamily: 'var(--font-sans, system-ui, sans-serif)',
      }}
    >
      <ProductMark product="midgard" size="lg" />
      <p style={{ margin: 0, maxWidth: 560, textAlign: 'center', color: 'var(--text-secondary, #a0a4ab)' }}>
        A sample workspace from the signed release, on this device. Choose who to sign in as: each persona sees
        what their clearance allows.
      </p>
      {current && (
        <Card size="sm" style={{ width: 'min(560px, 100%)' }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: 12 }}>
            <span style={{ flex: 1 }}>
              Signed in as <strong>{current.display}</strong> · {current.clearanceLabel}
            </span>
            <Button size="sm" onClick={() => open(FIRST_CONSOLE)}>
              Continue
            </Button>
          </div>
          {note && <p role="status" style={{ margin: '8px 0 0', fontSize: 13 }}>{note}</p>}
        </Card>
      )}
      {!current && (
        <section aria-label="Personas" style={{ display: 'grid', gap: 12, width: 'min(560px, 100%)' }}>
          {personas === null && problem === null && <p>Loading…</p>}
          {personas?.map((p) => (
            <Card key={p.id} size="sm">
              <div style={{ display: 'flex', alignItems: 'center', gap: 12 }}>
                <span style={{ flex: 1 }}>
                  <strong>{p.display}</strong> · {p.role}
                  <br />
                  <span style={{ fontSize: 12, color: 'var(--text-secondary, #a0a4ab)' }}>{p.clearanceLabel}</span>
                </span>
                <Button size="sm" disabled={busy !== null} onClick={() => void signIn(p)}>
                  {busy === p.id ? 'Signing in…' : 'Sign in'}
                </Button>
              </div>
            </Card>
          ))}
        </section>
      )}
      {problem && (
        <p role="alert" style={{ margin: 0, color: 'var(--accent-danger, #e5484d)' }}>
          {problem}
        </p>
      )}
      <footer style={{ fontSize: 12, color: 'var(--text-tertiary, #6b6f76)', textAlign: 'center' }}>
        Midgard for Windows · keys held by this device&apos;s TPM where it has one, otherwise by Windows (DPAPI) ·
        sample data, never live
      </footer>
    </main>
  );
}

function App(): React.ReactElement {
  let invoke: CoreInvoke;
  try {
    invoke = tauriInvoke();
  } catch (e) {
    return <main style={{ padding: 32 }}>{String((e as Error).message)}</main>;
  }
  return <SignIn invoke={invoke} />;
}

createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);
