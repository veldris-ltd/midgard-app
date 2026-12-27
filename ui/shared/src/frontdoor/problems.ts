/* What the front door says when the gateway refuses, in words that say what to do. The
 * gateway answers a wrong name, password and code alike, so these never say which was
 * wrong. [RC-37] [NFR-SEC-1] */

/** The shortest password the gateway takes at activation (`MIN_PASSWORD_CHARS`). */
export const MIN_PASSWORD = 12;

/** Characters as the gateway counts them: code points, not UTF-16 units. */
export const passwordLength = (password: string): number => [...password].length;

/** "90 seconds" or "4 minutes", rounded up. */
export function waitFor(seconds: number): string {
  if (seconds <= 90) return seconds === 1 ? '1 second' : `${seconds} seconds`;
  return `${Math.ceil(seconds / 60)} minutes`;
}

/** The wait a "too many attempts" answer names, if it names one. */
export function secondsIn(message: string): number | null {
  const found = /in (\d+) seconds?/.exec(message);
  return found ? Number(found[1]) : null;
}

/** A session can be over as it starts only if this computer's clock is ahead of the
 *  gateway's, as clocks on cut-off networks come to be: no other sign-in will do better
 *  until the clock is right, so the page says to look there. */
export const CLOCK_AHEAD =
  "Midgard accepted your sign-in, but by this computer's clock the session is already over. Check this computer's date and time, then sign in again.";

/** Whether a session that ends at `expiresAt` (unix seconds) is over at `now` (ms). */
export const alreadyOver = (expiresAt: number, now: number): boolean => expiresAt * 1000 <= now;

export type Attempt = 'sign-in' | 'activation';

/** What to tell the person about `error`, thrown by the SDK's `login` or `activate`. */
export function problem(error: unknown, attempt: Attempt): string {
  const status = (error as { status?: number } | null)?.status;
  const message = error instanceof Error ? error.message : '';
  if (status === 401) {
    return attempt === 'sign-in'
      ? 'That name, password or code is not right. Check all three and try again.'
      : 'That name and activation code do not match, or the code has been used or has run out. Check them, or ask an administrator for a new code.';
  }
  if (status === 429) {
    const seconds = secondsIn(message);
    return `Too many tries. Wait ${seconds === null ? 'a few minutes' : waitFor(seconds)}, then try again.`;
  }
  if (status === undefined) {
    return error instanceof TypeError || message === ''
      ? 'Midgard cannot be reached. Check your connection, then try again.'
      : message;
  }
  if (status >= 500) return 'Midgard had a problem and could not finish. Try again, and tell an administrator if it keeps happening.';
  return message;
}
