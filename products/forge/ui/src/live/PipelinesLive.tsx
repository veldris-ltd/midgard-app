import { Facts, ago, clock, span } from '@midgard/ui-shared';
import { JobTable } from './JobTable';
import { RunState, count, kind, marking } from './jobs';

/* Pipelines: each job from its source to the objects it writes, and how its last run
 * ended. [FR-F-2] [FR-F-4] */
export function PipelinesLive() {
  return (
    <JobTable
      active="pipeline"
      title="Pipelines"
      icon="workflow"
      minWidth={670}
      columns={(now) => [
        { header: 'Job', key: 'id', mono: true },
        { header: 'Reads', cell: (j) => `${kind(j)} · ${j.source.name}` },
        { header: 'Writes', cell: (j) => j.object.type, mono: true, width: 110 },
        { header: 'Last run', cell: (j) => ago(j.last?.at, now), mono: true, width: 120 },
        { header: 'State', cell: (j) => <RunState last={j.last} />, width: 140 },
      ]}
      detail={(j, now) => (
        <Facts
          rows={[
            ['Reads', `${kind(j)} · ${j.source.name}`],
            ['Writes', j.object.type],
            ['Marking', marking(j.marking)],
            ['Runs every', span(j.every)],
            ['Last run', j.last ? clock(j.last.at, now) : undefined],
            ...(j.last?.outcome === 'failed'
              ? [['Why it failed', j.last.reason] as const, ['Failed', `${j.failures} in a row`] as const]
              : [['Rows read', count(j.last?.rows)] as const, ['Objects', count(j.last?.objects)] as const, ['Links', count(j.last?.links)] as const]),
            ['Last synced', ago(j.synced, now)],
            ['Worker', j.worker],
          ]}
        />
      )}
    />
  );
}
