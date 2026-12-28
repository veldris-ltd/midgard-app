/* "Set up a server on this computer": can this computer run it, then getting Midgard's
 * own Linux (docs/plans/2026-12-23-desktop-server-design.md, sections 3 and 4). The host
 * looks and judges (src-tauri/src/server_check.rs, server_plan.rs), downloads and
 * verifies (server_image.rs); this page shows its words. Nothing is installed here.
 * [RC-33] [RF-CL-5] */

import * as React from 'react';
import { Button, Card } from '@midgard/design-system';
import type { CoreInvoke } from '@midgard/sdk/core';

type LineState = 'ok' | 'setup' | 'fix' | 'advise' | 'short' | 'unknown';
type Line = { id: string; title: string; state: LineState; found: string; detail: string };

export interface ServerCheck {
  verdict: 'ready' | 'fix' | 'short';
  lines: Line[];
  aiModel: boolean;
  aiDetail: string;
}

/** Each verdict in a word, in the text's own colour, with a dot in the status colour: it
 *  never rests on colour, nor on small text in one. */
const STATE: Record<LineState, { word: string; colour: string }> = {
  ok: { word: 'OK', colour: 'var(--secure)' },
  setup: { word: 'Setup does this', colour: 'var(--info)' },
  fix: { word: 'Needs you', colour: 'var(--warn)' },
  advise: { word: 'Recommended', colour: 'var(--warn)' },
  short: { word: 'Not enough', colour: 'var(--danger)' },
  unknown: { word: 'Not known', colour: 'var(--text-muted)' },
};

const faint: React.CSSProperties = { margin: 0, fontSize: 13, color: 'var(--text-muted)' };
const section: React.CSSProperties = { display: 'grid', gap: 12, width: 'min(620px, 100%)' };
const subtitle: React.CSSProperties = { margin: '4px 0 0', fontSize: 16 };
const title: React.CSSProperties = { margin: 0, fontSize: 22, outline: 'none' };

function message(e: unknown): string {
  return String((e as { message?: string })?.message ?? e);
}

function Lines({ lines }: { lines: Line[] }): React.ReactElement {
  return (
    <Card size="sm">
      <ul style={{ listStyle: 'none', margin: 0, padding: 0, display: 'grid', gap: 12 }}>
        {lines.map((l) => (
          <li key={l.id} style={{ display: 'flex', flexWrap: 'wrap', gap: '2px 12px' }}>
            <span style={{ flex: '1 1 260px' }}>
              <strong>{l.title}</strong> · {l.found}
            </span>
            <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6, fontSize: 13 }}>
              <span
                aria-hidden="true"
                style={{ width: 8, height: 8, borderRadius: '50%', background: STATE[l.state].colour }}
              />
              {STATE[l.state].word}
            </span>
            <span style={{ ...faint, flexBasis: '100%', overflowWrap: 'anywhere' }}>{l.detail}</span>
          </li>
        ))}
      </ul>
    </Card>
  );
}

function headline(c: ServerCheck): string {
  if (c.verdict === 'short') return 'This computer cannot run a Midgard server.';
  if (c.verdict === 'fix') return 'This computer can run a Midgard server once you have put something right.';
  if (c.lines.some((l) => l.state === 'unknown'))
    return 'Nothing found stands in the way, but not everything could be checked.';
  return 'This computer can run a Midgard server.';
}

type ImagePhase =
  | { phase: 'idle' | 'verifying' }
  | { phase: 'downloading'; done: number; total: number | null }
  | { phase: 'ready'; version: string; bytes: number }
  | { phase: 'failed'; message: string };

const megabytes = (n: number) => Math.round(n / 1e6);

interface ServerPlan {
  drive: string | null;
  lines: Line[];
}

/** The Prepare step, as far as it goes today: what setup will do, this computer's
 *  settings, and the download with its verdict. */
function Prepare({
  invoke,
  addsWsl,
  onBack,
}: {
  invoke: CoreInvoke;
  /** Setup has to install or update WSL first. */
  addsWsl: boolean;
  onBack: () => void;
}): React.ReactElement {
  const [plan, setPlan] = React.useState<ServerPlan | null>(null);
  const [unread, setUnread] = React.useState<string | null>(null);
  const [image, setImage] = React.useState<ImagePhase>({ phase: 'idle' });
  const [problem, setProblem] = React.useState<string | null>(null);
  const heading = React.useRef<HTMLHeadingElement>(null);
  const busy = image.phase === 'downloading' || image.phase === 'verifying';

  const look = React.useCallback(
    () =>
      invoke<ImagePhase | null>('server_image').then(
        (p) => p && setImage(p),
        (e) => setProblem(message(e)),
      ),
    [invoke],
  );
  const settings = React.useCallback(() => {
    setUnread(null);
    invoke<ServerPlan | null>('server_plan').then(setPlan, (e) => {
      setPlan(null);
      setUnread(message(e));
    });
  }, [invoke]);
  React.useEffect(() => {
    heading.current?.focus();
    void look();
    settings();
  }, [look, settings]);
  React.useEffect(() => {
    if (!busy) return undefined;
    const timer = setInterval(() => void look(), 500);
    return () => clearInterval(timer);
  }, [busy, look]);

  // A button that goes away takes the keyboard's place with it: put it back at the top.
  React.useEffect(() => {
    if (document.activeElement === document.body) heading.current?.focus();
  }, [image.phase]);

  const ask = (command: string) => {
    setProblem(null);
    invoke(command).then(look, (e) => setProblem(message(e)));
  };

  // Said once per stage: a screen reader is not read every percent.
  const said = {
    idle: '',
    downloading: 'Downloading…',
    verifying: 'Checking the signature…',
    ready: 'Downloaded, and signed by Veldris.',
    failed: '',
  }[image.phase];

  return (
    <section aria-labelledby="mg-prepare-title" style={section}>
      <h1 id="mg-prepare-title" ref={heading} tabIndex={-1} style={title}>
        Prepare this computer
      </h1>
      <h2 style={subtitle}>What setup will do</h2>
      <ul style={{ margin: 0, paddingLeft: 20, display: 'grid', gap: 6, fontSize: 14 }}>
        {addsWsl && (
          <li>
            Install or update Windows Subsystem for Linux, from Microsoft. Windows asks an administrator once, and may
            need a restart.
          </li>
        )}
        <li>
          Add a Linux of Midgard&apos;s own{plan?.drive ? `, on drive ${plan.drive}` : ''}, with the server inside it.
          Keep 40 GB free for it, or 60 GB with the AI model. Your other Linux distributions are left alone.
        </li>
        <li>Open Midgard&apos;s installer, where you choose the products, people and security settings.</li>
      </ul>
      <p style={faint}>
        To remove the server later, use Remove in this app before you uninstall the app. Uninstalling the app alone
        leaves the server&apos;s Linux behind.
      </p>
      <h2 style={subtitle}>This computer&apos;s settings</h2>
      {plan && <Lines lines={plan.lines} />}
      {unread && (
        <p role="alert" style={{ margin: 0 }}>
          The settings could not be read: {unread}
        </p>
      )}
      <div>
        <Button variant="secondary" onClick={settings}>
          Check again
        </Button>
      </div>
      <h2 style={subtitle}>Midgard&apos;s Linux</h2>
      <p style={faint}>
        Midgard runs in a small Linux of its own. This downloads it from Veldris&apos;s release on GitHub (about 160 MB)
        and checks Veldris&apos;s signature. It is kept with this app&apos;s data, and nothing is installed yet.
      </p>
      <p role="status" style={{ margin: 0 }}>
        {said}
      </p>
      {image.phase === 'downloading' && (
        <div style={{ display: 'grid', gap: 6 }}>
          <progress
            aria-label="Download"
            style={{ width: '100%', accentColor: 'var(--info)' }}
            {...(image.total ? { value: image.done, max: image.total } : {})}
          />
          <span style={faint}>
            {megabytes(image.done)} MB{image.total ? ` of ${megabytes(image.total)} MB` : ''}
          </span>
        </div>
      )}
      {image.phase === 'ready' && (
        <p style={faint}>
          Release {image.version}, {megabytes(image.bytes)} MB. This version of the app goes no further: installing the
          server comes next.
        </p>
      )}
      {(problem ?? (image.phase === 'failed' ? image.message : null)) && (
        <p role="alert" style={{ margin: 0 }}>
          {problem ?? (image.phase === 'failed' ? image.message : null)}
        </p>
      )}
      <div style={{ display: 'flex', flexWrap: 'wrap', gap: 8 }}>
        {(image.phase === 'idle' || image.phase === 'failed') && (
          <Button onClick={() => ask('server_image_fetch')}>{image.phase === 'failed' ? 'Try again' : 'Download'}</Button>
        )}
        {image.phase === 'downloading' && (
          <Button variant="secondary" onClick={() => ask('server_image_cancel')}>
            Cancel
          </Button>
        )}
        <Button variant="ghost" onClick={onBack}>
          Back
        </Button>
      </div>
    </section>
  );
}

export function ServerSetup({ invoke, onBack }: { invoke: CoreInvoke; onBack: () => void }): React.ReactElement {
  const [check, setCheck] = React.useState<ServerCheck | null>(null);
  const [busy, setBusy] = React.useState(true);
  const [preparing, setPreparing] = React.useState(false);
  const [problem, setProblem] = React.useState<string | null>(null);
  const heading = React.useRef<HTMLHeadingElement>(null);

  const look = React.useCallback(() => {
    setBusy(true);
    setProblem(null);
    invoke<ServerCheck | null>('server_check')
      .then(
        (c) => setCheck(c),
        (e) => {
          setCheck(null);
          setProblem(message(e));
        },
      )
      .finally(() => setBusy(false));
  }, [invoke]);
  React.useEffect(() => {
    look();
  }, [look]);
  // On arriving, and on coming back from the next step.
  React.useEffect(() => {
    if (!preparing) heading.current?.focus();
  }, [preparing]);

  if (preparing) {
    const addsWsl = check?.lines.some((l) => l.id === 'wsl' && l.state === 'setup') ?? false;
    return <Prepare invoke={invoke} addsWsl={addsWsl} onBack={() => setPreparing(false)} />;
  }
  return (
    <section aria-labelledby="mg-server-title" style={section}>
      <h1 id="mg-server-title" ref={heading} tabIndex={-1} style={title}>
        Set up a server on this computer
      </h1>
      <p style={faint}>
        A complete Midgard server, running on this computer in a Linux of its own. It works while the computer is on and
        you are signed in to Windows. If it must always be available, use a Linux server instead.
      </p>
      <h2 style={subtitle}>Can this computer run it?</h2>
      <p role="status" style={{ margin: 0 }}>
        {busy ? 'Checking…' : check ? headline(check) : ''}
      </p>
      {problem && (
        <p role="alert" style={{ margin: 0 }}>
          The check could not run: {problem}
        </p>
      )}
      {check && (
        <Lines lines={check.lines} />
      )}
      {check && check.verdict !== 'short' && <p style={faint}>{check.aiDetail}</p>}
      {check?.verdict === 'short' && (
        <p style={{ margin: 0 }}>
          You can install Midgard on a Linux server instead, then sign in to it from this app with its address.
        </p>
      )}
      <div style={{ display: 'flex', flexWrap: 'wrap', gap: 8 }}>
        {check?.verdict === 'ready' && (
          <Button disabled={busy} onClick={() => setPreparing(true)}>
            Continue
          </Button>
        )}
        <Button variant="secondary" disabled={busy} onClick={look}>
          Check again
        </Button>
        <Button variant="ghost" onClick={onBack}>
          Back to sign in
        </Button>
      </div>
    </section>
  );
}
