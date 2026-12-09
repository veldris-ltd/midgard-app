/* Your Data, as the Mac app's YourDataView (clients/shells/apple/Sources/MidgardKit/
 * UserData/YourDataView.swift), in its words: the signed sample data, the enclosure
 * gateway, importing the user's own files (checked, sealed and audited by the core, all
 * or nothing) and removing them, and feeds for Heimdall's picture. Every step is one of
 * the host's commands; files are read here and handed over by name and text only.
 * [FR-C-5] [FR-H-1] [DD-1] [RF-CL-5] */

import * as React from 'react';
import { Button, Card } from '@midgard/design-system';
import type { CoreInvoke } from '@midgard/sdk/core';

interface Live {
  host: string;
  transport: string;
  subject: string;
  clearance: string;
  compartments: string[];
  purpose: string;
}

interface Feed {
  id: string;
  name: string;
  url: string;
  interval: number;
  observations: number;
  error: string | null;
  lastFetch: number | null;
}

interface UserDataView {
  ontologyName: string | null;
  files: { name: string; kind: 'records' | 'observations'; objects: number; links: number; observations: number }[];
  objects: number;
  links: number;
  unreadable: number;
  feeds: Feed[];
}

/** The largest file read, as the core's limit. */
const MAX_FILE = 16 * 1024 * 1024;

const faint: React.CSSProperties = { margin: 0, fontSize: 13, color: 'var(--text-muted, #a0a4ab)' };
const heading: React.CSSProperties = { margin: '8px 0 0', fontSize: 11, letterSpacing: '0.14em', color: 'var(--text-faint, #6b6f76)' };
const input: React.CSSProperties = {
  width: '100%',
  boxSizing: 'border-box',
  padding: '8px 10px',
  borderRadius: 6,
  border: '1px solid var(--border-strong, #3a3d44)',
  background: 'var(--surface-raised, #111216)',
  color: 'inherit',
  font: 'inherit',
  fontSize: 14,
};

function Pill({ tone, children }: { tone: 'secure' | 'info' | 'warn' | 'off'; children: React.ReactNode }) {
  const bg = { secure: 'var(--secure, #3ecf8e)', info: 'var(--info, #5b8def)', warn: 'var(--warn, #f0a824)', off: 'var(--border-strong, #3a3d44)' }[tone];
  return (
    <span style={{ padding: '2px 8px', borderRadius: 4, fontSize: 11, fontWeight: 700, letterSpacing: '0.06em', color: tone === 'off' ? 'inherit' : 'var(--ink-950, #050506)', background: bg }}>
      {children}
    </span>
  );
}

function Labelled({ label, children }: { label: string; children: React.ReactElement }) {
  const id = React.useId();
  return (
    <label htmlFor={id} style={{ display: 'grid', gap: 4, fontSize: 13 }}>
      {label}
      {React.cloneElement(children, { id })}
    </label>
  );
}

function message(e: unknown): string {
  return String((e as { message?: string })?.message ?? e);
}

export function YourData({ invoke, onBack }: { invoke: CoreInvoke; onBack: () => void }): React.ReactElement {
  const [view, setView] = React.useState<UserDataView | null>(null);
  const [gateway, setGateway] = React.useState<{ live: Live | null; address: string; username: string } | null>(null);
  const [notice, setNotice] = React.useState<string | null>(null);
  const [problem, setProblem] = React.useState<string | null>(null);
  const [busy, setBusy] = React.useState<string | null>(null);
  const [confirmRemove, setConfirmRemove] = React.useState(false);
  const [address, setAddress] = React.useState('');
  const [username, setUsername] = React.useState('');
  const [password, setPassword] = React.useState('');
  const [code, setCode] = React.useState('');
  const [feedName, setFeedName] = React.useState('');
  const [feedUrl, setFeedUrl] = React.useState('');
  const [feedInterval, setFeedInterval] = React.useState(60);
  const fileInput = React.useRef<HTMLInputElement>(null);

  const load = React.useCallback(async () => {
    try {
      setView(await invoke<UserDataView>('user_data'));
      const g = await invoke<{ live: Live | null; address: string; username: string }>('gateway_status');
      setGateway(g);
      setAddress((a) => a || g.address);
      setUsername((u) => u || g.username);
    } catch (e) {
      setProblem(message(e));
    }
  }, [invoke]);
  React.useEffect(() => {
    void load();
  }, [load]);

  const step = async (name: string, run: () => Promise<string | null | void>) => {
    setBusy(name);
    setProblem(null);
    setNotice(null);
    try {
      const n = await run();
      if (typeof n === 'string') setNotice(n);
    } catch (e) {
      setProblem(message(e));
    }
    setBusy(null);
    await load();
  };

  const importFiles = (list: FileList | null) =>
    step('import', async () => {
      if (!list || list.length === 0) return;
      const files: { name: string; text: string }[] = [];
      for (const f of Array.from(list)) {
        if (f.size > MAX_FILE) throw new Error(`Import refused: ${f.name}: larger than 16 MiB; split it into several files`);
        files.push({ name: f.name, text: await f.text() });
      }
      return invoke<string>('import_data', { files });
    });

  const live = gateway?.live ?? null;
  const ready = address.trim() !== '' && username.trim() !== '' && password !== '';

  return (
    <section aria-label="Your data" style={{ display: 'grid', gap: 12, width: 'min(720px, 100%)' }}>
      <div style={{ display: 'flex', alignItems: 'center', gap: 12 }}>
        <h1 style={{ margin: 0, fontSize: 22, flex: 1 }}>Your data</h1>
        <Button variant="ghost" onClick={onBack}>
          Back
        </Button>
      </div>
      <p style={faint}>
        Import your own JSON files, connect to an enclosure gateway, or add feeds to Heimdall&apos;s picture, as the guides
        describe.
      </p>
      {notice && <p role="status" style={{ margin: 0, color: 'var(--secure, #3ecf8e)' }}>{notice}</p>}
      {problem && <p role="alert" style={{ margin: 0, color: 'var(--danger, #e5484d)' }}>{problem}</p>}

      <h2 style={heading}>SAMPLE DATA</h2>
      <Card size="sm">
        <div style={{ display: 'flex', gap: 8, marginBottom: 8 }}>
          <Pill tone="secure">SIGNED SAMPLE DATA</Pill>
          <Pill tone="info">SAMPLE WORKSPACE · NOT LIVE</Pill>
        </div>
        <p style={faint}>Built-in sample data for exploring every console, signed and included with the app. Always present; never live.</p>
      </Card>

      <h2 style={heading}>ENCLOSURE GATEWAY</h2>
      <Card size="sm">
        <div style={{ marginBottom: 8 }}>
          {live ? <Pill tone="secure">LIVE · {live.host}</Pill> : <Pill tone="off">NOT CONNECTED</Pill>}
        </div>
        {live ? (
          <div style={{ display: 'grid', gap: 8 }}>
            <p style={faint}>
              Signed in to {live.host} as {live.subject} · clearance {live.clearance}
              {live.compartments.length ? ` // ${live.compartments.join(', ')}` : ''} · purpose {live.purpose}. Midgard&apos;s screens
              read this gateway; Admin&apos;s are not served by it and say so.
            </p>
            <div>
              <Button variant="secondary" disabled={busy !== null} onClick={() => void step('disconnect', () => invoke('disconnect_gateway'))}>
                Disconnect
              </Button>
            </div>
          </div>
        ) : (
          <form
            style={{ display: 'grid', gap: 8 }}
            onSubmit={(e) => {
              e.preventDefault();
              if (!ready || busy) return;
              const pw = password;
              const otp = code.trim();
              setPassword('');
              setCode('');
              void step('connect', async () => {
                await invoke('connect_gateway', { address: address.trim(), username: username.trim(), password: pw, code: otp || null });
              });
            }}
          >
            <p style={faint}>
              An address (https://, or http:// on this device only), and the username and password an administrator enrolled with
              mg-admin user add. The token stays in memory; the password is not kept.
            </p>
            <Labelled label="Address">
              <input style={input} value={address} placeholder="https://midgard.example.org" spellCheck={false} onChange={(e) => setAddress(e.target.value)} />
            </Labelled>
            <Labelled label="Username">
              <input style={input} value={username} spellCheck={false} autoComplete="username" onChange={(e) => setUsername(e.target.value)} />
            </Labelled>
            <Labelled label="Password">
              <input style={input} type="password" value={password} autoComplete="current-password" onChange={(e) => setPassword(e.target.value)} />
            </Labelled>
            <Labelled label="Authenticator code (if your account has one)">
              <input style={input} value={code} placeholder="123456" autoComplete="one-time-code" onChange={(e) => setCode(e.target.value)} />
            </Labelled>
            <div>
              <Button type="submit" disabled={!ready || busy !== null} title={ready ? undefined : 'Give the address, username and password'}>
                {busy === 'connect' ? 'Connecting…' : 'Connect'}
              </Button>
            </div>
          </form>
        )}
      </Card>

      <h2 style={heading}>IMPORTED FILES</h2>
      <Card size="sm">
        {view && view.files.length > 0 ? (
          <div style={{ display: 'grid', gap: 6 }}>
            <div>
              <Pill tone="info">IMPORTED · NOT LIVE</Pill>
            </div>
            {view.ontologyName && <p style={faint}>Ontology: {view.ontologyName}</p>}
            <ul style={{ margin: 0, paddingLeft: 18, fontSize: 13 }}>
              {view.files.map((f) => (
                <li key={f.name}>
                  {f.name} ·{' '}
                  {f.kind === 'observations' ? `${f.observations} observation(s)` : `${f.objects} object(s), ${f.links} link(s)`}
                </li>
              ))}
            </ul>
            {view.unreadable > 0 && <p style={faint}>{view.unreadable} object(s) lack the purpose &quot;operations&quot;: nobody can read them.</p>}
          </div>
        ) : (
          <p style={faint}>
            Nothing imported. Pick your ontology.json and one or more JSON Lines data files (.jsonl or .json), or Heimdall observation
            files, as &quot;Import your own data&quot; describes. All or nothing: the first bad line refuses the import and is named.
          </p>
        )}
        <input
          ref={fileInput}
          type="file"
          multiple
          accept=".json,.jsonl,.txt,.tsv,application/json,text/plain,text/tab-separated-values"
          style={{ display: 'none' }}
          aria-hidden="true"
          tabIndex={-1}
          onChange={(e) => {
            void importFiles(e.target.files);
            e.target.value = '';
          }}
        />
        <div style={{ display: 'flex', gap: 8, marginTop: 10, flexWrap: 'wrap' }}>
          <Button disabled={busy !== null} onClick={() => fileInput.current?.click()}>
            {busy === 'import' ? 'Importing…' : 'Import files…'}
          </Button>
          {view && view.files.length > 0 && !confirmRemove && (
            <Button variant="secondary" disabled={busy !== null} onClick={() => setConfirmRemove(true)}>
              Remove imported data
            </Button>
          )}
        </div>
        {confirmRemove && (
          <div role="alertdialog" aria-label="Remove the imported data?" style={{ marginTop: 10, display: 'grid', gap: 8 }}>
            <strong>Remove the imported data?</strong>
            <p style={faint}>Its objects, links and observation layers leave every screen. The sample data stays.</p>
            <div style={{ display: 'flex', gap: 8 }}>
              <Button
                onClick={() => {
                  setConfirmRemove(false);
                  void step('remove', () => invoke<string>('remove_imported_data'));
                }}
              >
                Remove imported data
              </Button>
              <Button variant="ghost" onClick={() => setConfirmRemove(false)}>
                Cancel
              </Button>
            </div>
          </div>
        )}
      </Card>

      <h2 style={heading}>FEEDS</h2>
      <Card size="sm">
        <p style={faint}>
          An https:// address serving Heimdall observations (JSON, or JSON Lines), read while Heimdall&apos;s picture is open. Not
          signed by a certified mesh identity, so shown as UNVERIFIED FEED and never fused into signed tracks.
        </p>
        <ul style={{ listStyle: 'none', margin: '10px 0', padding: 0, display: 'grid', gap: 8 }}>
          {view?.feeds.map((f) => (
            <li key={f.id} style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
              <strong>{f.name}</strong>
              <Pill tone="warn">UNVERIFIED FEED</Pill>
              <span style={{ ...faint, flex: 1 }}>
                {(() => {
                  try {
                    return new URL(f.url).host;
                  } catch {
                    return f.url;
                  }
                })()}{' '}
                · every {f.interval} s ·{' '}
                {f.error ? f.error : f.lastFetch ? `${f.observations} observation(s)` : 'not read yet (read while Heimdall’s picture is open)'}
              </span>
              <Button size="sm" variant="ghost" disabled={busy !== null} onClick={() => void step('feed', () => invoke('remove_feed', { id: f.id }))}>
                Remove
              </Button>
            </li>
          ))}
        </ul>
        <form
          style={{ display: 'grid', gap: 8 }}
          onSubmit={(e) => {
            e.preventDefault();
            void step('feed', async () => {
              await invoke('save_feed', { id: null, name: feedName, url: feedUrl, interval: feedInterval });
              setFeedName('');
              setFeedUrl('');
            });
          }}
        >
          <Labelled label="Name">
            <input style={input} value={feedName} placeholder="Grid observations" onChange={(e) => setFeedName(e.target.value)} />
          </Labelled>
          <Labelled label="Address">
            <input style={input} value={feedUrl} placeholder="https://feeds.example.org/observations" spellCheck={false} onChange={(e) => setFeedUrl(e.target.value)} />
          </Labelled>
          <Labelled label={`Every ${feedInterval} s`}>
            <input type="range" min={30} max={3600} step={30} value={feedInterval} onChange={(e) => setFeedInterval(Number(e.target.value))} />
          </Labelled>
          <div>
            <Button type="submit" disabled={busy !== null || feedName.trim() === '' || feedUrl.trim() === ''} title="Give a name and an address">
              Add feed
            </Button>
          </div>
        </form>
      </Card>
    </section>
  );
}
