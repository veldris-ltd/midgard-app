import * as React from 'react';
import { Icon, StatBlock, Table } from '@midgard/design-system';
import { Facts, LiveHead, ago, useSharedRead } from '@midgard/ui-shared';
import type { ForgeView } from '@midgard/sdk';
import { LivePage } from './LivePage';
import { JobsState, Quiet, jobs, kind, type Job } from './jobs';

interface Source {
  key: string;
  kind: string;
  name: string;
  readBy: Job[];
  /** When a job last read it without failing. */
  read: number | null;
}

/** The sources the jobs read, each once. */
function sources(all: Job[]): Source[] {
  const found = new Map<string, Source>();
  for (const j of all) {
    const key = `${j.worker}/${j.source.kind}/${j.source.name}`;
    const s = found.get(key) ?? { key, kind: kind(j), name: j.source.name, readBy: [], read: null };
    s.readBy.push(j);
    if (j.last && j.last.outcome !== 'failed') s.read = Math.max(s.read ?? 0, j.last.at);
    found.set(key, s);
  }
  return [...found.values()];
}

/* Connectors: what Forge reads from. An address, a user name or a secret is never
 * reported, so none can be shown. [FR-F-1] [NFR-SEC-1] */
export function ConnectorsLive() {
  const state = useSharedRead<ForgeView>();
  const rows = sources(jobs(state.data));
  const now = state.data?.now ?? 0;
  const [sel, setSel] = React.useState<string | null>(null);
  const idx = Math.max(0, rows.findIndex((s) => s.key === sel));
  const s = rows[idx];

  return (
    <LivePage
      active="connectors"
      context="FORGE / CONNECTORS"
      aside={s ? (
        <>
          <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
            <Icon name="database" size={17} color="var(--accent)" />
            <h2 style={{ fontFamily: 'var(--font-mono)', fontWeight: 600, fontSize: 15, overflowWrap: 'anywhere' }}>{s.name}</h2>
          </div>
          <Facts rows={[['Kind', s.kind], ['Last read', ago(s.read, now)]]} />
          <h3 className="mg-label" style={{ color: 'var(--text-muted)', margin: 0 }}>READ BY</h3>
          <Facts rows={s.readBy.map((j) => [j.id, j.last?.outcome === 'failed' ? `failed: ${j.last.reason ?? '—'}` : `writes ${j.object.type}`] as const)} />
        </>
      ) : null}
    >
      <LiveHead title="Connectors" state={state}>
        <StatBlock value={state.data ? String(rows.length) : '—'} label="SOURCES" size="sm" />
      </LiveHead>
      <Quiet view={state.data} />
      <div style={{ overflowX: 'auto' }}>
        <Table<Source>
          columns={[
            { header: 'Source', key: 'name', mono: true },
            { header: 'Kind', key: 'kind', width: 150 },
            { header: 'Read by', cell: (x) => x.readBy.map((j) => j.id).join(', '), mono: true },
            { header: 'Last read', cell: (x) => ago(x.read, now), mono: true, width: 150 },
          ]}
          rows={rows}
          selectedIndex={rows.length ? idx : -1}
          onRowClick={(i) => setSel(rows[i]?.key ?? null)}
          style={{ minWidth: 680 }}
        />
        <JobsState state={state} count={rows.length} />
      </div>
    </LivePage>
  );
}
