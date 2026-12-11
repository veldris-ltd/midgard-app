/* The gateway base URL guard. The console sends the username, password, TOTP code and
 * bearer token to this URL, and the edge speaks plaintext HTTP: that is safe only over
 * an SSH tunnel to loopback, or behind TLS termination. So a URL is accepted when it
 * is https://, or http:// to 127.0.0.1, localhost or [::1], and refused otherwise,
 * before anything is sent. The same rule is checked when the console is built
 * (products/midgard/ui/vite.config.ts) and when its image is built
 * (deploy/installer/console.Dockerfile). [RC-24] [RC-37] [VLD-ANB-MIDGARD-0014] */

const LOOPBACK_HOSTS = new Set(['127.0.0.1', 'localhost', '[::1]', '::1']);

/**
 * Return `url` unchanged when it is safe to send credentials to; throw otherwise. A
 * URL that does not parse is refused too.
 */
export function assertSafeBaseUrl(url: string): string {
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    throw new Error(`Refusing a gateway URL that does not parse: ${url}`);
  }
  if (parsed.protocol === 'https:') return url;
  if (parsed.protocol === 'http:' && LOOPBACK_HOSTS.has(parsed.hostname)) return url;
  throw new Error('Refusing a plaintext gateway URL; use https:// unless the edge is on loopback');
}

/** The gateway edge a console is built against by default: the SSH tunnel's loopback. */
export const DEFAULT_GATEWAY_URL = 'http://127.0.0.1:7710/api/v1';

/** Where a page finds itself: `window.location`, or a stand-in in the tests. */
export interface PageLocation {
  protocol: string;
  origin: string;
}

/**
 * The gateway URL a console uses, from the one it was built against (`built`, the
 * loopback edge when unset) and where its page was served from. A console built for the
 * SSH tunnel, served over https://, is behind the server's TLS proxy (`mg-install
 * publish`), which serves the gateway on the same origin under the same path: the
 * loopback address would name the visitor's own machine, so the page's own origin is
 * used instead. Credentials then go only to the origin that served the page. Any other
 * built URL, or a page over http://, is returned unchanged. [RC-24] [RC-33] [RC-37]
 */
export function gatewayBaseUrl(built: string | undefined, page: PageLocation): string {
  const url = built === undefined || built === '' ? DEFAULT_GATEWAY_URL : built;
  if (page.protocol !== 'https:') return url;
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    return url;
  }
  if (parsed.protocol !== 'http:' || !LOOPBACK_HOSTS.has(parsed.hostname)) return url;
  return page.origin + parsed.pathname.replace(/\/+$/, '') + parsed.search;
}

