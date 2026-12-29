import * as React from 'react';
import { StatBlock, Table } from '@midgard/design-system';
import { Facts, LiveHead, ReadState } from '@midgard/ui-shared';
import type { FleetRollout } from '@midgard/sdk';
import { Absent, LivePage, Note, Pill, absent, useServerRead } from './LivePage';
import type { Said } from './facts';

const STATE: Record<string, Said> = {
  active: ['warn', 'ROLLING OUT'],
  completed: ['healthy', 'COMPLETED'],
  'rolled-back': ['danger', 'ROLLED BACK'],
};

/* Resilience: the fleet's installations and rollouts as Bifrost holds them. [FR-B-3]
 * [AC-M-4] */
export function ResilienceLive() {
  const state = useServerRead('fleet');
  const fleet = state.data;
  const rows = [...(fleet?.rollouts ?? [])].sort((a, b) => b.id - a.id);
  const [sel, setSel] = React.useState<number | null>(null);
  const idx = Math.max(0, rows.findIndex((r) => r.id === sel));
  const r = rows[idx];
  const said = (x: FleetRollout): Said => STATE[x.state] ?? ['offline', x.state.toUpperCase()];

  return (
    <LivePage
      active="resilience"
      context="ENCLOSURE / RESILIENCE"
      aside={r ? (
        <>
          <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
            <h2 style={{ fontFamily: 'var(--font-mono)', fontWeight: 600, fontSize: 15, flex: 1, overflowWrap: 'anywhere' }}>{`${r.version} · ${r.channel}`}</h2>
            <Pill said={said(r)} />
          </div>
          <Facts
            rows={[
              ['Started by', r.startedBy],
              ['Installations', String(r.rings.flat().length)],
              ['Rings', String(r.rings.length)],
              ...(r.waiting ? [['Waiting', r.waiting] as const] : []),
              ...(r.failedInstall ? [['Failed on', r.failedInstall] as const] : []),
              ...(r.reason ? [['Why', r.reason] as const] : []),
            ]}
          />
        </>
      ) : null}
    >
      <LiveHead title="Resilience" state={state}>
        <StatBlock value={fleet ? `${fleet.installations.filter((i) => i.status === 'live').length} of ${fleet.installations.length}` : '—'} label="INSTALLATIONS LIVE" size="sm" />
        <StatBlock value={fleet ? String(new Set(fleet.drift.map((d) => d.installId)).size) : '—'} label="ON ANOTHER VERSION" size="sm" />
      </LiveHead>
      {absent(state) ? (
        <Absent title="Bifrost is not connected">
          Bifrost keeps track of installations and rolls out releases. This server does not have it, or could not reach it, so there are no rollouts to show.
        </Absent>
      ) : (
        <>
          {fleet?.killSwitch.engaged && (
            <div role="alert" style={{ display: 'flex', gap: 12, alignItems: 'center', flexWrap: 'wrap' }}>
              <Pill said={['danger', 'KILL SWITCH ON']} />
              <Note>No rollout goes further until two operators turn it off.</Note>
            </div>
          )}
          <div style={{ overflowX: 'auto' }}>
            <Table<FleetRollout>
              columns={[
                { header: 'Rollout', cell: (x) => `#${x.id}`, mono: true, width: 80 },
                { header: 'Version', key: 'version', mono: true, width: 110 },
                { header: 'State', cell: (x) => <Pill said={said(x)} />, width: 150 },
                { header: 'What it says', cell: (x) => x.waiting ?? x.reason ?? '—' },
                { header: 'Channel', key: 'channel', mono: true, width: 110 },
              ]}
              rows={rows}
              selectedIndex={rows.length ? idx : -1}
              onRowClick={(i) => setSel(rows[i]?.id ?? null)}
              style={{ minWidth: 680 }}
            />
            <ReadState state={state} count={rows.length} what="the fleet" empty="No rollout has been started." />
          </div>
        </>
      )}
    </LivePage>
  );
}
