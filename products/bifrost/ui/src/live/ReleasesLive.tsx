import * as React from 'react';
import { Card, Icon, StatBlock, Table } from '@midgard/design-system';
import { Facts, LiveHead, ReadState, span, useSharedRead } from '@midgard/ui-shared';
import type { FleetKillSwitch, FleetRollout, FleetView } from '@midgard/sdk';
import { LivePage } from './LivePage';
import { RolloutState } from './fleet';

/* Releases: every rollout the fleet manager knows, how far it has got and what it waits
 * for, and the switch that stops them all. [FR-B-2] [FR-B-3] */
export function ReleasesLive() {
  const state = useSharedRead<FleetView>();
  const fleet = state.data;
  const rows = [...(fleet?.rollouts ?? [])].sort((a, b) => b.id - a.id);
  const [sel, setSel] = React.useState<number | null>(null);
  const idx = Math.max(0, rows.findIndex((r) => r.id === sel));
  const r = rows[idx];

  return (
    <LivePage active="releases" context="BIFROST / RELEASES" aside={fleet && r ? <Rollout fleet={fleet} r={r} /> : null}>
      <LiveHead title="Releases" state={state}>
        <StatBlock value={fleet ? String(rows.filter((x) => x.state === 'active').length) : '—'} label="ROLLING OUT" size="sm" />
        <StatBlock value={fleet ? String(rows.length) : '—'} label="ROLLOUTS" size="sm" />
      </LiveHead>
      {fleet && <KillSwitch of={fleet.killSwitch} />}
      <div style={{ overflowX: 'auto' }}>
        <Table<FleetRollout>
          columns={[
            { header: 'Rollout', cell: (x) => `#${x.id}`, mono: true, width: 70 },
            { header: 'Version', key: 'version', mono: true, width: 100 },
            { header: 'Channel', key: 'channel', mono: true, width: 100 },
            // Counted from 0, as the fleet manager counts them in what it says.
            { header: 'At ring', cell: (x) => (x.state === 'active' ? `${x.ring}, last is ${x.rings.length - 1}` : '—'), mono: true, width: 130 },
            { header: 'State', cell: (x) => <RolloutState of={x.state} />, width: 150 },
            { header: 'What it says', cell: (x) => x.waiting ?? x.reason ?? '—' },
          ]}
          rows={rows}
          selectedIndex={rows.length ? idx : -1}
          onRowClick={(i) => setSel(rows[i]?.id ?? null)}
          style={{ minWidth: 760 }}
        />
        <ReadState state={state} count={rows.length} what="the fleet" empty="No rollout has been started. A fleet operator starts one with bifrost-agent; this console only reads." />
      </div>
    </LivePage>
  );
}

function KillSwitch({ of: k }: { of: FleetKillSwitch }) {
  const asked = k.request && `${k.request.by} asked to ${k.request.action === 'engage' ? 'stop every rollout' : 'let rollouts continue'}${k.request.reason ? ` (${k.request.reason})` : ''}. A second operator has to approve.`;
  return (
    <Card size="sm" style={{ borderColor: k.engaged ? 'var(--danger)' : asked ? 'var(--warn)' : undefined }}>
      <div style={{ display: 'flex', alignItems: 'flex-start', gap: 12 }}>
        <Icon name={k.engaged ? 'alert-triangle' : 'shield-check'} size={18} color={k.engaged ? 'var(--danger)' : 'var(--text-muted)'} />
        <div style={{ fontSize: 'var(--fs-sm)', color: 'var(--text-body)' }}>
          <strong>{k.engaged ? 'The kill switch is on: no rollout goes further.' : 'The kill switch is off.'}</strong>
          {k.engaged && <div style={{ marginTop: 4 }}>{`Turned on by ${k.by ?? '—'}, approved by ${k.approvedBy ?? '—'}.${k.reason ? ` ${k.reason}` : ''}`}</div>}
          {asked && <div style={{ marginTop: 4 }}>{asked}</div>}
        </div>
      </div>
    </Card>
  );
}

function Rollout({ fleet, r }: { fleet: FleetView; r: FleetRollout }) {
  const runs = new Map(fleet.installations.map((i) => [i.id, i.version]));
  return (
    <>
      <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
        <Icon name="rocket" size={17} color="var(--accent)" />
        <h2 style={{ fontFamily: 'var(--font-mono)', fontWeight: 600, fontSize: 15, flex: 1, overflowWrap: 'anywhere' }}>{`${r.version} · ${r.channel}`}</h2>
        <RolloutState of={r.state} />
      </div>
      <Facts
        rows={[
          ['Started by', r.startedBy],
          ['Each ring', `healthy for ${span(r.soak)}`],
          ['At once', `${r.maxInFlight} at most`],
          ...(r.state === 'active' ? [['Installing now', String(r.inFlight)] as const] : []),
          ...(r.waiting ? [['Waiting', r.waiting] as const] : []),
          ...(r.failedInstall ? [['Failed on', r.failedInstall] as const] : []),
          ...(r.reason ? [['Why', r.reason] as const] : []),
        ]}
      />
      {r.rings.map((ring, n) => (
        <div key={n}>
          <h3 className="mg-label" style={{ color: 'var(--text-muted)', margin: '0 0 4px' }}>{`RING ${n}${r.state === 'active' && n === r.ring ? ' · NOW' : ''}`}</h3>
          <Facts rows={ring.map((id) => [id, runs.has(id) ? `runs ${runs.get(id)}` : undefined] as const)} />
        </div>
      ))}
    </>
  );
}
