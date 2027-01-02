import { test } from 'node:test';
import assert from 'node:assert/strict';
import { fitPlane, graticule, place } from './plane.ts';

/** [FR-H-1] */
test('the plane holds every placed track, and is the world without one', () => {
  assert.deepEqual(fitPlane([{}, { lat: Number.NaN, lon: 3 }]), { south: -90, north: 90, west: -180, east: 180 });
  const tracks = [{ lat: 55, lon: -4 }, { lat: 58, lon: 1 }, {}];
  const p = fitPlane(tracks);
  for (const t of tracks.slice(0, 2)) {
    const at = place(p, t)!;
    assert.ok(at.x > 5 && at.x < 95 && at.y > 5 && at.y < 95, JSON.stringify(at));
  }
  assert.equal(place(p, {}), null);
  assert.ok(place(p, tracks[1]!)!.y < place(p, tracks[0]!)!.y, 'north is up');
});

test('one track alone sits clear of the edges, and a pole stays on the plane', () => {
  const at = place(fitPlane([{ lat: 10, lon: 20 }]), { lat: 10, lon: 20 })!;
  assert.ok(Math.abs(at.x - 50) < 1e-9 && at.y > 30 && at.y < 60, JSON.stringify(at));
  assert.ok(fitPlane([{ lat: 89.9, lon: 179.9 }]).north <= 90);
});

test('the grid lines are where their labels say', () => {
  const p = { south: 54, north: 59, west: -6, east: 4 };
  const g = graticule(p);
  assert.deepEqual(g.lat.map((l) => l.label), ['55° N', '56° N', '57° N', '58° N']);
  assert.deepEqual(g.lon.map((l) => l.label), ['4° W', '2° W', '0°', '2° E']);
  assert.equal(g.lon[2]!.at, 60);
});
