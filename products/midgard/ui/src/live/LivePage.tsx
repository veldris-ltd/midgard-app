import * as React from 'react';
import { Card, StatusPill } from '@midgard/design-system';
import { useAsync, useGateway, type AsyncState } from '@midgard/ui-shared';
import { GatewayError, type ServerReads, type SharedRead } from '@midgard/sdk';
import { ConsolePage, type ConsolePageProps } from '../app/ConsolePage';
import { ConsoleToolbar } from '../app/ConsoleToolbar';
import { readConnected, type Said } from './facts';

/** A platform page of a console signed in to a server. [AC-M-4] */
export function LivePage(props: Omit<ConsolePageProps, 'toolbar'>) {
  return <ConsolePage asideWidth={350} {...props} toolbar={<ConsoleToolbar />} />;
}

type View<K extends keyof ServerReads> = ServerReads[K] extends SharedRead<infer T> ? T : never;

/** One of the server's reads, shared by the pages for a few seconds; `reload` asks the
 *  server again. A product is asked only when the server says it is connected: a request
 *  for one that is not is a failure in the server's own figures. */
export function useServerRead<K extends keyof ServerReads>(which: K): AsyncState<View<K>> {
  const { reads } = useGateway();
  const state = useAsync<View<K>>(async () => {
    if (!reads) throw new Error('this console is not signed in to a server');
    const answer = await readConnected(reads, which);
    // As the server itself would say it, had it been asked.
    if (answer === null) throw new GatewayError(503, 'it is not connected to this server');
    return answer as View<K>;
  }, [which]);
  const { reload } = state;
  const again = React.useCallback(() => {
    reads?.server.forget();
    reads?.[which].forget();
    reload();
  }, [reads, which, reload]);
  return { ...state, reload: again };
}

/** Whether the server answered that it has nothing connected to read from, which is not a
 *  failure. */
export const absent = (state: AsyncState<unknown>): boolean => state.error instanceof GatewayError && state.error.status === 503;

/** What to say when it did. */
export function Absent({ title, children }: { title: string; children: React.ReactNode }) {
  return (
    <Card>
      <h2 style={{ fontSize: 'var(--fs-h4)' }}>{title}</h2>
      <p style={{ margin: '6px 0 0', maxWidth: 640, fontSize: 'var(--fs-sm)', color: 'var(--text-body)', lineHeight: 1.6 }}>{children}</p>
    </Card>
  );
}

export const Pill = ({ said: [status, label] }: { said: Said }) => <StatusPill status={status} pulse={false} label={label} />;

/** A sentence under a heading. */
export const Note = ({ children }: { children: React.ReactNode }) => (
  <p style={{ margin: 0, maxWidth: 720, fontSize: 'var(--fs-sm)', color: 'var(--text-body)', lineHeight: 1.6 }}>{children}</p>
);
