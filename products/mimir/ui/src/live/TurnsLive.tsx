import * as React from 'react';
import { Card, Icon, Table } from '@midgard/design-system';
import { Facts, LiveHead, ReadState, clock } from '@midgard/ui-shared';
import type { MimirTurnRecord } from '@midgard/sdk';
import { ConsolePage } from '../app/ConsolePage';
import { Heading, Note, Pill, useMimirRead } from './LivePage';
import { ended, steps, took } from './facts';

/* Session traces: the signed-in user's own questions, and what became of each, step by
 * step. [FR-MI-3] [NFR-AI-1] */
export function TurnsLive() {
  const state = useMimirRead('turns');
  const turns = state.data?.turns ?? [];
  const [chosen, setChosen] = React.useState<string | null>(null);
  const at = Math.max(0, turns.findIndex((t) => t.id === chosen));
  const t = turns[at];

  return (
    <ConsolePage active="sessions" context="MIMIR / SESSION TRACES">
      <LiveHead title="Your questions" state={state} />
      <Note>{`Only you see these. The server keeps your last ${state.data?.keeps ?? 50} until it restarts. The audit ledger keeps what was decided for good, but not the questions or answers.`}</Note>
      <div style={{ overflowX: 'auto' }}>
        <Table<MimirTurnRecord>
          columns={[
            { header: 'Ended', cell: (r) => <Pill said={ended(r)} />, width: 140 },
            { header: 'Question', cell: (r) => <span style={{ display: 'block', maxWidth: 520, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>{r.question}</span> },
            { header: 'Asked', cell: (r) => clock(r.at, state.data?.now ?? r.at), mono: true, width: 190 },
            { header: 'Took', cell: (r) => took(r.took.ground + r.took.think + r.took.gate), mono: true, align: 'right', width: 90 },
          ]}
          rows={turns}
          selectedIndex={t ? at : undefined}
          onRowClick={(i) => setChosen(turns[i]!.id)}
          style={{ minWidth: 620 }}
        />
        <ReadState state={state} count={turns.length} what="your questions" empty="You have asked nothing since the server started. Ask the agent something under Agents." />
      </div>
      {t && (
        <>
          <Heading>What happened</Heading>
          <p style={{ margin: 0, maxWidth: 720, overflowWrap: 'anywhere', color: 'var(--text-heading)' }}>{t.question}</p>
          <ol style={{ listStyle: 'none', margin: 0, padding: 0, display: 'flex', flexDirection: 'column', gap: 8, maxWidth: 720 }}>
            {steps(t).map((s) => (
              <li key={s.title} style={{ display: 'flex', gap: 12, padding: '10px 14px', border: '1px solid ' + (s.ok === false ? 'var(--danger)' : 'var(--border)'), borderRadius: 'var(--radius-md)', background: 'var(--surface-card)' }}>
                <span style={{ flex: 'none', marginTop: 2 }} aria-label={s.ok === null ? 'not reached' : s.ok ? 'passed' : 'stopped'} role="img">
                  {s.ok === null ? <span style={{ display: 'inline-block', width: 15, textAlign: 'center', color: 'var(--text-muted)' }}>–</span> : <Icon name={s.ok ? 'check' : 'x'} size={15} color={s.ok ? 'var(--secure)' : 'var(--danger)'} />}
                </span>
                <div style={{ flex: 1, minWidth: 0 }}>
                  <div style={{ fontSize: 'var(--fs-sm)', fontWeight: 600, color: s.ok === null ? 'var(--text-muted)' : 'var(--text-heading)' }}>{s.title}</div>
                  <div style={{ fontSize: 'var(--fs-sm)', color: 'var(--text-body)', marginTop: 2, overflowWrap: 'anywhere' }}>{s.detail}</div>
                </div>
                {s.ms !== null && <span style={{ flex: 'none', fontFamily: 'var(--font-mono)', fontSize: 'var(--fs-xs)', color: 'var(--text-muted)' }}>{took(s.ms)}</span>}
              </li>
            ))}
          </ol>
          {t.answer !== null && (
            <Card style={{ maxWidth: 720 }}>
              <h3 style={{ fontSize: 'var(--fs-sm)', margin: '0 0 6px' }}>The answer</h3>
              <p style={{ margin: 0, fontSize: 'var(--fs-sm)', lineHeight: 1.6, whiteSpace: 'pre-wrap', overflowWrap: 'anywhere' }}>{t.answer}</p>
            </Card>
          )}
          <Card style={{ maxWidth: 720 }}>
            <Facts rows={[
              ['Cites', t.citations.join(', ') || 'nothing'],
              ['Proposed', t.proposals.join(', ') || 'nothing'],
              ['Ledger rows', t.audit.filter((n) => n > 0).join(', ') || 'none'],
            ]} />
          </Card>
        </>
      )}
    </ConsolePage>
  );
}
