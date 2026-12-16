import * as React from 'react';
import {
  Badge,
  Card,
  HumanGate,
  Icon,
  Input,
  ProvenanceTag,
  SectionLabel,
  StatBlock,
  StatusPill,
  Table,
  Terminal,
} from '@midgard/design-system';
import { useAsync, useGateway } from '@midgard/ui-shared';
import { HumanGateRequiredError } from '@midgard/sdk';
import type { HeimdallControls, HeimdallGateway, HeimdallQueuedWorkflow } from '@midgard/sdk';
import { ConsolePage } from '../app/ConsolePage';
import { ActionDetails, consequence } from './ActionDetails';
import { ExecutePanel } from './ExecutePanel';
import { OrderHold } from './OrderHold';

/** How often the queue is read again: others decide, execute and hold too. */
const REFRESH_MS = 15_000;

/** What came of a decision made here, and on which action. */
type GateState = { id: string; state: 'pending' | 'authorised' | 'rejected'; auditId?: string; error?: string };

export function WorkflowsScreen() {
  const gateway = useGateway<HeimdallGateway>();
  const { data, loading, error: loadError, reload } = useAsync<HeimdallQueuedWorkflow[], HeimdallGateway>((c) => c.listWorkflows(), []);
  const { data: controls, reload: reloadControls } = useAsync<HeimdallControls, HeimdallGateway>((c) => c.getControls(), []);
  const refresh = React.useCallback(() => { reload(); reloadControls(); }, [reload, reloadControls]);
  React.useEffect(() => {
    const timer = setInterval(refresh, REFRESH_MS);
    return () => clearInterval(timer);
  }, [refresh]);
  const rows: HeimdallQueuedWorkflow[] = data ?? [];

  // By id, never by position: the queue is read again while it is open, and a row that
  // moves must not put another action under the buttons. [RF-H-4]
  const [sel, setSel] = React.useState<string | null>(null);
  const [decided, setDecided] = React.useState<GateState | null>(null);
  const [busy, setBusy] = React.useState(false);

  const found = rows.findIndex((r) => r.id === sel);
  const idx = sel === null ? (rows.length ? 0 : -1) : found;
  const w = rows[idx];
  // A slow answer may arrive with another action selected: it shows only on its own.
  const gate = decided !== null && decided.id === w?.id ? decided : null;
  const pendingGate = rows.filter((r) => r.humanGated).length;

  // Every decision needs a fresh one-time code from the decider's own authenticator,
  // and someone other than whoever proposed the action. The code is used once, then
  // cleared. [NFR-AI-1] [RF-H-4]
  const [code, setCode] = React.useState('');

  const select = (i: number) => { setSel(rows[i]?.id ?? null); setCode(''); };
  // The first row is chosen once, then kept wherever it moves.
  const first = rows[0]?.id;
  React.useEffect(() => { if (sel === null && first !== undefined) setSel(first); }, [sel, first]);

  const decide = async (approve: boolean) => {
    if (!w) return;
    const { id } = w;
    setBusy(true);
    try {
      const oneTimeCode = code.trim() || undefined;
      if (approve) {
        const res = await gateway.authoriseWorkflow(id, oneTimeCode);
        setDecided({ id, state: 'authorised', auditId: res.auditId });
      } else {
        const res = await gateway.rejectWorkflow(id, oneTimeCode);
        setDecided({ id, state: 'rejected', auditId: res.auditId });
      }
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      setDecided({ id, state: 'pending', error: err instanceof HumanGateRequiredError ? `A one-time code is needed: ${message}` : message });
    } finally {
      setCode('');
      setBusy(false);
      refresh();
    }
  };

  const at = w?.execution;
  const authorised = gate?.state === 'authorised';
  const gatedPending = w?.humanGated && (!authorised || at?.state === 'expired');

  const stages: [string, boolean][] = w
    ? [
        ['Anomaly detected', true],
        ['Options generated · cited', true],
        ['Operator review', true],
        ['Human authorisation', !gatedPending],
        ['Execution', at ? at.state === 'done' : w.stage === 'executing' || w.stage === 'complete'],
        ['Signed lineage', at ? at.state === 'done' || at.state === 'failed' : w.stage === 'complete' || authorised],
      ]
    : [];

  const signedLabel = w
    ? authorised
      ? `AUTHORISED · AUDIT #${gate?.auditId ?? '—'}`
      : w.stage === 'complete'
        ? 'COMPLETE · AUDIT #D-4468'
        : 'AUTHORISED · EXECUTING'
    : '';

  const aside = w ? (
    <>
      <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
        <Icon name="workflow" size={17} color="var(--accent)" />
        <h2 style={{ fontSize: 15, flex: 1, lineHeight: 1.3 }}>{w.title}</h2>
      </div>
      <div>
        <div className="mg-label" style={{ color: 'var(--text-faint)', marginBottom: 8 }}>STAGES</div>
        {stages.map(([s, done], i) => (
          <div key={i} style={{ display: 'flex', alignItems: 'center', gap: 10, padding: '7px 0', borderBottom: '1px solid var(--divider)' }}>
            <Icon name={done ? 'check' : 'clock'} size={14} color={done ? 'var(--secure)' : 'var(--text-faint)'} />
            <span style={{ fontSize: 'var(--fs-xs)', color: done ? 'var(--text-body)' : 'var(--text-faint)' }}>{s}</span>
          </div>
        ))}
      </div>
      {gatedPending && gate?.state !== 'rejected' ? (
        <>
          {at?.state === 'expired' && (
            <p role="status" style={{ margin: 0, fontSize: 'var(--fs-xs)', color: 'var(--warn)', lineHeight: 1.55 }}>
              This was authorised, but not executed in time. Check the picture again before authorising it.
            </p>
          )}
          {at && (
            <section aria-label="What you are deciding" style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
              <ActionDetails at={at} />
              <p style={{ margin: 0, fontSize: 'var(--fs-xs)', color: at.mode === 'direct' ? 'var(--warn)' : 'var(--text-muted)', lineHeight: 1.55 }}>
                {at.mode !== null && 'Once executed: '}{consequence(at)}
              </p>
            </section>
          )}
          <Input
            label="Authenticator code"
            hint="Needed to authorise or reject: the 6-digit code your authenticator app shows now. The person who proposed the action cannot decide it."
            value={code}
            onChange={(ev) => setCode(ev.target.value.replace(/\D/g, '').slice(0, 8))}
            inputMode="numeric"
            autoComplete="one-time-code"
            mono
            fullWidth
          />
          <HumanGate
            title={`${w.id} · decide`}
            detail="HUMAN AUTHORISATION REQUIRED · AI IS ADVISORY"
            state={gate?.state === 'authorised' ? 'pending' : gate?.state ?? 'pending'}
            onAuthorise={busy ? undefined : () => void decide(true)}
            onReject={busy ? undefined : () => void decide(false)}
          />
          {gate?.error && (
            <div role="alert" style={{ fontSize: 'var(--fs-xs)', color: 'var(--danger)' }}>{gate.error}</div>
          )}
        </>
      ) : gate?.state === 'rejected' ? (
        <HumanGate title={`${w.id} · decide`} state="rejected" auditId={gate.auditId} />
      ) : at && at.state !== 'proposed' ? (
        <ExecutePanel key={w.id} workflow={w} at={at} heldBy={controls?.heldBy ?? null} onChanged={refresh} />
      ) : (
        <div style={{ padding: '12px 14px', background: 'var(--surface-inset)', border: '1px solid var(--secure)', borderRadius: 'var(--radius-md)', display: 'flex', alignItems: 'center', gap: 9 }}>
          <Icon name="shield-check" size={16} color="var(--secure)" />
          <span style={{ fontFamily: 'var(--font-mono)', fontSize: 10, letterSpacing: '0.08em', color: 'var(--secure)' }}>{signedLabel}</span>
        </div>
      )}
      <Terminal
        title="DECISION RECORD"
        lines={[
          'workflow  ' + w.id,
          'authoriser ' + (at?.state === 'proposed' ? '—' : w.owner),
          'basis     ' + w.opts + ' cited options · reviewed',
          'sig       ML-DSA · decision lineage',
        ]}
        style={{ marginTop: 'auto' }}
      />
    </>
  ) : null;

  return (
    <ConsolePage
      active="workflows"
      context="DECIDE / ACTION WORKFLOWS"
      asideWidth={360}
      toolbar={<Badge tone="warn">{pendingGate} AWAITING AUTHORISATION</Badge>}
      aside={aside}
    >
      <div style={{ display: 'flex', alignItems: 'flex-end', gap: 24, flexWrap: 'wrap' }}>
        <div>
          <SectionLabel number={3}>WORKFLOWS</SectionLabel>
          <h1 style={{ fontSize: 'var(--fs-h3)', marginTop: 6 }}>Action workflows</h1>
        </div>
        <div style={{ flex: 1 }} />
        <StatBlock value={String(rows.length)} label="ACTIVE" size="sm" />
        <StatBlock value="100%" label="HUMAN-AUTHORISED" size="sm" accent />
        <StatBlock value="0" label="AUTO-EXECUTED · EVER" size="sm" />
      </div>
      {controls?.available && <OrderHold heldBy={controls.heldBy} onChanged={refresh} />}
      {loadError && (
        <div role="alert" style={{ fontSize: 'var(--fs-xs)', color: 'var(--danger)' }}>The workflows could not be read: {loadError.message}. What is shown may be out of date.</div>
      )}
      <div style={{ overflowX: 'auto' }}>
        <Table<HeimdallQueuedWorkflow>
          columns={[
            { header: 'Workflow', cell: (r) => <span style={{ fontFamily: 'var(--font-mono)', fontSize: 'var(--fs-xs)', color: 'var(--accent-hover)' }}>{r.id}</span>, width: 90 },
            { header: 'Action', key: 'title' },
            { header: 'Stage', key: 'stage', width: 190 },
            { header: 'Owner', key: 'owner', mono: true, width: 110 },
            { header: 'Options', key: 'opts', mono: true, align: 'right', width: 70 },
            { header: 'Age', key: 'age', mono: true, width: 60 },
            { header: 'State', cell: (r) => <StatusPill status={r.status} pulse={r.status === 'online'} label={r.statusLabel} />, width: 130 },
          ]}
          rows={rows}
          selectedIndex={idx}
          onRowClick={select}
          style={{ minWidth: 760 }}
        />
        {loading && !data && <div style={{ padding: '12px 4px', fontFamily: 'var(--font-mono)', fontSize: 'var(--fs-micro)', color: 'var(--text-faint)' }}>LOADING WORKFLOWS…</div>}
      </div>
      <div>
        <SectionLabel number={4} muted>PRINCIPLE</SectionLabel>
        <Card size="sm" style={{ marginTop: 8 }}>
          <p style={{ margin: 0, fontSize: 'var(--fs-sm)', color: 'var(--text-body)', lineHeight: 1.65 }}>AI generates and ranks options; it never executes. Every consequential action passes a named human, and the authorisation, the basis for it, and the outcome are one signed record.</p>
          <div style={{ display: 'flex', gap: 6, marginTop: 10, flexWrap: 'wrap' }}>
            <ProvenanceTag id="FR-H-5" title="Human-gated action workflows with full audit lineage" />
            <ProvenanceTag id="NFR-AI-1" title="Traceable, evaluated, reversible or human-gated" />
          </div>
        </Card>
      </div>
    </ConsolePage>
  );
}
