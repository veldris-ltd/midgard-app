import * as React from 'react';
import { useNavigate } from 'react-router'; // v7, one router package [AC-P4.2]
import { AccountMenu, ConsoleShell, ModeToggle, type ConsoleShellProps } from '@midgard/ui-shared';

/* Router-aware wrapper around the shared ConsoleShell: injects `onNavigate` so
 * sidenav selection drives react-router instead of a full page load. Every
 * Heimdall screen renders through this, passing its own `active`, `context`,
 * `toolbar`, and inspector `aside`; the colour mode and account are on all of them. */
export type ConsolePageProps = Omit<ConsoleShellProps, 'product' | 'onNavigate'>;

export function ConsolePage({ toolbar, ...props }: ConsolePageProps) {
  const navigate = useNavigate();
  const onNavigate = React.useCallback((href: string) => navigate(href), [navigate]);
  return <ConsoleShell product="heimdall" onNavigate={onNavigate} {...props} toolbar={<>{toolbar}<ModeToggle /><AccountMenu /></>} />;
}
