import * as React from 'react';
import { Button, Icon } from '@midgard/design-system';
import { useAsync, useGateway, type AsyncState } from './DataProvider';
import { clock } from './when';

/* What the screens of a console connected to one shared read are made of: the read, when
 * it was made, and a button to make it again. They do not refresh by themselves: every
 * read is one more signed row in a server's ledger. [AC-M-4] */

interface Shared<T> {
  read(): Promise<T>;
  forget(): void;
}

/** The console's one read, and how to ask the server again. */
export function useSharedRead<T>(): AsyncState<T> {
  const client = useGateway<Shared<T>>();
  const state = useAsync<T, Shared<T>>((c) => c.read(), []);
  const { reload } = state;
  const again = React.useCallback(() => {
    client.forget();
    reload();
  }, [client, reload]);
  return { ...state, reload: again };
}

/** When what is shown was read, and the button to read again. */
function ReadAt({ state }: { state: AsyncState<{ now: number }> }) {
  return (
    <div style={{ display: 'flex', alignItems: 'center', gap: 12 }}>
      <span role="status" style={{ fontFamily: 'var(--font-mono)', fontSize: 'var(--fs-xs)', color: 'var(--text-muted)' }}>
        {state.loading ? 'Reading…' : state.data ? `As at ${clock(state.data.now, Date.now() / 1000)}` : ''}
      </span>
      <Button variant="secondary" size="sm" disabled={state.loading} onClick={state.reload} iconLeft={<Icon name="refresh-cw" size={14} />}>Refresh</Button>
    </div>
  );
}

/** Names and values, one a line; a value that is not known is a dash. */
export function Facts({ rows }: { rows: readonly (readonly [string, React.ReactNode])[] }) {
  return (
    <dl style={{ margin: 0 }}>
      {rows.map(([name, value]) => (
        <div key={name} style={{ display: 'flex', gap: 10, padding: '7px 0', borderBottom: '1px solid var(--divider)', fontSize: 'var(--fs-xs)' }}>
          <dt style={{ color: 'var(--text-muted)', width: 104, flex: 'none' }}>{name}</dt>
          <dd style={{ margin: 0, minWidth: 0, fontFamily: 'var(--font-mono)', color: 'var(--text-body)', overflowWrap: 'anywhere' }}>{value ?? '—'}</dd>
        </div>
      ))}
    </dl>
  );
}

/** A screen's heading: its title, its figures, and when they were read. */
export function LiveHead({ title, state, children }: {
  title: string;
  state: AsyncState<{ now: number }>;
  children?: React.ReactNode;
}) {
  return (
    <div style={{ display: 'flex', alignItems: 'flex-end', gap: '12px 24px', flexWrap: 'wrap' }}>
      <h1 style={{ fontSize: 'var(--fs-h3)', margin: 0 }}>{title}</h1>
      <div style={{ flex: 1 }} />
      {children}
      <ReadAt state={state} />
    </div>
  );
}
