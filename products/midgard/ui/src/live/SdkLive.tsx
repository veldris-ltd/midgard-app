import * as React from 'react';
import { Input, Table, Tag, Terminal } from '@midgard/design-system';
import { LiveHead, ReadState } from '@midgard/ui-shared';
import type { ServerCall } from '@midgard/sdk';
import { SNIPPETS, type Lang } from '../app/snippets';
import { LivePage, Note, useServerRead } from './LivePage';
import { area } from './facts';

const ACCESS: Record<ServerCall['access'], string> = {
  anyone: 'Anyone',
  'signed-in': 'Signed-in user',
  administrator: 'Administrator, by passkey',
};

/* SDK & APIs: the calls this server answers, from the table it routes by. [DD-6]
 * [AC-M-4] */
export function SdkLive() {
  const state = useServerRead('server');
  const [text, setText] = React.useState('');
  const [lang, setLang] = React.useState<Lang>('ts');
  const calls = state.data?.calls ?? [];
  const want = text.trim().toLowerCase();
  const rows = calls
    .filter((c) => `${c.method} ${c.path} ${ACCESS[c.access] ?? c.access}`.toLowerCase().includes(want))
    .sort((a, b) => area(a).localeCompare(area(b)) || a.path.localeCompare(b.path) || a.method.localeCompare(b.method));

  return (
    <LivePage active="sdk" context="ENCLOSURE / SDK & APIs">
      <LiveHead title="SDK & APIs" state={state} />
      <Note>The calls this server answers now. Policy also decides whether a signed-in user may make one, and each of theirs is recorded in the audit ledger.</Note>
      <Input
        size="sm"
        value={text}
        onChange={(e) => setText(e.target.value)}
        placeholder="Find a call…"
        aria-label="Find a call"
        style={{ width: 'min(320px, 100%)' }}
      />
      <div style={{ overflowX: 'auto' }}>
        <Table<ServerCall>
          compact
          columns={[
            { header: 'Area', cell: area, width: 140 },
            { header: 'Method', key: 'method', mono: true, width: 80 },
            { header: 'Path', key: 'path', mono: true },
            { header: 'Who may call it', cell: (c) => ACCESS[c.access] ?? c.access, width: 200 },
          ]}
          rows={rows}
          style={{ minWidth: 720 }}
        />
        <ReadState state={state} count={rows.length} what="the calls" empty={want ? 'No call matches.' : 'The server listed no calls.'} />
      </div>
      <h2 style={{ fontSize: 'var(--fs-h4)', margin: 0 }}>Example</h2>
      <Note>How a program signs in and reads objects. The SDKs are in the Midgard repository, under <code>sdk/</code>.</Note>
      <div style={{ display: 'flex', gap: 8 }}>
        {(['ts', 'http'] as Lang[]).map((k) => (
          <Tag key={k} active={lang === k} onClick={() => setLang(k)}>{k === 'ts' ? 'TypeScript' : 'HTTP'}</Tag>
        ))}
      </div>
      <Terminal title={lang === 'ts' ? 'TYPESCRIPT' : 'HTTP'} lines={SNIPPETS[lang]} />
    </LivePage>
  );
}
