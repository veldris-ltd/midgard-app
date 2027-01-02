/* Times as a console says them. Seconds throughout; ages are by the server's clock, so a
 * wrong clock here changes none of them. */

const UNITS: readonly [number, string][] = [[86_400, 'd'], [3_600, 'h'], [60, 'min'], [1, 's']];

/** A length of time in its two largest units: `90` is "1 min 30 s". */
export function span(seconds: number): string {
  let left = Math.max(0, Math.floor(seconds));
  const parts: string[] = [];
  for (const [size, unit] of UNITS) {
    const n = Math.floor(left / size);
    if (n > 0) parts.push(`${n} ${unit}`);
    else if (parts.length > 0) break;
    left -= n * size;
    if (parts.length === 2) break;
  }
  return parts.length === 0 ? '0 s' : parts.join(' ');
}

/** How long before `now` something was, or a dash when it is not known. */
export function ago(at: number | null | undefined, now: number): string {
  if (at === null || at === undefined) return '—';
  return now - at < 1 ? 'just now' : `${span(now - at)} ago`;
}

/** The time of day of `at`, with the date when that is not `now`'s. */
export function clock(at: number, now: number): string {
  const [t, n] = [new Date(at * 1000), new Date(now * 1000)];
  const time = t.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', second: '2-digit' });
  return t.toDateString() === n.toDateString() ? time : `${t.toLocaleDateString()} ${time}`;
}
