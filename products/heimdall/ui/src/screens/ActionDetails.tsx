import * as React from 'react';
import type { HeimdallExecution } from '@midgard/sdk';

/** What executing does, in the words of whoever decides or is about to press it. */
export function consequence(at: HeimdallExecution): string {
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

/** An action's type, receiver, values and proposer: the same block for whoever
 *  authorises it and whoever executes it. [RF-H-4] [NFR-AI-1] */
export function ActionDetails({ at, more = [] }: { at: HeimdallExecution; more?: [string, string][] }) {
  const details: [string, string][] = [
    ['Action', at.actionType],
    ['Receiver', at.receiver ?? (at.mode === 'note' ? 'Heimdall' : '—')],
    ...Object.entries(at.params),
    ['Proposed by', at.proposer ?? '—'],
    ...more,
  ];
  return (
    <dl style={{ margin: 0, display: 'grid', gridTemplateColumns: 'auto 1fr', gap: '6px 14px', fontSize: 'var(--fs-xs)' }}>
      {details.map(([name, value], i) => (
        <React.Fragment key={i}>
          <dt style={{ color: 'var(--text-muted)' }}>{name}</dt>
          <dd style={{ margin: 0, fontFamily: 'var(--font-mono)', color: 'var(--text-body)', overflowWrap: 'anywhere' }}>{value}</dd>
        </React.Fragment>
      ))}
    </dl>
  );
}
