import { Card, Icon, StatusPill, type StatusPillProps } from '@midgard/design-system';
import { ReadState, ago, span, type AsyncState } from '@midgard/ui-shared';
import type { ForgeJobReport, ForgeRun, ForgeView } from '@midgard/sdk';

/** The worker reports at least once a minute; after three missed it has gone quiet. [FR-F-2] */
const QUIET_AFTER = 180;

const OUTCOME: Record<ForgeRun['outcome'], [NonNullable<StatusPillProps['status']>, string]> = {
  synced: ['healthy', 'SYNCED'],
  unchanged: ['healthy', 'UNCHANGED'],
  'nothing new': ['healthy', 'NOTHING NEW'],
  failed: ['danger', 'FAILED'],
};

/** How a job's last run ended, or that it has not run since the worker started. */
export function RunState({ last }: { last: ForgeRun | null }) {
  const [tone, label] = last === null ? (['offline', 'NOT RUN YET'] as const) : OUTCOME[last.outcome] ?? (['offline', last.outcome.toUpperCase()] as const);
  return <StatusPill status={tone} pulse={false} label={label} />;
}

const KIND: Record<ForgeJobReport['source']['kind'], string> = {
  file: 'File',
  postgres: 'PostgreSQL',
  s3: 'S3 bucket',
  kafka: 'Kafka topic',
};

export const kind = (j: ForgeJobReport): string => KIND[j.source.kind] ?? j.source.kind;

/** A job and the worker that runs it: two workers may use one name for different jobs. */
export interface Job extends ForgeJobReport {
  key: string;
  worker: string;
}

export const jobs = (view: ForgeView | null): Job[] =>
  (view?.workers ?? []).flatMap((w) => w.jobs.map((j) => ({ ...j, key: `${w.name}/${j.id}`, worker: w.name })));

/** `restricted:A,B` as a person reads it. */
export function marking(m: string): string {
  const [band, compartments] = m.split(':');
  return `${(band ?? m).toUpperCase()}${compartments ? ` · ${compartments.split(',').join(', ')}` : ''}`;
}

/** That a worker has gone quiet, so what is shown is what it said last. */
export function Quiet({ view }: { view: ForgeView | null }) {
  return (
    <>
      {view?.workers.filter((w) => view.now - w.reportedAt > QUIET_AFTER).map((w) => (
        <Card key={w.name} role="alert" size="sm" style={{ borderColor: 'var(--warn)' }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: 12, fontSize: 'var(--fs-sm)', color: 'var(--text-body)' }}>
            <Icon name="alert-triangle" size={18} color="var(--warn)" />
            {`${w.name} last reported ${ago(w.reportedAt, view.now)}, and reports every minute while it runs. Its jobs are shown as it left them.`}
          </div>
        </Card>
      ))}
    </>
  );
}

/** What to say under a list of jobs. */
export function JobsState({ state, count }: { state: AsyncState<ForgeView>; count: number }) {
  return <ReadState state={state} count={count} what="Forge's jobs" empty="Forge has no job whose records you may see. Jobs are set in its jobs file on the server; this console only reads." />;
}

/** When a job runs next, as far as its worker has said. */
export function next(j: ForgeJobReport, now: number): string {
  if (j.due === null) return '—';
  return j.due <= now ? 'due now' : `in ${span(j.due - now)}`;
}

/** A count, or a dash when the run did not get so far. */
export const count = (n: number | undefined): string => (n === undefined ? '—' : n.toLocaleString());
