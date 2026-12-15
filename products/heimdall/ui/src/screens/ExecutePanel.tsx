import * as React from 'react';
import { Button, Card, Icon, Input } from '@midgard/design-system';
import { useGateway } from '@midgard/ui-shared';
import { isHeimdallActor } from '@midgard/sdk';
import type { HeimdallExecution, HeimdallGateway, HeimdallWorkflow } from '@midgard/sdk';

const LABEL: React.CSSProperties = { fontFamily: 'var(--font-mono)', fontSize: 10, letterSpacing: '0.08em' };
const NOTE: React.CSSProperties = { margin: 0, fontSize: 'var(--fs-xs)', color: 'var(--text-muted)', lineHeight: 1.55 };

/** What executing does, in the words of whoever is about to press it. */
function consequence(at: HeimdallExecution): string {
  switch (at.mode) {
    case 'direct':
      return `${at.receiver ?? 'The receiver'} will act at once. Heimdall cannot stop it after that.`;
    case 'handoff':
      return `${at.receiver ?? 'The receiver'} will be handed this order, and its own people decide what to do.`;
    case 'note':
      return 'The note will show on the tracks this action cites. Nothing is sent.';
    case null:
      return 'Nothing is set up to carry out this type of action.';
  }
}

function clock(seconds: number): string {
  return new Date(seconds * 1000).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', second: '2-digit' });
}

/** The current time in Unix seconds, ticking while `on`. */
function useNow(on: boolean): number {
  const [now, setNow] = React.useState(() => Date.now() / 1000);
  React.useEffect(() => {
    if (!on) return undefined;
    setNow(Date.now() / 1000);
    const timer = setInterval(() => setNow(Date.now() / 1000), 1000);
    return () => clearInterval(timer);
  }, [on]);
  return now;
}

/**
 * Carry out an authorised action: what will happen, to whom and with what values, then
 * two presses. Its proposer cannot. One that was sent with no receipt offers to ask
 * again, which never acts twice. heimdall-feed enforces all of it. Give it the
 * workflow's id as its `key`, so a confirmation never carries over to another action.
 * [RF-H-4] [FR-H-5] [NFR-AI-1]
 */
export function ExecutePanel({ workflow, at, heldBy, onChanged }: {
  workflow: HeimdallWorkflow;
  at: HeimdallExecution;
  heldBy: string | null;
  onChanged: () => void;
}) {
  const gateway = useGateway<HeimdallGateway>();
  const [confirming, setConfirming] = React.useState(false);
  const [busy, setBusy] = React.useState(false);
  const [code, setCode] = React.useState('');
  const [error, setError] = React.useState<string | null>(null);
  const now = useNow(at.state === 'ready');

  const execute = async () => {
    setBusy(true);
    setError(null);
    try {
      const r = await gateway.executeWorkflow(workflow.id, code.trim() || undefined);
      if (!r.succeeded) setError(r.detail);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setCode('');
      setConfirming(false);
      setBusy(false);
      onChanged();
    }
  };

  const params = Object.entries(at.params);
  const details: [string, string][] = [
    ['Receiver', at.receiver ?? (at.mode === 'note' ? 'Heimdall' : '—')],
    ...params,
    ['Proposed by', at.proposer ?? '—'],
    ...(at.state === 'ready' && at.until !== null ? [['Authorised until', clock(at.until)] as [string, string]] : []),
    ...(at.outcome ? [['Outcome', at.outcome] as [string, string]] : []),
  ];

  const mine = isHeimdallActor(gateway.policy().subject, at.proposer);
  const held = heldBy !== null && at.mode !== 'note';
  const lapsed = at.state === 'ready' && at.until !== null && now >= at.until;
  const blocked =
    at.mode === null ? consequence(at)
    : mine ? 'You proposed this action, so someone else must execute it.'
    : held ? `Every order is held by ${heldBy}.`
    : lapsed ? 'The authorisation has expired: it must be authorised again.'
    : null;
  const open = at.state === 'ready' || at.state === 'unconfirmed';
  const asking = at.state === 'unconfirmed';
  const tone = at.state === 'done' ? 'var(--secure)' : at.state === 'failed' ? 'var(--danger)' : 'var(--warn)';
  const title = {
    ready: 'AUTHORISED · NOT YET CARRIED OUT',
    expired: 'AUTHORISATION EXPIRED',
    unconfirmed: 'SENT · NO RECEIPT YET',
    done: at.mode === 'handoff' ? 'HANDED OVER' : 'CARRIED OUT',
    failed: 'FAILED',
  }[at.state];

  return (
    <Card size="sm" style={{ borderColor: tone }}>
      <section aria-label="Execution" style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
        <div style={{ ...LABEL, color: tone, display: 'flex', alignItems: 'center', gap: 8 }}>
          <Icon name={at.state === 'done' ? 'shield-check' : 'clock'} size={15} color={tone} />
          {title}
        </div>
        <dl style={{ margin: 0, display: 'grid', gridTemplateColumns: 'auto 1fr', gap: '6px 14px', fontSize: 'var(--fs-xs)' }}>
          {details.map(([name, value]) => (
            <React.Fragment key={name}>
              <dt style={{ color: 'var(--text-muted)' }}>{name}</dt>
              <dd style={{ margin: 0, fontFamily: 'var(--font-mono)', color: 'var(--text-body)', overflowWrap: 'anywhere' }}>{value}</dd>
            </React.Fragment>
          ))}
        </dl>
        {open && blocked && <p role="status" style={{ ...NOTE, color: 'var(--warn)' }}>{blocked}</p>}
        {open && !blocked && (
          <>
            <p style={NOTE}>
              {asking
                ? 'The order may have been acted on. Asking again never makes it act twice.'
                : consequence(at)}
            </p>
            <Input
              label="Authenticator code"
              hint="Approvers: enter the 6-digit code your app shows now. Operators: leave this empty."
              value={code}
              onChange={(ev) => setCode(ev.target.value.replace(/\D/g, '').slice(0, 8))}
              inputMode="numeric"
              autoComplete="one-time-code"
              mono
              fullWidth
            />
            {asking ? (
              <Button fullWidth disabled={busy} onClick={() => void execute()}>{busy ? 'Asking…' : 'Ask for the receipt'}</Button>
            ) : confirming ? (
              <div style={{ display: 'flex', gap: 8 }}>
                <Button style={{ flex: 1 }} disabled={busy} onClick={() => void execute()}>{busy ? 'Executing…' : `Confirm ${at.actionType}`}</Button>
                <Button variant="secondary" disabled={busy} onClick={() => setConfirming(false)}>Cancel</Button>
              </div>
            ) : (
              <Button fullWidth onClick={() => setConfirming(true)}>Execute…</Button>
            )}
          </>
        )}
        {error && <div role="alert" style={{ fontSize: 'var(--fs-xs)', color: 'var(--danger)', overflowWrap: 'anywhere' }}>{error}</div>}
      </section>
    </Card>
  );
}
