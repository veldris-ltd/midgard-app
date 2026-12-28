/* "Set up a server on this computer", its first step: can this computer run it?
 * (docs/plans/2026-12-23-desktop-server-design.md, sections 3 and 4). The host looks and
 * judges (src-tauri/src/server_check.rs); this page shows its words. Nothing is
 * installed or changed here. [RC-33] [RF-CL-5] */

import * as React from 'react';
import { Button, Card } from '@midgard/design-system';
import type { CoreInvoke } from '@midgard/sdk/core';

type LineState = 'ok' | 'setup' | 'fix' | 'short' | 'unknown';

export interface ServerCheck {
  verdict: 'ready' | 'fix' | 'short';
  lines: { id: string; title: string; state: LineState; found: string; detail: string }[];
  aiModel: boolean;
  aiDetail: string;
}

/** Each verdict in a word, in the text's own colour, with a dot in the status colour: it
 *  never rests on colour, nor on small text in one. */
const STATE: Record<LineState, { word: string; colour: string }> = {
  ok: { word: 'OK', colour: 'var(--secure)' },
  setup: { word: 'Setup does this', colour: 'var(--info)' },
  fix: { word: 'Needs you', colour: 'var(--warn)' },
  short: { word: 'Not enough', colour: 'var(--danger)' },
  unknown: { word: 'Not known', colour: 'var(--text-muted)' },
};

const faint: React.CSSProperties = { margin: 0, fontSize: 13, color: 'var(--text-muted)' };

function headline(c: ServerCheck): string {
  if (c.verdict === 'short') return 'This computer cannot run a Midgard server.';
  if (c.verdict === 'fix') return 'This computer can run a Midgard server once you have put something right.';
  if (c.lines.some((l) => l.state === 'unknown'))
    return 'Nothing found stands in the way, but not everything could be checked.';
  return 'This computer can run a Midgard server.';
}

export function ServerSetup({ invoke, onBack }: { invoke: CoreInvoke; onBack: () => void }): React.ReactElement {
  const [check, setCheck] = React.useState<ServerCheck | null>(null);
  const [busy, setBusy] = React.useState(true);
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
          setProblem(String((e as { message?: string })?.message ?? e));
        },
      )
      .finally(() => setBusy(false));
  }, [invoke]);
  React.useEffect(() => {
    heading.current?.focus();
    look();
  }, [look]);

  return (
    <section aria-labelledby="mg-server-title" style={{ display: 'grid', gap: 12, width: 'min(620px, 100%)' }}>
      <h1 id="mg-server-title" ref={heading} tabIndex={-1} style={{ margin: 0, fontSize: 22, outline: 'none' }}>
        Set up a server on this computer
      </h1>
      <p style={faint}>
        A complete Midgard server, running on this computer in a Linux of its own. It works while the computer is on and
        you are signed in to Windows. If it must always be available, use a Linux server instead.
      </p>
      <h2 style={{ margin: '4px 0 0', fontSize: 16 }}>Can this computer run it?</h2>
      <p role="status" style={{ margin: 0 }}>
        {busy ? 'Checking…' : check ? headline(check) : ''}
      </p>
      {problem && (
        <p role="alert" style={{ margin: 0 }}>
          The check could not run: {problem}
        </p>
      )}
      {check && (
        <Card size="sm">
          <ul style={{ listStyle: 'none', margin: 0, padding: 0, display: 'grid', gap: 12 }}>
            {check.lines.map((l) => (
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
                <span style={{ ...faint, flexBasis: '100%' }}>{l.detail}</span>
              </li>
            ))}
          </ul>
        </Card>
      )}
      {check && check.verdict !== 'short' && <p style={faint}>{check.aiDetail}</p>}
      {check?.verdict === 'short' && (
        <p style={{ margin: 0 }}>
          You can install Midgard on a Linux server instead, then sign in to it from this app with its address.
        </p>
      )}
      <div style={{ display: 'flex', flexWrap: 'wrap', gap: 8 }}>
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
