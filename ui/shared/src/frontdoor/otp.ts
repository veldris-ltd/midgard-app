/* The authenticator step of activation: what the account's link holds, and whether the
 * code a person reads from their app is that account's, before it is sent. The gateway
 * gives the link once, so a wrong scan found only at the next sign-in would leave the
 * account unusable. Nothing here is stored or sent anywhere. [RC-29]
 * [VLD-ANB-MIDGARD-0002] */

export interface OtpLink {
  /** The whole link, with its entry named so that it stands apart in the app. */
  uri: string;
  /** What the app will call the entry. */
  entry: string;
  /** The key in groups of four, for typing. */
  key: string;
  secret: Uint8Array;
}

const BASE32 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567';
const ISSUER = 'Midgard user';

function unbase32(text: string): Uint8Array {
  const out: number[] = [];
  let bits = 0;
  let value = 0;
  for (const ch of text.toUpperCase()) {
    const v = BASE32.indexOf(ch);
    if (v < 0) throw new Error('the authenticator link is damaged');
    value = ((value << 5) | v) & 0xffff;
    bits += 5;
    if (bits >= 8) {
      bits -= 8;
      out.push((value >>> bits) & 0xff);
    }
  }
  return Uint8Array.from(out);
}

/**
 * Read the gateway's `otpauth://` link. The entry is named "Midgard user", because an
 * administrator's own link carries the same name under "Midgard", and some apps let the
 * second replace the first.
 */
export function readLink(uri: string, username: string): OtpLink {
  const secret = /[?&]secret=([A-Za-z2-7]+)/.exec(uri)?.[1];
  if (!uri.startsWith('otpauth://totp/') || !secret) throw new Error('the authenticator link is damaged');
  const issuer = encodeURIComponent(ISSUER);
  const named =
    `otpauth://totp/${issuer}:${encodeURIComponent(username)}?secret=${secret}` +
    `&issuer=${issuer}&algorithm=SHA256&digits=6&period=30`;
  return {
    uri: named,
    entry: `${ISSUER}: ${username}`,
    key: secret.replace(/(.{4})(?=.)/g, '$1 '),
    secret: unbase32(secret),
  };
}

/** The six digits `secret` gives for a 30-second step (RFC 6238, SHA-256). */
export async function codeAt(secret: Uint8Array, step: number): Promise<string> {
  const key = await crypto.subtle.importKey(
    'raw',
    secret as BufferSource,
    { name: 'HMAC', hash: 'SHA-256' },
    false,
    ['sign'],
  );
  const counter = new DataView(new ArrayBuffer(8));
  counter.setUint32(0, Math.floor(step / 2 ** 32));
  counter.setUint32(4, step >>> 0);
  const mac = new DataView(await crypto.subtle.sign('HMAC', key, counter.buffer));
  const offset = mac.getUint8(mac.byteLength - 1) & 15;
  return String((mac.getUint32(offset) & 0x7fffffff) % 1_000_000).padStart(6, '0');
}

/** How far this computer's clock may be out before a right code looks wrong here. */
const SEARCH_STEPS = 20;

/**
 * Whether `code` belongs to this account, allowing ten minutes for a clock that is out:
 * the gateway judges the time, and this only the account. `true` where the browser
 * offers no cryptography (a page not served over https), so the gateway decides.
 */
export async function belongs(secret: Uint8Array, code: string, nowMs: number): Promise<boolean> {
  if (!globalThis.crypto?.subtle) return true;
  const now = Math.floor(nowMs / 30_000);
  for (let d = 0; d <= SEARCH_STEPS; d++) {
    if ((await codeAt(secret, now - d)) === code || (await codeAt(secret, now + d)) === code) return true;
  }
  return false;
}
