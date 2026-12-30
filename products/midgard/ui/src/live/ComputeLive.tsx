import * as React from 'react';
import { Card, StatBlock, Table } from '@midgard/design-system';
import { Facts, LiveHead, ReadState, ago, clock, span } from '@midgard/ui-shared';
import type { ForgeJobReport } from '@midgard/sdk';
import { Absent, LivePage, Pill, absent, useServerRead } from './LivePage';
import { QUIET_AFTER, jobState } from './facts';

type Job = ForgeJobReport & { worker: string };

/* Compute: the work this server does by itself, which is Forge's jobs. They are the
 * worker's last report, of those whose records the user is cleared for. [FR-F-2]
 * [AC-M-4] */
export function ComputeLive() {
  const state = useServerRead('forge');
  const view = state.data;
  const none = absent(state);
  const jobs: Job[] = (view?.workers ?? []).flatMap((w) => w.jobs.map((j) => ({ ...j, worker: w.name })));
  const [sel, setSel] = React.useState<string | null>(null);
  const idx = Math.max(0, jobs.findIndex((j) => `${j.worker}/${j.id}` === sel));
  const j = jobs[idx];

  return (
    <LivePage
      active="compute"
      context="ENCLOSURE / COMPUTE"
      aside={view && j ? (
        <>
          <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
            <h2 style={{ fontFamily: 'var(--font-mono)', fontWeight: 600, fontSize: 15, flex: 1, overflowWrap: 'anywhere' }}>{j.id}</h2>
            <Pill said={jobState(j)} />
          </div>
          <Facts
            rows={[
              ['Worker', j.worker],
              ['Reads', `${j.source.name} (${j.source.kind})`],
              ['Writes', j.object.type],
              ['Runs every', span(j.every)],
              ['Last run', j.last ? clock(j.last.at, view.now) : undefined],
              ['Next run', j.due === null ? undefined : clock(j.due, view.now)],
              ['Records', j.last?.objects === undefined ? undefined : String(j.last.objects)],
              ...(j.failures > 0 ? [['Failed', `${j.failures} in a row`] as const] : []),
              ...(j.last?.reason ? [['Why', j.last.reason] as const] : []),
            ]}
          />
        </>
      ) : null}
    >
      <LiveHead title="Jobs" state={state}>
        <StatBlock value={view ? String(jobs.length) : '—'} label="JOBS" size="sm" />
        <StatBlock value={view ? String(jobs.filter((x) => x.last?.outcome === 'failed').length) : '—'} label="FAILED" size="sm" />
      </LiveHead>
      {view?.workers.filter((w) => view.now - w.reportedAt > QUIET_AFTER).map((w) => (
        <Card key={w.name} role="alert" size="sm" style={{ borderColor: 'var(--warn)', fontSize: 'var(--fs-sm)', color: 'var(--text-body)' }}>
          {`${w.name} last reported ${ago(w.reportedAt, view.now)}, and reports every minute while it runs. Its jobs are shown as it left them.`}
        </Card>
      ))}
      {none ? (
        <Absent title="No job has been reported">
          Forge&rsquo;s worker tells this server about its jobs every minute, and has not since the gateway started. Either it is not running, or the policy does not let it report.
        </Absent>
      ) : (
        <div style={{ overflowX: 'auto' }}>
          <Table<Job>
            columns={[
              { header: 'Job', key: 'id', mono: true },
              { header: 'State', cell: (x) => <Pill said={jobState(x)} />, width: 150 },
              { header: 'Last run', cell: (x) => (view ? ago(x.last?.at, view.now) : '—'), mono: true, width: 150 },
              { header: 'Work', cell: (x) => `${x.source.kind} to ${x.object.type}`, width: 200 },
              { header: 'Every', cell: (x) => span(x.every), mono: true, width: 100 },
            ]}
            rows={jobs}
            selectedIndex={jobs.length ? idx : -1}
            onRowClick={(i) => setSel(jobs[i] ? `${jobs[i].worker}/${jobs[i].id}` : null)}
            style={{ minWidth: 700 }}
          />
          <ReadState state={state} count={jobs.length} what="the jobs" empty="There is no job whose records you are cleared for." />
        </div>
      )}
    </LivePage>
  );
}
