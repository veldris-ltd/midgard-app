/* Moving between the apps of one server: which there are, and how the session goes
 * along.
 *
 * Each app is a page of its own, and a session is kept in the page's memory only, so a
 * plain link would mean signing in again. The session is therefore handed over, by a
 * code the server gives for it: good for one app, once, and for seconds. The code is
 * put in this tab's storage at the moment of leaving, and taken out, and erased, by the
 * page that opens, whichever it is, before it does anything else. The token itself is
 * never in storage, so a code left behind by a page that did not open is worth nothing.
 * [RC-37] [AC-RF-IAM-2d] [VLD-ANB-MIDGARD-0021] */

/** An app with screens in the browser. The administration console is not one: it is in
 *  the desktop apps only. */
export type WebApp = 'midgard' | 'heimdall' | 'mimir';

/** Where each is served, from the site's root. Midgard is the root itself. */
const FOLDERS: Record<WebApp, string> = { midgard: '', heimdall: 'heimdall/', mimir: 'mimir/' };

export const WEB_APPS = Object.keys(FOLDERS) as WebApp[];

export const isWebApp = (id: string): id is WebApp => id in FOLDERS;

/** The rest of the suite, which the switcher names and cannot open. Forge and Bifrost
 *  are services with no connected screens for the browser; Gungnir and Forseti are
 *  designed and not built. It says nothing of what this server runs. An app moves to
 *  `WebApp` when its screens can sign in to a server. */
export const NOT_YET = [
  { id: 'forge', why: 'No browser screens yet' },
  { id: 'bifrost', why: 'No browser screens yet' },
  { id: 'gungnir', why: 'Planned' },
  { id: 'forseti', why: 'Planned' },
] as const;

/** The address of `to`, from the page of `from` at `here`: `null` when the page is not
 *  where this site would serve it (a console run by itself, from its own folder). */
export function appHref(from: WebApp, to: WebApp, here: string): string | null {
  const url = new URL(here);
  const folder = url.pathname.replace(/[^/]*$/, '');
  if (!folder.endsWith(`/${FOLDERS[from]}`)) return null;
  const root = folder.slice(0, folder.length - FOLDERS[from].length);
  return `${url.origin}${root}${FOLDERS[to]}`;
}

const KEY = 'mg-handover';
/** How long a page has to open and take the session; the server allows no longer. */
export const HANDOVER_MS = 15_000;

type Store = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>;

/** Leave the code for a session to the page about to open in this tab. */
export function handOver(store: Store, code: string, to: WebApp, now: number): void {
  store.setItem(KEY, JSON.stringify({ code, to, at: now }));
}

/** Take the code left for this app, if one was, and erase it whoever it was for. A page
 *  that is none of the apps takes nothing, and erases it all the same. */
export function takeOver(store: Store, app: WebApp | undefined, now: number): string | null {
  const left = store.getItem(KEY);
  if (left === null) return null;
  store.removeItem(KEY);
  try {
    const { code, to, at } = JSON.parse(left) as { code?: unknown; to?: unknown; at?: unknown };
    const fresh = typeof at === 'number' && now >= at && now - at <= HANDOVER_MS;
    return fresh && to === app && typeof code === 'string' && code !== '' ? code : null;
  } catch {
    return null;
  }
}

/** Forget a code left behind by a move that did not happen. */
export function withdraw(store: Store): void {
  store.removeItem(KEY);
}
