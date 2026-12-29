import { Card, StatBlock, Table } from '@midgard/design-system';
import { Facts, LiveHead, ReadState } from '@midgard/ui-shared';
import type { MimirModelStatus } from '@midgard/sdk';
import { ConsolePage } from '../app/ConsolePage';
import { Grid, Heading, Note, Pill, useMimirRead } from './LivePage';
import { modelState, took } from './facts';

/* Model plane: what the model server says it serves, and how quickly it answered.
 * [FR-MI-1] [AC-MI-7] */

const QUANT: Record<string, string> = { none: 'full precision', int8: '8-bit', int4: '4-bit', awq: 'AWQ', gguf: 'GGUF' };

export function ModelLive() {
  const state = useMimirRead('model');
  const v = state.data;
  const now = v && modelState(v.said);
  const status = v && 'status' in v.said ? v.said.status : null;

  return (
    <ConsolePage active="models" context="MIMIR / MODEL PLANE">
      <LiveHead title="The model" state={state} />
      <ReadState state={state} count={1} what="the model" empty="" />
      {now && (
        <Card>
          <div style={{ display: 'flex', alignItems: 'center', gap: 12, flexWrap: 'wrap' }}>
            <h2 style={{ fontSize: 'var(--fs-h4)', margin: 0, overflowWrap: 'anywhere' }}>{status?.model ? status.model.id : status ? 'Reference engine' : v.said.source === 'reference' ? 'Reference agent' : 'Model server'}</h2>
            <Pill said={now.said} />
          </div>
          {now.why && <p style={{ margin: '8px 0 0', maxWidth: 720, fontSize: 'var(--fs-sm)', color: 'var(--text-body)', lineHeight: 1.6 }}>{now.why}</p>}
          {status && (
            <div style={{ marginTop: 10 }}>
              <Facts rows={[
                ...(status.model ? [
                  ['Version', status.model.version] as const,
                  ['Family', status.model.family] as const,
                  ['Weights', `sha256:${status.model.sha256}`] as const,
                ] : []),
                ['Engine', status.engine],
                ['Precision', QUANT[status.quant] ?? status.quant],
                ['May be given', status.accreditation ? `data marked up to ${[status.accreditation.level, ...status.accreditation.compartments].join(', ')}` : 'not known'],
              ]} />
            </div>
          )}
        </Card>
      )}
      {v?.refusesYou && (
        <Card style={{ borderColor: 'var(--warn)' }}>
          <h2 style={{ fontSize: 'var(--fs-sm)', margin: '0 0 6px' }}>It will refuse your questions</h2>
          <Note>{`A question carries its asker’s clearance, and yours is above what ${v.refusesYou === 'model' ? 'this model is accredited for' : 'this gateway’s certificate lets it send to the model'}. Whoever runs the server decides whether to raise that.`}</Note>
        </Card>
      )}
      {status?.model && <Note>The server checked this model&rsquo;s signature and weights before serving it, and refuses one that does not match.</Note>}
      {v && v.said.source === 'mimir' && (
        <>
          <Heading>How quickly it answers</Heading>
          <Grid>
            <Card><StatBlock value={v.measured.firstTokenMs === null ? '—' : took(v.measured.firstTokenMs)} label="TO THE FIRST TOKEN" /></Card>
            <Card><StatBlock value={v.measured.answerMs === null ? '—' : took(v.measured.answerMs)} label="TO THE WHOLE ANSWER" /></Card>
            {status && <Card><StatBlock value={`${status.inFlight} of ${status.maxConcurrent}`} label="ANSWERING NOW" /></Card>}
          </Grid>
          <Note>{v.measured.answers === 0 ? 'The agent has asked it nothing since the gateway started.' : v.measured.answers === 1 ? 'Measured on the only answer since the gateway started.' : `The middle time of the last ${v.measured.answers} answers to the agent.`}</Note>
        </>
      )}
      {status && (
        <>
          <Heading>Readiness</Heading>
          <div style={{ overflowX: 'auto' }}>
            <Table<MimirModelStatus['checks'][number]>
              columns={[
                { header: 'Check', key: 'name', mono: true },
                { header: 'State', cell: (c) => <Pill said={c.healthy ? ['healthy', 'READY'] : ['danger', 'NOT READY']} />, width: 150 },
              ]}
              rows={status.checks}
              style={{ minWidth: 340 }}
            />
          </div>
          <Heading>Limits</Heading>
          <Card style={{ maxWidth: 720 }}>
            <Facts rows={[
              ['Answer', `at most ${status.maxTokens.toLocaleString()} tokens`],
              ['Prompt', `at most ${Math.floor(status.maxPromptBytes / 1024).toLocaleString()} KiB`],
              ['At once', `${status.maxConcurrent} answers`],
            ]} />
          </Card>
        </>
      )}
    </ConsolePage>
  );
}
