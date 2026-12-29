import { Facts, ago, clock, span } from '@midgard/ui-shared';
import { JobTable } from './JobTable';
import { RunState, next } from './jobs';

/* Schedules: how often each job runs, and when it runs next. [FR-F-2] */
export function SchedulesLive() {
  return (
    <JobTable
      active="schedules"
      title="Schedules"
      icon="clock"
      minWidth={640}
      columns={(now) => [
        { header: 'Job', key: 'id', mono: true },
        { header: 'Every', cell: (j) => span(j.every), mono: true, width: 90 },
        { header: 'Last run', cell: (j) => ago(j.last?.at, now), mono: true, width: 150 },
        { header: 'Next run', cell: (j) => next(j, now), mono: true, width: 150 },
        { header: 'State', cell: (j) => <RunState last={j.last} />, width: 150 },
      ]}
      detail={(j, now) => (
        <>
          <Facts
            rows={[
              ['Runs every', span(j.every)],
              ['Last run', j.last ? clock(j.last.at, now) : undefined],
              ['Next run', j.due === null ? undefined : clock(j.due, now)],
              ['Failed', j.failures > 0 ? `${j.failures} in a row` : j.last ? 'no' : undefined],
            ]}
          />
          {j.last?.outcome === 'failed' && (
            <p style={{ margin: 0, fontSize: 'var(--fs-sm)', color: 'var(--text-body)' }}>
              A job that failed is tried again after a few seconds, not a whole interval later.
            </p>
          )}
        </>
      )}
    />
  );
}
