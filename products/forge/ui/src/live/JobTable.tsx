import * as React from 'react';
import { Icon, StatBlock, Table, type TableProps } from '@midgard/design-system';
import { LiveHead, useSharedRead } from '@midgard/ui-shared';
import type { ForgeView } from '@midgard/sdk';
import { LivePage } from './LivePage';
import { JobsState, Quiet, RunState, jobs, type Job } from './jobs';

/** A screen that lists the jobs, one a row, with the chosen one beside them. [FR-F-2] */
export function JobTable({ active, title, icon, columns, minWidth, detail }: {
  active: string;
  title: string;
  icon: string;
  columns: (now: number) => TableProps<Job>['columns'];
  minWidth: number;
  detail: (job: Job, now: number) => React.ReactNode;
}) {
  const state = useSharedRead<ForgeView>();
  const rows = jobs(state.data);
  const now = state.data?.now ?? 0;
  const [sel, setSel] = React.useState<string | null>(null);
  const idx = Math.max(0, rows.findIndex((j) => j.key === sel));
  const j = rows[idx];
  const failing = rows.filter((x) => x.last?.outcome === 'failed').length;

  return (
    <LivePage
      active={active}
      context={`FORGE / ${title.toUpperCase()}`}
      aside={j ? (
        <>
          <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
            <Icon name={icon} size={17} color="var(--accent)" />
            <h2 style={{ fontFamily: 'var(--font-mono)', fontWeight: 600, fontSize: 15, flex: 1, overflowWrap: 'anywhere' }}>{j.id}</h2>
            <RunState last={j.last} />
          </div>
          {detail(j, now)}
        </>
      ) : null}
    >
      <LiveHead title={title} state={state}>
        <StatBlock value={state.data ? String(rows.length) : '—'} label="JOBS" size="sm" />
        <StatBlock value={state.data ? String(failing) : '—'} label="FAILING" size="sm" accent={failing > 0} />
      </LiveHead>
      <Quiet view={state.data} />
      <div style={{ overflowX: 'auto' }}>
        <Table<Job>
          columns={columns(now)}
          rows={rows}
          selectedIndex={rows.length ? idx : -1}
          onRowClick={(i) => setSel(rows[i]?.key ?? null)}
          style={{ minWidth }}
        />
        <JobsState state={state} count={rows.length} />
      </div>
    </LivePage>
  );
}
