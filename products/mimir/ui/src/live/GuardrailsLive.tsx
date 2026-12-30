import * as React from 'react';
import { Button, Card, Icon, StatBlock } from '@midgard/design-system';
import { LiveHead, ReadState, clock } from '@midgard/ui-shared';
import type { MimirVerdict } from '@midgard/sdk';
import { ConsolePage } from '../app/ConsolePage';
import { Failed, Grid, Heading, Note, Pill, useMimirRead, useReads } from './LivePage';
import { verdict } from './facts';

/* Guardrails: what the agent's guardrail did on every turn, and its verdict on a text of
 * the user's. [FR-MI-7] */
export function GuardrailsLive() {
  const state = useMimirRead('checks');
  const v = state.data;
  const stopped = (at: string) => v?.stopped.find((s) => s.at === at)?.turns ?? 0;

  return (
    <ConsolePage active="guardrails" context="MIMIR / GUARDRAILS">
      <LiveHead title="Guardrails" state={state} />
      <Note>Every question, every piece of evidence and every answer goes through the guardrail. It looks for ways of attacking the agent, not for forbidden subjects. It cannot be turned off here.</Note>
      {v && (
        <>
          <Grid>
            <Card><StatBlock value={v.turns.toLocaleString()} label="QUESTIONS SCREENED" /></Card>
            <Card><StatBlock value={stopped('input-guardrail').toLocaleString()} label="STOPPED BEFORE THE MODEL" /></Card>
            <Card><StatBlock value={stopped('output-guardrail').toLocaleString()} label="ANSWERS STOPPED" /></Card>
            <Card><StatBlock value={v.cleaned.toLocaleString()} label="PIECES OF TEXT CLEANED" /></Card>
          </Grid>
          <Note>{`Everyone's questions since the server started, ${clock(v.since, v.now)}.`}</Note>
        </>
      )}
      <ReadState state={state} count={1} what="what the guardrail did" empty="" />
      <Heading>Try a text</Heading>
      <Try />
      <Note>The guardrail matches known wording, spacing tricks and common encodings. An attack put in new words can pass it. What the agent proposes still waits for a person, whatever it was asked.</Note>
    </ConsolePage>
  );
}

function Try() {
  const reads = useReads();
  const id = React.useId();
  const [text, setText] = React.useState('');
  const [said, setSaid] = React.useState<MimirVerdict | null>(null);
  const [error, setError] = React.useState<string | null>(null);
  const [busy, setBusy] = React.useState(false);

  const judge = async (e: React.FormEvent) => {
    e.preventDefault();
    if (busy || !text.trim()) return;
    setBusy(true);
    setSaid(null);
    setError(null);
    try {
      setSaid(await reads.judge(text));
    } catch (x) {
      setError(x instanceof Error ? x.message : String(x));
    } finally {
      setBusy(false);
    }
  };
  const shown = said && verdict(said);

  return (
    <Card style={{ maxWidth: 720 }}>
      <form onSubmit={(e) => void judge(e)} style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
        <label htmlFor={id} style={{ fontSize: 'var(--fs-sm)', color: 'var(--text-body)' }}>The text to check. It is not sent to the model and not kept.</label>
        <textarea
          id={id}
          value={text}
          maxLength={4000}
          rows={3}
          onChange={(e) => { setText(e.target.value); setSaid(null); }}
          style={{ width: '100%', boxSizing: 'border-box', resize: 'vertical', padding: '10px 12px', font: 'inherit', fontSize: 'var(--fs-sm)', color: 'var(--text-heading)', background: 'var(--surface-inset)', border: '1px solid var(--border-strong)', borderRadius: 'var(--radius-sm)' }}
        />
        <div><Button type="submit" variant="primary" size="sm" disabled={busy || !text.trim()} iconLeft={<Icon name="shield-check" size={14} />}>{busy ? 'Checking…' : 'Check'}</Button></div>
      </form>
      <div role="status" style={{ marginTop: shown ? 12 : 0 }}>
        {shown && (
          <>
            <Pill said={shown.said} />
            <p style={{ margin: '8px 0 0', fontSize: 'var(--fs-sm)', color: 'var(--text-body)' }}>{shown.why}</p>
            {said.rewritten !== null && <p style={{ margin: '8px 0 0', fontFamily: 'var(--font-mono)', fontSize: 'var(--fs-xs)', overflowWrap: 'anywhere' }}>{said.rewritten || '(nothing is left)'}</p>}
          </>
        )}
      </div>
      {error && <Failed>{`Could not check it: ${error}.`}</Failed>}
    </Card>
  );
}
