import * as React from 'react';
import { Button, Card, Icon, StatBlock, Table } from '@midgard/design-system';
import { LiveHead, ReadState, clock } from '@midgard/ui-shared';
import type { MimirCheckResult, MimirChecksView, MimirEvalsRun } from '@midgard/sdk';
import { ConsolePage } from '../app/ConsolePage';
import { Failed, Grid, Heading, Note, Pill, useMimirRead, useReads } from './LivePage';
import { checkName } from './facts';

/* Evals: the checks every answer must pass and how it went, and the built-in cases for
 * the loop's own parts, run on request. [NFR-AI-1] [FR-MI-3] */

const SUITE = { grounding: 'Looking for evidence', guardrail: 'The guardrail' } as const;

export function EvalsLive() {
  const state = useMimirRead('checks');
  const v = state.data;

  return (
    <ConsolePage active="evals" context="MIMIR / EVALS">
      <LiveHead title="Evals" state={state} />
      <Heading>On every answer</Heading>
      <Note>An answer that fails one of these is not given, and nothing it proposed is kept.</Note>
      {v && (
        <Grid>
          <Card><StatBlock value={v.answered.toLocaleString()} label="ANSWERED OR PROPOSED" /></Card>
          <Card><StatBlock value={v.refused.toLocaleString()} label="REFUSED BY THE AGENT" /></Card>
          <Card><StatBlock value={v.stopped.reduce((n, s) => n + s.turns, 0).toLocaleString()} label="STOPPED" /></Card>
        </Grid>
      )}
      <div style={{ overflowX: 'auto' }}>
        <Table<MimirChecksView['evals'][number]>
          columns={[
            { header: 'It checks', cell: checkName },
            { header: 'Passed', cell: (e) => e.passed.toLocaleString(), mono: true, align: 'right', width: 90 },
            { header: 'Failed', cell: (e) => e.failed.toLocaleString(), mono: true, align: 'right', width: 90 },
            { header: 'Id', key: 'id', mono: true, width: 170 },
          ]}
          rows={v?.evals ?? []}
          style={{ minWidth: 560 }}
        />
        <ReadState state={state} count={v?.evals.length ?? 0} what="the checks" empty="The agent has no checks." />
      </div>
      {v && <Note>{`Everyone's questions since the server started, ${clock(v.since, v.now)}.`}</Note>}
      <Heading>Built-in cases</Heading>
      <Note>These test this server&rsquo;s own search for evidence and its guardrail. They do not ask the model, so they say nothing about how good its answers are.</Note>
      <Cases />
    </ConsolePage>
  );
}

function Cases() {
  const reads = useReads();
  const [run, setRun] = React.useState<MimirEvalsRun | null>(null);
  const [error, setError] = React.useState<string | null>(null);
  const [busy, setBusy] = React.useState(false);

  const start = async () => {
    setBusy(true);
    setError(null);
    try {
      setRun(await reads.runEvals());
    } catch (x) {
      setError(x instanceof Error ? x.message : String(x));
    } finally {
      setBusy(false);
    }
  };
  const all = (run?.suites ?? []).flatMap((s) => s.results.map((r) => ({ ...r, suite: SUITE[s.suite] ?? s.suite })));
  const failed = all.filter((r) => !r.passed).length;

  return (
    <>
      <div style={{ display: 'flex', alignItems: 'center', gap: 14, flexWrap: 'wrap' }}>
        <Button variant="primary" size="sm" disabled={busy} onClick={() => void start()} iconLeft={<Icon name="play" size={14} />}>{busy ? 'Running…' : 'Run the cases'}</Button>
        <span role="status" style={{ fontSize: 'var(--fs-sm)', color: 'var(--text-body)' }}>
          {run && !busy && (failed === 0 ? `All ${all.length} passed.` : `${failed} of ${all.length} failed.`)}
        </span>
      </div>
      {error && <Failed>{`Could not run them: ${error}.`}</Failed>}
      {all.length > 0 && (
        <div style={{ overflowX: 'auto' }}>
          <Table<MimirCheckResult & { suite: string }>
            columns={[
              { header: 'Result', cell: (r) => <Pill said={r.passed ? ['healthy', 'PASSED'] : ['danger', 'FAILED']} />, width: 130 },
              { header: 'Of', key: 'suite', width: 180 },
              { header: 'Case', cell: checkName },
            ]}
            rows={all}
            style={{ minWidth: 560 }}
          />
        </div>
      )}
    </>
  );
}
