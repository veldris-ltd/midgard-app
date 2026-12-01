/* Pausing map tiles after camera moves driven by the tracks, in the `public` build.
 * [FR-H-1] [NFR-PRV-1]
 *
 * A public tile request names the area in view, so a view framed on the tracks would
 * tell the tile hosts where the tracks are. In a `public` build, therefore, a move the
 * tracks decide (the first view fitted to them, SECTOR NORTH; flying to a track; any
 * preset fitted to track positions) pauses tile loading, and only a move the user makes
 * that is not centred on a track resumes it: a drag, a zoom, a tilt or turn, or a
 * geographic preset such as UK & IRELAND or SNOWDONIA. A `mirror` build never pauses:
 * its requests stay inside the enclosure. Pure. */

/** What moved the camera. */
export type CameraMove = 'track' | 'user';

export const TILES_PAUSED_NOTICE = 'MAP TILES PAUSED · PAN AWAY OR CHOOSE A REGION';

/** Whether tile loading is paused after `move`, when the build pauses on track moves. */
export function pausedAfter(move: CameraMove, pauseOnTrackMoves: boolean): boolean {
  return pauseOnTrackMoves && move === 'track';
}

/** Flying to a region: a track move when it is framed on the tracks, else the user's own. */
export function regionMove(region: { fittedToTracks?: boolean }): CameraMove {
  return region.fittedToTracks ? 'track' : 'user';
}

/** A point on the ground. */
export interface GeoPoint {
  lat: number;
  lon: number;
}

/** How far a user gesture must take the view's centre from where a pause began before
 * tiles resume. A zoom, tilt or turn orbits the same centre, and a nudge or a small drag
 * stays near it: none of them lets a public build request the tiles under a track. */
export const RESUME_DISTANCE_KM = 100;

/** Great-circle distance in km. Pure. */
export function distanceKm(a: GeoPoint, b: GeoPoint): number {
  const r = Math.PI / 180;
  const dLat = (b.lat - a.lat) * r;
  const dLon = (b.lon - a.lon) * r;
  const h = Math.sin(dLat / 2) ** 2 + Math.cos(a.lat * r) * Math.cos(b.lat * r) * Math.sin(dLon / 2) ** 2;
  return 2 * 6371 * Math.asin(Math.min(1, Math.sqrt(h)));
}

/** Whether a user gesture (a drag, a zoom, a tilt or turn, a key) resumes a pause that
 * began with the view centred at `pausedAt`: only once the view's centre is
 * `RESUME_DISTANCE_KM` or more away. With no centre for the view (the globe tilted past
 * the horizon, its camera's point unknown) the pause holds: a tilt near the tracks never
 * resumes it. With no centre recorded for the pause the gesture resumes, as before. A
 * geographic preset chosen from REGION resumes whatever its distance (`regionMove`).
 * Pure. */
export function gestureResumes(pausedAt: GeoPoint | null, centre: GeoPoint | null, minKm = RESUME_DISTANCE_KM): boolean {
  if (!pausedAt) return true;
  if (!centre) return false;
  return distanceKm(pausedAt, centre) >= minKm;
}
