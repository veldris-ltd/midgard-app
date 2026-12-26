/* Midgard for Windows: the app's own page, as the Mac app starts (its EnrolView,
 * SignInView and PersonaPickerView, clients/shells/apple/Sources/MidgardKit/Views/):
 *
 * - first use: "Set up this device", saying what protects its keys;
 * - then "Sign in": to the organisation's server (address, username, password and an
 *   authenticator code if the account has one), or "Explore the sample workspace",
 *   which lists the sample personas; or, where this build offers it, "Set up a server
 *   on this computer" (ServerSetup.tsx).
 *
 * A server sign-in connects the gateway (the host makes the request; the password is
 * used for it and dropped, the token stays in the host), then unlocks this device as a
 * sample persona, as the Mac app does: the gateway serves Midgard's screens, the other
 * consoles keep the sample workspace. Locking, from any console, comes back here.
 * [FR-C-1] [FR-C-5] [FR-C-9] [RF-CL-5] */

import * as React from 'react';
import { createRoot } from 'react-dom/client';
import { ServerSetup } from './ServerSetup';
import { YourData } from './YourData';
import { Button, Card, ProductMark, initMode } from '@midgard/design-system';
import { tauriInvoke, type CoreInvoke, type CorePersona } from '@midgard/sdk/core';

import '@midgard/design-system/tokens.css';

initMode();

/** The console a sign-in opens. */
const FIRST_CONSOLE = 'midgard';
/** The sample persona a server sign-in unlocks the device as, as on the Mac. */
const SERVER_PERSONA = 'k.osei';

interface Enrolment {
  enrolled: boolean;
  keyRoot: 'tpm' | 'dpapi';
}

interface SignedIn {
  persona: CorePersona;
  restore: 'fresh' | 'restored' | 'restored-pending-dropped' | 'discarded-stale' | 'discarded-unreadable';
  kept: number;
}

interface GatewayStatus {
  live: { host: string; subject: string } | null;
  address: string;
  username: string;
}

const KEY_ROOT_WORDS: Record<Enrolment['keyRoot'], string> = {
  tpm: "this device's TPM (its security chip)",
  dpapi: 'Windows (DPAPI), in software: this device has no usable TPM',
};

/** The Mac app's notices for what a sign-in found of the saved state. */
function restoreNote(s: SignedIn): string | null {
  switch (s.restore) {
    case 'restored-pending-dropped':
      return 'Your saved state was restored, but changes queued at a higher clearance could not be kept.';
    case 'discarded-stale':
      return 'Saved data on this device was older than expected and was discarded.';
    case 'discarded-unreadable':
      return 'Saved data on this device could not be opened and was discarded.';
    default:
      return null;
  }
}

function message(e: unknown): string {
  return String((e as { message?: string })?.message ?? e);
}

function open(product: string) {
  window.location.assign(`./${product}/index.html`);
}

const page: React.CSSProperties = {
  minHeight: '100vh',
  display: 'flex',
  flexDirection: 'column',
  alignItems: 'center',
  justifyContent: 'center',
  gap: 20,
  padding: 32,
  background: 'var(--bg-page)',
  color: 'var(--text-heading, #e8eaed)',
  fontFamily: 'var(--font-sans, system-ui, sans-serif)',
};
const column: React.CSSProperties = { display: 'grid', gap: 12, width: 'min(460px, 100%)' };
const faint: React.CSSProperties = { margin: 0, fontSize: 13, color: 'var(--text-muted, #a0a4ab)' };
const field: React.CSSProperties = {
  width: '100%',
  boxSizing: 'border-box',
  padding: '9px 10px',
  borderRadius: 6,
  border: '1px solid var(--border-strong, #3a3d44)',
  background: 'var(--surface-raised, #111216)',
  color: 'inherit',
  font: 'inherit',
  fontSize: 14,
};

function Field(props: {
  label: string;
  value: string;
  onChange: (v: string) => void;
  type?: string;
  placeholder?: string;
  autoComplete?: string;
}): React.ReactElement {
  const id = React.useId();
  return (
    <label htmlFor={id} style={{ display: 'grid', gap: 4, fontSize: 13 }}>
      {props.label}
      <input
        id={id}
        style={field}
        type={props.type ?? 'text'}
        value={props.value}
        placeholder={props.placeholder}
        autoComplete={props.autoComplete ?? 'off'}
        spellCheck={false}
        onChange={(e) => props.onChange(e.target.value)}
      />
    </label>
  );
}

function SetUp({ invoke, keyRoot, done }: { invoke: CoreInvoke; keyRoot: Enrolment['keyRoot']; done: () => void }) {
  const [busy, setBusy] = React.useState(false);
  const [problem, setProblem] = React.useState<string | null>(null);
  return (
    <section aria-label="Set up this device" style={column}>
      <h1 style={{ margin: 0, fontSize: 22 }}>Set up this device</h1>
      <p style={faint}>Keys are protected by: {KEY_ROOT_WORDS[keyRoot]}.</p>
      <Button
        disabled={busy}
        onClick={() => {
          setBusy(true);
          invoke('enrol').then(done, (e) => {
            setProblem(message(e));
            setBusy(false);
          });
        }}
      >
        {busy ? 'Setting up…' : 'Set up'}
      </Button>
      {problem && <p role="alert" style={{ ...faint, color: 'var(--danger, #e5484d)' }}>{problem}</p>}
    </section>
  );
}

/** "Reset this device", behind a confirmation, as on the Mac app's lock screen: the
 *  host signs out of the gateway, reloads the sample data, and deletes this device's
 *  files and key; the app starts again at "Set up this device". [FR-C-9] */
function ResetDevice({ invoke, done }: { invoke: CoreInvoke; done: () => void }): React.ReactElement {
  const [confirming, setConfirming] = React.useState(false);
  const [busy, setBusy] = React.useState(false);
  const [problem, setProblem] = React.useState<string | null>(null);
  if (!confirming)
    return (
      <Button variant="ghost" onClick={() => setConfirming(true)}>
        Reset this device
      </Button>
    );
  return (
    <div role="alertdialog" aria-label="Reset this device?" aria-describedby="mg-reset-explanation" style={{ display: 'grid', gap: 8 }}>
      <strong>Reset this device?</strong>
      <p id="mg-reset-explanation" style={faint}>
        Deletes this device&apos;s saved data and key. Signing in again starts the sample workspace from the beginning.
      </p>
      {problem && <p role="alert" style={{ ...faint, color: 'var(--danger, #e5484d)' }}>{problem}</p>}
      <div style={{ display: 'flex', gap: 8 }}>
        <Button
          disabled={busy}
          onClick={() => {
            setBusy(true);
            invoke('reset_device').then(done, (e) => {
              setProblem(message(e));
              setBusy(false);
            });
          }}
        >
          {busy ? 'Resetting…' : 'Reset this device'}
        </Button>
        <Button variant="ghost" disabled={busy} onClick={() => setConfirming(false)} autoFocus>
          Cancel
        </Button>
      </div>
    </div>
  );
}

function SignIn({ invoke, reset }: { invoke: CoreInvoke; reset: () => void }): React.ReactElement {
  const [mode, setMode] = React.useState<'server' | 'sample' | 'set-up-server'>('server');
  const [address, setAddress] = React.useState('');
  const [username, setUsername] = React.useState('');
  const [password, setPassword] = React.useState('');
  const [code, setCode] = React.useState('');
  const [personas, setPersonas] = React.useState<CorePersona[] | null>(null);
  const [busy, setBusy] = React.useState<string | null>(null);
  const [problem, setProblem] = React.useState<string | null>(null);
  const [note, setNote] = React.useState<string | null>(null);
  const [offersServer, setOffersServer] = React.useState(false);

  React.useEffect(() => {
    invoke<GatewayStatus>('gateway_status').then((g) => {
      setAddress((a) => a || g.address);
      setUsername((u) => u || g.username);
    }, () => undefined);
    invoke<CorePersona[]>('personas').then(setPersonas, (e) => setProblem(message(e)));
    // Nothing, where this build does not offer to set a server up.
    invoke('server_check').then((c) => setOffersServer(c !== null), () => undefined);
  }, [invoke]);

  /** Unlock as `persona`; then into the first console, unless there is a note to read. */
  const unlock = async (persona: string): Promise<boolean> => {
    const s = await invoke<SignedIn>('sign_in', { persona });
    const n = restoreNote(s);
    if (n) {
      setNote(n);
      return true;
    }
    open(FIRST_CONSOLE);
    return true;
  };

  const serverSignIn = async () => {
    setBusy('server');
    setProblem(null);
    const pw = password;
    const otp = code.trim();
    // As on the Mac: the password and code leave the form as soon as they are sent.
    setPassword('');
    setCode('');
    try {
      await invoke('connect_gateway', { address: address.trim(), username: username.trim(), password: pw, code: otp || null });
    } catch (e) {
      setProblem(message(e));
      setBusy(null);
      return;
    }
    try {
      const persona = personas?.find((p) => p.id === SERVER_PERSONA)?.id ?? personas?.[0]?.id ?? SERVER_PERSONA;
      await unlock(persona);
    } catch (e) {
      await invoke('disconnect_gateway').catch(() => undefined);
      setProblem(message(e));
    }
    setBusy(null);
  };

  if (note) {
    return (
      <section style={column}>
        <p role="status" style={{ margin: 0 }}>{note}</p>
        <Button onClick={() => open(FIRST_CONSOLE)}>Continue</Button>
      </section>
    );
  }

  if (mode === 'set-up-server') return <ServerSetup invoke={invoke} onBack={() => setMode('server')} />;

  if (mode === 'sample') {
    return (
      <section aria-label="Sample personas" style={column}>
        <h1 style={{ margin: 0, fontSize: 22 }}>Sign in</h1>
        <p style={faint}>Sample personas</p>
        {personas === null && problem === null && <p style={faint}>Loading…</p>}
        {personas?.map((p) => (
          <Card key={p.id} size="sm">
            <div style={{ display: 'flex', alignItems: 'center', gap: 12 }}>
              <span style={{ flex: 1 }}>
                <strong>{p.display}</strong> · {p.role}
                <br />
                <span style={{ fontSize: 12, color: 'var(--text-muted, #a0a4ab)' }}>{p.clearanceLabel}</span>
              </span>
              <Button
                size="sm"
                disabled={busy !== null}
                onClick={() => {
                  setBusy(p.id);
                  setProblem(null);
                  unlock(p.id).catch((e) => setProblem(message(e))).finally(() => setBusy(null));
                }}
              >
                {busy === p.id ? 'Signing in…' : 'Sign in'}
              </Button>
            </div>
          </Card>
        ))}
        {problem && <p role="alert" style={{ ...faint, color: 'var(--danger, #e5484d)' }}>{problem}</p>}
        <Button variant="ghost" onClick={() => setMode('server')}>
          Back to sign in
        </Button>
        <ResetDevice invoke={invoke} done={reset} />
      </section>
    );
  }

  const ready = address.trim() !== '' && username.trim() !== '' && password !== '';
  return (
    <section aria-label="Sign in" style={column}>
      <h1 style={{ margin: 0, fontSize: 22 }}>Sign in</h1>
      <p style={faint}>Sign in to your organisation&apos;s Midgard server.</p>
      <form
        style={{ display: 'grid', gap: 10 }}
        onSubmit={(e) => {
          e.preventDefault();
          if (ready && busy === null) void serverSignIn();
        }}
      >
        <Field label="Server address" value={address} onChange={setAddress} placeholder="https://midgard.example.org" autoComplete="url" />
        <Field label="Username" value={username} onChange={setUsername} autoComplete="username" />
        <Field label="Password" value={password} onChange={setPassword} type="password" autoComplete="current-password" />
        <Field label="Authenticator code (if your account has one)" value={code} onChange={setCode} placeholder="123456" autoComplete="one-time-code" />
        {problem && (
          <p role="alert" style={{ ...faint, color: 'var(--danger, #e5484d)' }}>
            {problem}
          </p>
        )}
        <Button type="submit" disabled={!ready || busy !== null}>
          {busy === 'server' ? 'Signing in…' : 'Sign in'}
        </Button>
        <p style={{ ...faint, fontSize: 12 }}>Your password is used only to sign in to your server and is never stored.</p>
      </form>
      <div role="separator" style={{ display: 'flex', alignItems: 'center', gap: 10, ...faint }}>
        <span style={{ flex: 1, height: 1, background: 'var(--border, #2a2c31)' }} />
        or
        <span style={{ flex: 1, height: 1, background: 'var(--border, #2a2c31)' }} />
      </div>
      <Button variant="secondary" onClick={() => setMode('sample')}>
        Explore the sample workspace
      </Button>
      <p style={{ ...faint, fontSize: 12, textAlign: 'center' }}>No account needed: try every console with built-in sample data.</p>
      {offersServer && (
        <Button variant="secondary" onClick={() => setMode('set-up-server')}>
          Set up a server on this computer
        </Button>
      )}
      <ResetDevice invoke={invoke} done={reset} />
    </section>
  );
}

/** Report the user's input to the host's idle lock, at most every five seconds. */
function useIdleTouch(invoke: CoreInvoke): void {
  React.useEffect(() => {
    let last = 0;
    const on = () => {
      const now = Date.now();
      if (now - last < 5000) return;
      last = now;
      void invoke('touch').catch(() => undefined);
    };
    const events = ['pointerdown', 'keydown', 'wheel', 'pointermove'] as const;
    for (const e of events) window.addEventListener(e, on, { passive: true });
    return () => {
      for (const e of events) window.removeEventListener(e, on);
    };
  }, [invoke]);
}

function Start({ invoke }: { invoke: CoreInvoke }): React.ReactElement {
  const [enrolment, setEnrolment] = React.useState<Enrolment | null>(null);
  const [current, setCurrent] = React.useState<CorePersona | null | undefined>(undefined);
  const [problem, setProblem] = React.useState<string | null>(null);
  const [hash, setHash] = React.useState(window.location.hash);
  React.useEffect(() => {
    const on = () => setHash(window.location.hash);
    window.addEventListener('hashchange', on);
    return () => window.removeEventListener('hashchange', on);
  }, []);

  // Signed in, look again every few seconds: the idle lock may have locked the client.
  React.useEffect(() => {
    if (!current) return undefined;
    const timer = setInterval(() => {
      invoke<CorePersona | null>('persona').then((p) => p === null && setCurrent(null), () => setCurrent(null));
    }, 5000);
    return () => clearInterval(timer);
  }, [invoke, current]);
  useIdleTouch(invoke);

  const load = React.useCallback(() => {
    invoke<Enrolment>('enrolled').then(setEnrolment, (e) => setProblem(message(e)));
    invoke<CorePersona | null>('persona').then(setCurrent, () => setCurrent(null));
  }, [invoke]);
  React.useEffect(load, [load]);

  let body: React.ReactNode;
  if (problem) body = <p role="alert">{problem}</p>;
  else if (enrolment === null || current === undefined) body = <p style={faint}>Loading…</p>;
  else if (!enrolment.enrolled) body = <SetUp invoke={invoke} keyRoot={enrolment.keyRoot} done={load} />;
  else if (current && hash === '#your-data')
    body = (
      <YourData
        invoke={invoke}
        onBack={() => {
          // Back to the console it was opened from, or the first.
          if (document.referrer && !document.referrer.endsWith('/index.html#your-data')) window.history.back();
          else open(FIRST_CONSOLE);
        }}
      />
    );
  else if (current)
    body = (
      <Card size="sm" style={{ width: 'min(460px, 100%)' }}>
        <div style={{ display: 'flex', alignItems: 'center', gap: 12 }}>
          <span style={{ flex: 1 }}>
            Signed in as <strong>{current.display}</strong> · {current.clearanceLabel}
          </span>
          <Button size="sm" variant="secondary" onClick={() => (window.location.hash = '#your-data')}>
            Your data
          </Button>
          <Button size="sm" onClick={() => open(FIRST_CONSOLE)}>
            Continue
          </Button>
        </div>
      </Card>
    );
  else body = <SignIn invoke={invoke} reset={load} />;

  return (
    <main style={page}>
      <ProductMark product="midgard" size="lg" />
      {body}
    </main>
  );
}

function App(): React.ReactElement {
  let invoke: CoreInvoke;
  try {
    invoke = tauriInvoke();
  } catch (e) {
    return <main style={{ padding: 32 }}>{message(e)}</main>;
  }
  return <Start invoke={invoke} />;
}

createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);
