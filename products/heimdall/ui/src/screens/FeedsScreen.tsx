import * as React from 'react';
import {
  Badge,
  Card,
  Icon,
  ProvenanceTag,
  SectionLabel,
  StatBlock,
  StatusPill,
  Table,
} from '@midgard/design-system';
import { ReadState, useAsync, useRefresh } from '@midgard/ui-shared';
import type { HeimdallGateway, HeimdallListedFeed } from '@midgard/sdk';
import { CONNECTED } from '../app/connected';
import { ConsolePage } from '../app/ConsolePage';

const REFRESH_MS = 15_000;

export function FeedsScreen() {
  const state = useAsync<HeimdallListedFeed[], HeimdallGateway>((c) => c.listFeeds(), []);
  useRefresh(state.reload, CONNECTED ? REFRESH_MS : null);
  const rows: HeimdallListedFeed[] = state.data ?? [];
  // By name: the list is read again while it is open.
  const [sel, setSel] = React.useState<string | null>(null);
  const idx = Math.max(0, rows.findIndex((r) => r.name === sel));
  const f = rows[idx];
  const out = rows.filter((r) => r.status === 'danger').length;
  const facts: [string, string][] = f
    ? ([
        ['Kind', f.kind],
        ['Entities', f.entities === undefined ? undefined : `${f.entities} you may see`],
        ['Rate', f.rate],
        ['Latency', f.latency],
        ['Fusion weight', f.weight],
      ] as [string, string | undefined][]).filter((r): r is [string, string] => r[1] !== undefined)
    : [];

  const aside = f ? (
    <>
      <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
        <Icon name="radio-tower" size={17} color={f.status === 'danger' ? 'var(--danger)' : 'var(--accent)'} />
        <h2 style={{ fontFamily: 'var(--font-mono)', fontWeight: 600, fontSize: 15, flex: 1 }}>{f.name}</h2>
        <StatusPill status={f.status} pulse={f.status === 'online'} label={f.statusLabel} />
      </div>
      {f.scheme === 'none' ? (
        // A user's own feed (Windows client): not signed, so never fused into signed tracks.
        // The host gives it the scheme `none`, which is not one of the contract's schemes. [FR-H-3]
        <Card size="sm" style={{ borderColor: f.status === 'danger' ? 'var(--danger)' : 'var(--warn)' }}>
          <div style={{ fontFamily: 'var(--font-mono)', fontSize: 9, letterSpacing: '0.12em', color: 'var(--warn)', marginBottom: 6 }}>UNVERIFIED · NOT FUSED</div>
          <p style={{ margin: 0, fontSize: 'var(--fs-xs)', color: 'var(--text-body)', lineHeight: 1.55 }}>
            Not signed by a certified mesh identity: its observations show as their own layer on the picture, never fused into signed tracks.
          </p>
        </Card>
      ) : f.status === 'danger' ? (
        <Card size="sm" style={{ borderColor: 'var(--danger)' }}>
          <div style={{ fontFamily: 'var(--font-mono)', fontSize: 9, letterSpacing: '0.12em', color: 'var(--danger)', marginBottom: 6 }}>EXCLUDED FROM FUSION</div>
          <p style={{ margin: 0, fontSize: 'var(--fs-xs)', color: 'var(--text-body)', lineHeight: 1.55 }}>Its signature check failed, so the picture runs without it. Nothing unauthenticated reaches fusion.</p>
        </Card>
      ) : (
        <Card size="sm">
          <p style={{ margin: 0, fontSize: 'var(--fs-xs)', color: 'var(--text-body)', lineHeight: 1.55 }}>
            {CONNECTED
              ? 'The enclosure checks each observation’s signature against this feed’s registered key before it can change the picture.'
              : 'Its signature checked, so it is in the picture.'}
          </p>
        </Card>
      )}
      <div>
        {facts.map(([k, v]) => (
          <div key={k} style={{ display: 'flex', gap: 10, padding: '7px 0', borderBottom: '1px solid var(--divider)', fontFamily: 'var(--font-mono)', fontSize: 'var(--fs-xs)' }}>
            <span style={{ color: 'var(--text-faint)', width: 110, flex: 'none' }}>{k.toUpperCase()}</span>
            <span style={{ color: 'var(--grey-100)', overflowWrap: 'anywhere' }}>{v}</span>
          </div>
        ))}
      </div>
      <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap', marginTop: 'auto' }}>
        <ProvenanceTag id="FR-H-1" title="Fuse multiple live feeds into one common picture" />
        <ProvenanceTag id="FR-H-3" title="Authenticate feed sources with PQ signatures; reject unverified feeds" />
      </div>
    </>
  ) : null;

  return (
    <ConsolePage
      active="feeds"
      context="PICTURE / FEED MANAGER"
      aside={aside}
    >
      <div style={{ display: 'flex', alignItems: 'flex-end', gap: 24, flexWrap: 'wrap' }}>
        <div>
          <SectionLabel number={1}>FEEDS</SectionLabel>
          <h1 style={{ fontSize: 'var(--fs-h3)', marginTop: 6 }}>Feed manager</h1>
        </div>
        <div style={{ flex: 1 }} />
        <StatBlock value={state.data ? String(rows.length) : '—'} label="FEEDS" size="sm" />
        {out > 0 && <StatBlock value={String(out)} label="EXCLUDED" size="sm" accent />}
      </div>
      <div style={{ overflowX: 'auto' }}>
        <Table<HeimdallListedFeed>
          columns={[
            { header: 'Feed', cell: (r) => <span style={{ display: 'flex', alignItems: 'center', gap: 9 }}><Icon name="radio-tower" size={14} color={r.status === 'danger' ? 'var(--danger)' : 'var(--accent)'} />{r.name}</span> },
            { header: 'Kind', key: 'kind', width: 140 },
            // A column only for what the server says of at least one feed. [AC-M-4]
            ...(rows.some((r) => r.entities !== undefined) ? [{ header: 'Entities', key: 'entities' as const, mono: true, width: 80 }] : []),
            ...(rows.some((r) => r.rate) ? [{ header: 'Rate', key: 'rate' as const, mono: true, width: 80 }] : []),
            ...(rows.some((r) => r.latency) ? [{ header: 'Latency', key: 'latency' as const, mono: true, width: 80 }] : []),
            ...(rows.some((r) => r.weight) ? [{ header: 'Weight', key: 'weight' as const, mono: true, width: 80 }] : []),
            { header: 'Signature', cell: (r) => <Badge tone={r.auth ? 'secure' : 'danger'}>{r.auth ? `${r.scheme ?? 'CHECKED'} ✓` : r.scheme === 'none' ? 'UNVERIFIED' : 'FAILED'}</Badge>, width: 120 },
            { header: 'State', cell: (r) => <StatusPill status={r.status} pulse={r.status === 'online'} label={r.statusLabel} />, width: 130 },
          ]}
          rows={rows}
          selectedIndex={rows.length ? idx : -1}
          onRowClick={(i) => setSel(rows[i]?.name ?? null)}
          style={{ minWidth: 760 }}
        />
        <ReadState state={state} count={rows.length} what="the feeds" empty="No feed is behind anything you may see. A feed appears here once a signed observation from it is in the picture." />
      </div>
    </ConsolePage>
  );
}
