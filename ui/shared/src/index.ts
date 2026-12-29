/* @midgard/ui-shared — the shared console frame + data seam wiring.
 *
 * Built on @midgard/design-system (components/tokens) and @midgard/sdk (the
 * GatewayClient). Product consoles compose `ConsoleShell` + screens and read
 * data through the `DataProvider` hooks. */

export { ConsoleShell } from './ConsoleShell';
export type { ConsoleShellProps } from './ConsoleShell';
export { NAV } from './nav';
export type { NavConfig, NavItem, NavSection, Seal, SealKind, ConsoleProduct } from './nav';
export { useMedia, Scrim, PanelHandle } from './responsive';
export type { PanelHandleProps } from './responsive';
export { DataProvider, useGateway, useAsync, useAuditStream } from './DataProvider';
export type { AsyncState } from './DataProvider';
export { ReadState, useRefresh } from './ReadState';
export { useSharedRead, Facts, LiveHead } from './LiveRead';
export { ago, clock, span } from './when';
export { AuthGate, useSession } from './AuthGate';
export type { AuthGateProps, InstalledApp, SessionIdentity } from './AuthGate';
export { AppSwitcher } from './AppSwitcher';
export type { WebApp } from './apps';
export { DemonstrationBanner, DEMONSTRATION_NOTICE } from './DemonstrationBanner';
export { AccountMenu } from './AccountMenu';
export { ModeToggle } from './ModeToggle';
export { useResolvedMode } from './useResolvedMode';
export { CoreAppBar, CORE_APP_BAR_HEIGHT, CORE_CONSOLES } from './CoreAppBar';
export type { CoreAppBarProps, CoreChips } from './CoreAppBar';
