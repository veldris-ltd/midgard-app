import { Card, StatBlock, Table } from '@midgard/design-system';
import { LiveHead, ReadState, span } from '@midgard/ui-shared';
import type { ServerView } from '@midgard/sdk';
import { LivePage, Note, Pill, useServerRead } from './LivePage';
import { objectiveMet, served, size } from './facts';

/* Observability: what the gateway measures of itself, since it started. [RC-33]
 * [AC-M-4] */
export function ObservabilityLive() {
  const state = useServerRead('server');
  const v = state.data;
  const met = v !== null && objectiveMet(v.requests);

  return (
    <LivePage active="obs" context="ENCLOSURE / OBSERVABILITY">
      <LiveHead title="Observability" state={state} />
      {v && (
        <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fit, minmax(230px, 1fr))', gap: 12 }}>
          <Card>
            <StatBlock value={span(v.now - v.started)} label="RUNNING FOR" />
          </Card>
          <Card>
            <StatBlock value={served(v.requests)} label={`REQUESTS SERVED, GOAL ${Number((Number(v.requests.objective) * 100).toFixed(3))}%`} />
            <div style={{ marginTop: 10 }}>
              <Pill said={v.requests.total === 0 ? ['offline', 'NO REQUESTS YET'] : met ? ['healthy', 'GOAL MET'] : ['danger', 'GOAL MISSED']} />
            </div>
          </Card>
          <Card>
            <StatBlock value={v.requests.total.toLocaleString()} label="REQUESTS" />
            <div style={{ marginTop: 10, fontSize: 'var(--fs-sm)', color: 'var(--text-body)' }}>{`${v.requests.failed.toLocaleString()} failed on the server's side`}</div>
          </Card>
          <Card>
            <StatBlock value={v.storage ? size(v.storage.available) : '—'} label="STORAGE LEFT" />
            <div style={{ marginTop: 10, fontSize: 'var(--fs-sm)', color: 'var(--text-body)' }}>
              {v.storage ? <span style={{ display: 'flex', gap: 10, alignItems: 'center', flexWrap: 'wrap' }}>{`of ${size(v.storage.size)}`}{v.storage.low && <Pill said={['warn', 'RUNNING LOW']} />}</span> : 'Not measured here'}
            </div>
          </Card>
        </div>
      )}
      <h2 style={{ fontSize: 'var(--fs-h4)', margin: 0 }}>Readiness</h2>
      <div style={{ overflowX: 'auto' }}>
        <Table<ServerView['checks'][number]>
          columns={[
            { header: 'Check', key: 'name', mono: true },
            { header: 'It says', key: 'detail' },
            { header: 'State', cell: (c) => <Pill said={c.healthy ? ['healthy', 'READY'] : ['danger', 'NOT READY']} />, width: 150 },
          ]}
          rows={v?.checks ?? []}
          style={{ minWidth: 460 }}
        />
        <ReadState state={state} count={v?.checks.length ?? 0} what="the server's state" empty="The gateway has no readiness checks." />
      </div>
      <Note>These are the gateway&rsquo;s own figures and start again when it does. The other services are not measured here. Each has its own counters at <code>/metrics</code>, for monitoring inside the enclosure.</Note>
    </LivePage>
  );
}
