/* @midgard/sdk/core — the consoles' gateways over the client core, for a native shell
 * whose host owns the core (the Windows client, clients/shells/desktop-tauri).
 *
 * Kept out of the main entry, as `@midgard/sdk/mock` is: a console imports it with
 * `await import('@midgard/sdk/core')` only when it is built for the app
 * (`VITE_GATEWAY=core`), so a web build never carries it. [FR-C-1] [DD-6] [RF-CL-5] */

export { CoreSession, clearanceOf, openCoreSession, tauriInvoke, AUDIT_POLL_MS } from './session';
export type { CoreInvoke, CorePersona, CoreRow } from './session';
export {
  AdminCore,
  BifrostCore,
  ForgeCore,
  HeimdallCore,
  MidgardCore,
  MimirCore,
  PURPOSES,
  READS,
} from './gateways';
export { referencePoint, userLayersToPicture } from './gateways';
export type { CoreUserLayer } from './gateways';
