import * as React from 'react';
import { Icon, StatBlock, Table } from '@midgard/design-system';
import { Facts, LiveHead, ReadState, ago, clock, span, useSharedRead } from '@midgard/ui-shared';
import type { FleetInstallation, FleetView } from '@midgard/sdk';
import { LivePage } from './LivePage';
import { InstallationState, desired } from './fleet';

/* The fleet: each installation by its own last report, against what its channel says it
 * should run. [FR-B-3] */
export function FleetLive() {
  const state = useSharedRead<FleetView>();
  const fleet = state.data;
  const rows = fleet?.installations ?? [];
  const [sel, setSel] = React.useState<string | null>(null);
  const idx = Math.max(0, rows.findIndex((i) => i.id === sel));
  const i = rows[idx];
  const drifted = new Set((fleet?.drift ?? []).map((d) => d.installId));

  return (
    <LivePage
      active="fleet"
      context="BIFROST / FLEET"
      aside={fleet && i ? (
        <>
          <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
            <Icon name="server" size={17} color="var(--accent)" />
            <h2 style={{ fontFamily: 'var(--font-mono)', fontWeight: 600, fontSize: 15, flex: 1, overflowWrap: 'anywhere' }}>{i.id}</h2>
            <InstallationState of={i.status} />
          </div>
          <Facts
            rows={[
              ['Channel', i.channel],
              ['Runs', i.version],
              ['Should run', desired(fleet, i)],
              ['Last report', i.lastSeen === null ? undefined : `${clock(i.lastSeen, fleet.now)}, ${ago(i.lastSeen, fleet.now)}`],
            ]}
          />
          {i.status === 'stale' && (
            <p style={{ margin: 0, fontSize: 'var(--fs-sm)', color: 'var(--text-body)' }}>
              {`It has not reported for more than ${span(fleet.staleAfter)}, so what it runs now is not known.`}
            </p>
          )}
        </>
      ) : null}
    >
      <LiveHead title="Fleet & drift" state={state}>
        <StatBlock value={fleet ? String(rows.length) : '—'} label="INSTALLATIONS" size="sm" />
        <StatBlock value={fleet ? String(rows.filter((x) => x.status === 'live').length) : '—'} label="LIVE" size="sm" />
        <StatBlock value={fleet ? String(drifted.size) : '—'} label="DRIFTED" size="sm" accent={drifted.size > 0} />
      </LiveHead>
      <div style={{ overflowX: 'auto' }}>
        <Table<FleetInstallation>
          columns={[
            { header: 'Installation', key: 'id', mono: true },
            { header: 'Channel', key: 'channel', mono: true, width: 90 },
            { header: 'Runs', cell: (x) => (drifted.has(x.id) ? <span title="Not the version its channel should run" style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>{x.version}<Icon name="alert-triangle" size={13} color="var(--warn)" /></span> : x.version), mono: true, width: 100 },
            { header: 'Should run', cell: (x) => (fleet && desired(fleet, x)) ?? '—', mono: true, width: 100 },
            { header: 'Last report', cell: (x) => (fleet ? ago(x.lastSeen, fleet.now) : '—'), mono: true, width: 140 },
            { header: 'State', cell: (x) => <InstallationState of={x.status} />, width: 150 },
          ]}
          rows={rows}
          selectedIndex={rows.length ? idx : -1}
          onRowClick={(n) => setSel(rows[n]?.id ?? null)}
          style={{ minWidth: 670 }}
        />
        <ReadState state={state} count={rows.length} what="the fleet" empty="No installation has checked in. Each one reports here once its bifrost-agent runs." />
      </div>
    </LivePage>
  );
}
