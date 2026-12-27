import * as React from 'react';

/** What to say under a list: that it is being read, that it could not be (so an outage
 *  never looks like an empty enclosure), or that it is empty. `what` names the list, as
 *  in "the feeds". */
export function ReadState({ state, count, what, empty }: {
  state: { loading: boolean; error: Error | null; data: unknown };
  count: number;
  what: string;
  empty: string;
}) {
  if (state.error) {
    return (
      <div role="alert" style={{ padding: '12px 4px', fontSize: 'var(--fs-sm)', color: 'var(--danger)' }}>
        {`Could not read ${what}: ${state.error.message}.`}{state.data !== null && ' What is shown may be out of date.'}
      </div>
    );
  }
  const text = state.data === null ? (state.loading ? 'Loading…' : null) : count === 0 ? empty : null;
  return text === null ? null : (
    <div role="status" style={{ padding: '12px 4px', fontSize: 'var(--fs-sm)', color: 'var(--text-muted)' }}>{text}</div>
  );
}

/** Read again every `ms`; `null` to read once. */
export function useRefresh(reload: () => void, ms: number | null): void {
  React.useEffect(() => {
    if (ms === null) return undefined;
    const timer = setInterval(reload, ms);
    return () => clearInterval(timer);
  }, [reload, ms]);
}
