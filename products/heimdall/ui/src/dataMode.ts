/* The console's data seam, read by main.tsx and, at build time, by vite.config.ts.
 * The console runs on the in-enclosure mock unless it is built with
 * `VITE_GATEWAY=http`: then it signs in at the gateway and reads the picture, options
 * and workflows heimdall-feed serves through it. vite.config.ts refuses a `public`
 * tile build unless the mode is `mock`, so a public demo build never carries real
 * tracks. [AC-25.2] [VLD-ANB-MIDGARD-0086] [FR-H-1] [NFR-PRV-1] [RF-H-4] */
export type DataMode = 'http' | 'mock';

/** The data mode a `VITE_GATEWAY` value asks for: `http` only when it says so. */
export function dataModeOf(gateway: string | undefined): DataMode {
  return gateway === 'http' ? 'http' : 'mock';
}
