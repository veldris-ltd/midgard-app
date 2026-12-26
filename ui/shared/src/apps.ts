/* Moving between the apps of one server: which there are, and how the session goes
 * along.
 *
 * Each app is a page of its own, and a session is kept in the page's memory only, so a
 * plain link would mean signing in again. The session is therefore handed over: put in
 * this tab's storage at the moment of leaving, and taken out, and erased, by the page
 * that opens, before it does anything else. It is there for the time one page takes to
 * open, never while either is in use, and one not taken within seconds is not honoured.
 * The token stays the server's to judge: the page that takes it asks who it belongs to.
 * [RC-37] [VLD-ANB-MIDGARD-0021] */

/** An app with screens in the browser. The administration console is not one: it is in
 *  the desktop apps only. */
export type WebApp = 'midgard' | 'heimdall' | 'mimir';

/** Where each is served, from the site's root. Midgard is the root itself. */
const FOLDERS: Record<WebApp, string> = { midgard: '', heimdall: 'heimdall/', mimir: 'mimir/' };

export const WEB_APPS = Object.keys(FOLDERS) as WebApp[];

export const isWebApp = (id: string): id is WebApp => id in FOLDERS;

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
/** How long a page has to open and take the session. */
export const HANDOVER_MS = 15_000;

type Store = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>;

/** Leave the session for the page about to open in this tab. */
export function handOver(store: Store, token: string, to: WebApp, now: number): void {
  store.setItem(KEY, JSON.stringify({ token, to, at: now }));
}

/** Take the session left for this app, if one was, and erase it whoever it was for. */
export function takeOver(store: Store, app: WebApp, now: number): string | null {
  const left = store.getItem(KEY);
  if (left === null) return null;
  store.removeItem(KEY);
  try {
    const { token, to, at } = JSON.parse(left) as { token?: unknown; to?: unknown; at?: unknown };
    const fresh = typeof at === 'number' && now >= at && now - at <= HANDOVER_MS;
    return fresh && to === app && typeof token === 'string' && token !== '' ? token : null;
  } catch {
    return null;
  }
}

/** Forget a session left behind by a move that did not happen. */
export function withdraw(store: Store): void {
  store.removeItem(KEY);
}
