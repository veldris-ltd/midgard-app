import * as React from 'react';
import { Card } from '@midgard/design-system';
import type { PlatformView } from './platformView';

/* PlatformNotice — what a platform page says in place of its figures when it has none:
 * that its subsystem is not connected, or why the read failed. `children` says what this
 * page would show and where to look meanwhile. Nothing while loading, or when there are
 * examples to show. [AC-M-4] */
export function PlatformNotice({ view, error, children }: { view: PlatformView; error: Error | null; children: React.ReactNode }) {
  if (view === 'failed') {
    return (
      <div
        role="alert"
        style={{ padding: '12px 14px', background: 'var(--surface-inset)', border: '1px solid var(--danger)', borderRadius: 'var(--radius-md)', fontFamily: 'var(--font-mono)', fontSize: 'var(--fs-xs)', color: 'var(--danger)', overflowWrap: 'anywhere' }}
      >
        {error?.message ?? 'The gateway gave no answer.'}
      </div>
    );
  }
  if (view !== 'not-connected') return null;
  return (
    <Card>
      <h2 style={{ fontSize: 'var(--fs-h4)' }}>Not connected yet</h2>
      <p style={{ margin: '6px 0 0', maxWidth: 640, fontSize: 'var(--fs-sm)', color: 'var(--text-body)', lineHeight: 1.6 }}>{children}</p>
    </Card>
  );
}
