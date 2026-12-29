/* @midgard/sdk — the Midgard TypeScript SDK.
 *
 * A typed domain model plus a single transport seam (`GatewayClient`). The UI
 * depends only on the interface; `HttpGateway` backs it against the enclosure edge.
 * The in-memory mocks and their fixtures are not here: they are the separate entry
 * `@midgard/sdk/mock`, which a console loads by dynamic import in mock mode only, so
 * an http build never bundles them. [VLD-ANB-MIDGARD-0086] [AC-25.2] */

export * from './types';
export type { GatewayClient } from './client';
export { HumanGateRequiredError, GatewayError } from './errors';
export { createHttpGateway } from './http/HttpGateway';
export type { HttpGatewayOptions } from './http/HttpGateway';
export { createHeimdallHttpGateway } from './http/HeimdallHttp';
export type { HeimdallHttpOptions } from './http/HeimdallHttp';
export { createMimirHttpGateway } from './http/MimirHttp';
export type { MimirHttpOptions } from './http/MimirHttp';
export type {
  MimirCheckResult,
  MimirChecksView,
  MimirEvalsRun,
  MimirModelStatus,
  MimirModelView,
  MimirReads,
  MimirStop,
  MimirTurnRecord,
  MimirTurnsView,
  MimirVerdict,
} from './http/MimirReads';
export { createBifrostHttpGateway } from './http/BifrostHttp';
export type {
  FleetChannel,
  FleetDrift,
  FleetInstallation,
  FleetKillSwitch,
  FleetRollout,
  FleetView,
} from './http/BifrostHttp';
export { createForgeHttpGateway } from './http/ForgeHttp';
export type { ForgeJobReport, ForgeRun, ForgeView } from './http/ForgeHttp';
export { createServerHttpGateway } from './http/ServerHttp';
export type { ServerCall, ServerReads, ServerView } from './http/ServerHttp';
export type { SharedRead, SharedReadOptions } from './http/sharedRead';
export { createAdminHttpGateway } from './http/AdminHttp';
export type { AdminHttpOptions } from './http/AdminHttp';
export {
  activate,
  arriveAt,
  health,
  leaveFor,
  login,
  logout,
  microsoftFinish,
  microsoftOrganisations,
  microsoftStart,
  installedApps,
  networkState,
  whoami,
  sessionPolicy,
} from './http/login';
export { assertSafeBaseUrl, gatewayBaseUrl, DEFAULT_GATEWAY_URL } from './http/baseUrl';
export type {
  ActivationDetails,
  LoginCredentials,
  LoginResult,
  MicrosoftAnswer,
  MicrosoftOrganisation,
  NetworkState,
  Session,
} from './http/login';

// Per-product gateway slices (one interface and its domain types each; the mocks are
// in @midgard/sdk/mock). All symbols are product-prefixed to avoid collisions across
// the shared barrel.
export * from './products/forge';
export * from './products/mimir';
export * from './products/bifrost';
export * from './products/heimdall';
export * from './products/heimdallPicture';
export * from './products/heimdallOrders';
export * from './products/admin';
export * from './products/adminBreakGlass';
export * from './products/clients';
