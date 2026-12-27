/* The connected 2D view: a flat map area fitted to the tracks that have a position, with
 * its latitude and longitude lines. Nothing on it is a place unless it is one. [FR-H-1] */

export interface Plane {
  south: number;
  north: number;
  west: number;
  east: number;
}

interface Placed {
  lat?: number;
  lon?: number;
}

const WORLD: Plane = { south: -90, north: 90, west: -180, east: 180 };
/** The least degrees shown across, so one track alone is not a blank magnified. */
const MIN_SPAN = 2;

const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));

function hasPosition(t: Placed): t is { lat: number; lon: number } {
  return Number.isFinite(t.lat) && Number.isFinite(t.lon);
}

/** The area holding every placed track with a margin; the world when there is none. */
export function fitPlane(tracks: readonly Placed[]): Plane {
  const pts = tracks.filter(hasPosition);
  if (pts.length === 0) return WORLD;
  // More room above and below than beside: the focus label and the counts lie over them.
  const span = (vs: number[], limit: number, before: number, after: number): [number, number] => {
    const lo = Math.min(...vs);
    const hi = Math.max(...vs);
    const across = Math.max(hi - lo, MIN_SPAN);
    const mid = (lo + hi) / 2;
    return [clamp(mid - across * (0.5 + before), -limit, limit), clamp(mid + across * (0.5 + after), -limit, limit)];
  };
  const [south, north] = span(pts.map((p) => p.lat), 90, 0.45, 0.25);
  const [west, east] = span(pts.map((p) => p.lon), 180, 0.15, 0.15);
  return { south, north, west, east };
}

/** Where a position falls on the plane, in percent, or null without one. */
export function place(p: Plane, t: Placed): { x: number; y: number } | null {
  if (!hasPosition(t)) return null;
  return { x: ((t.lon - p.west) / (p.east - p.west)) * 100, y: ((p.north - t.lat) / (p.north - p.south)) * 100 };
}

const STEPS = [0.1, 0.2, 0.5, 1, 2, 5, 10, 15, 30, 60];

function lines(from: number, to: number): number[] {
  const step = STEPS.find((s) => (to - from) / s <= 7) ?? 60;
  const out: number[] = [];
  for (let k = Math.ceil(from / step); k * step < to; k++) if (k * step > from) out.push(Number((k * step).toFixed(1)));
  return out;
}

const label = (v: number, positive: string, negative: string) =>
  `${Math.abs(v)}°${v === 0 ? '' : v > 0 ? ` ${positive}` : ` ${negative}`}`;

/** The plane's grid lines, each with where it lies (percent) and its label. */
export function graticule(p: Plane): { lat: { at: number; label: string }[]; lon: { at: number; label: string }[] } {
  return {
    lat: lines(p.south, p.north).map((v) => ({ at: ((p.north - v) / (p.north - p.south)) * 100, label: label(v, 'N', 'S') })),
    lon: lines(p.west, p.east).map((v) => ({ at: ((v - p.west) / (p.east - p.west)) * 100, label: label(v, 'E', 'W') })),
  };
}
