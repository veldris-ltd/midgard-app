import * as React from 'react';
import { Icon, StatBlock, Table } from '@midgard/design-system';
import { Facts, LiveHead, ReadState, useSharedRead } from '@midgard/ui-shared';
import type { FleetChannel, FleetView } from '@midgard/sdk';
import { LivePage } from './LivePage';

/* Channels: the version each should run, and how many of its installations do. [FR-B-3] */
export function ChannelsLive() {
  const state = useSharedRead<FleetView>();
  const fleet = state.data;
  const rows = fleet?.channels ?? [];
  const [sel, setSel] = React.useState<string | null>(null);
  const idx = Math.max(0, rows.findIndex((c) => c.name === sel));
  const c = rows[idx];
  const on = (name: string) => (fleet?.installations ?? []).filter((i) => i.channel === name);

  return (
    <LivePage
      active="channels"
      context="BIFROST / CHANNELS"
      aside={c ? (
        <>
          <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
            <Icon name="git-branch" size={17} color="var(--accent)" />
            <h2 style={{ fontFamily: 'var(--font-mono)', fontWeight: 600, fontSize: 15 }}>{c.name}</h2>
          </div>
          <Facts rows={[['Should run', c.desired]]} />
          <h3 className="mg-label" style={{ color: 'var(--text-muted)', margin: 0 }}>INSTALLATIONS ON IT</h3>
          {on(c.name).length > 0
            ? <Facts rows={on(c.name).map((i) => [i.id, `runs ${i.version}`] as const)} />
            : <p style={{ margin: 0, fontSize: 'var(--fs-sm)', color: 'var(--text-muted)' }}>None.</p>}
        </>
      ) : null}
    >
      <LiveHead title="Release channels" state={state}>
        <StatBlock value={fleet ? String(rows.length) : '—'} label="CHANNELS" size="sm" />
      </LiveHead>
      <div style={{ overflowX: 'auto' }}>
        <Table<FleetChannel>
          columns={[
            { header: 'Channel', key: 'name', mono: true },
            { header: 'Should run', key: 'desired', mono: true, width: 160 },
            { header: 'Installations', cell: (x) => String(on(x.name).length), mono: true, width: 130 },
            { header: 'On that version', cell: (x) => String(on(x.name).filter((i) => i.version === x.desired).length), mono: true, width: 150 },
          ]}
          rows={rows}
          selectedIndex={rows.length ? idx : -1}
          onRowClick={(i) => setSel(rows[i]?.name ?? null)}
          style={{ minWidth: 560 }}
        />
        <ReadState state={state} count={rows.length} what="the channels" empty="No channel is configured on this server." />
      </div>
    </LivePage>
  );
}
