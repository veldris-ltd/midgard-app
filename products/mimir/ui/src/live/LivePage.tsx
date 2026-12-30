import * as React from 'react';
import { StatusPill } from '@midgard/design-system';
import { useAsync, useGateway, type AsyncState } from '@midgard/ui-shared';
import type { MimirGateway, MimirReads, SharedRead } from '@midgard/sdk';
import type { Said } from './facts';

/* What Mimir's screens share when signed in to a server. [AC-M-4] */

type Shared = 'turns' | 'checks' | 'model';
type View<K extends Shared> = MimirReads[K] extends SharedRead<infer T> ? T : never;

export function useReads(): MimirReads {
  const { reads } = useGateway<MimirGateway>();
  if (!reads) throw new Error('this console is not signed in to a server');
  return reads;
}

/** One of the server's reads, shared by the screens for a few seconds; `reload` asks the
 *  server again. */
export function useMimirRead<K extends Shared>(which: K): AsyncState<View<K>> {
  const reads = useReads();
  const state = useAsync<View<K>>(() => reads[which].read() as Promise<View<K>>, [which]);
  const { reload } = state;
  const again = React.useCallback(() => {
    reads[which].forget();
    reload();
  }, [reads, which, reload]);
  return { ...state, reload: again };
}

export const Pill = ({ said: [status, label] }: { said: Said }) => <StatusPill status={status} pulse={false} label={label} />;

/** A sentence under a heading. */
export const Note = ({ children }: { children: React.ReactNode }) => (
  <p style={{ margin: 0, maxWidth: 720, fontSize: 'var(--fs-sm)', color: 'var(--text-body)', lineHeight: 1.6 }}>{children}</p>
);

export const Heading = ({ children }: { children: React.ReactNode }) => <h2 style={{ fontSize: 'var(--fs-h4)', margin: 0 }}>{children}</h2>;

/** Why something the user asked for did not happen. */
export const Failed = ({ children }: { children: React.ReactNode }) => (
  <div role="alert" style={{ fontSize: 'var(--fs-sm)', color: 'var(--danger)' }}>{children}</div>
);

export const Grid = ({ children }: { children: React.ReactNode }) => (
  <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fit, minmax(170px, 1fr))', gap: 12 }}>{children}</div>
);
