/* The globe's decoded-tile cache limit, as the map's (map/mapRenderer.ts). [FR-H-1] Pure. */

/** Decoded tiles the globe keeps, as the map does (map/mapRenderer.ts, CACHE_BYTES):
 *  at most this many bytes, weighed by `weighGlobeTile`. A 512-px terrarium tile from a
 *  mirror decodes to 1 MiB of heights, so the 256-entry cap alone could hold 256 MiB. */
export const GLOBE_CACHE_BYTES = 64 * 1024 * 1024;

/** A decoded globe tile's size in bytes: a height grid's array, or an imagery bitmap's
 *  pixels (width × height × 4). Pure. */
export function weighGlobeTile(value: unknown): number {
  if (value && typeof value === 'object') {
    const v = value as { data?: { byteLength?: number }; width?: number; height?: number };
    if (v.data && typeof v.data.byteLength === 'number') return v.data.byteLength;
    if (typeof v.width === 'number' && typeof v.height === 'number') return v.width * v.height * 4;
  }
  return 0;
}
