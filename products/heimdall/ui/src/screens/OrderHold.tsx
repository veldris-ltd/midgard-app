import * as React from 'react';
import { Button, Icon, Input } from '@midgard/design-system';
import { useGateway } from '@midgard/ui-shared';
import { isHeimdallActor } from '@midgard/sdk';
import type { HeimdallGateway } from '@midgard/sdk';

/**
 * The hold on outgoing orders. Holding is the safe direction, so it is one press with
 * nothing to confirm; releasing takes someone other than who held them, with a
 * one-time code. [RF-H-4] [FR-H-5]
 */
export function OrderHold({ heldBy, onChanged }: { heldBy: string | null; onChanged: () => void }) {
  const gateway = useGateway<HeimdallGateway>();
  const [busy, setBusy] = React.useState(false);
  const [code, setCode] = React.useState('');
  const [error, setError] = React.useState<string | null>(null);
  // What was already under way when this person held orders: it cannot be recalled.
  const [underWay, setUnderWay] = React.useState<string[]>([]);

  const run = async (change: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await change();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setCode('');
      setBusy(false);
      onChanged();
    }
  };

  const mine = isHeimdallActor(gateway.policy().subject, heldBy);
  const held = heldBy !== null;
  return (
    <section
      aria-label="Outgoing orders"
      style={{ padding: '12px 14px', background: 'var(--surface-inset)', border: `1px solid ${held ? 'var(--danger)' : 'var(--border)'}`, borderRadius: 'var(--radius-md)', display: 'flex', alignItems: 'center', gap: 14, flexWrap: 'wrap' }}
    >
      <Icon name={held ? 'lock' : 'shield-check'} size={17} color={held ? 'var(--danger)' : 'var(--text-muted)'} />
      <div role="status" style={{ flex: '1 1 260px', fontSize: 'var(--fs-sm)', color: 'var(--text-body)', lineHeight: 1.5 }}>
        {!held ? 'Authorised orders can leave Heimdall.' : (
          <>
            <strong>Every order is held by {heldBy}.</strong>{' '}
            {mine ? 'Someone else must release them.' : 'Nothing leaves Heimdall until they are released.'}
          </>
        )}
      </div>
      {!held ? (
        <Button size="sm" variant="secondary" disabled={busy} onClick={() => void run(async () => setUnderWay((await gateway.holdOrders()).executing))}>Hold all orders</Button>
      ) : !mine && (
        <form
          style={{ display: 'flex', alignItems: 'flex-end', gap: 8 }}
          onSubmit={(ev) => { ev.preventDefault(); void run(() => gateway.releaseOrders(code.trim() || undefined)); }}
        >
          <Input
            label="Authenticator code"
            size="sm"
            value={code}
            onChange={(ev) => setCode(ev.target.value.replace(/\D/g, '').slice(0, 8))}
            inputMode="numeric"
            autoComplete="one-time-code"
            mono
            style={{ width: 170 }}
          />
          <Button size="sm" type="submit" disabled={busy || code.length < 6}>Release orders</Button>
        </form>
      )}
      {held && underWay.length > 0 && (
        <div role="alert" style={{ flexBasis: '100%', fontSize: 'var(--fs-xs)', color: 'var(--warn)', lineHeight: 1.5 }}>
          May already have been sent, and cannot be recalled: {underWay.join(', ')}. Check the equipment. Any marked above your clearance are not listed.
        </div>
      )}
      {error && <div role="alert" style={{ flexBasis: '100%', fontSize: 'var(--fs-xs)', color: 'var(--danger)' }}>{error}</div>}
    </section>
  );
}
