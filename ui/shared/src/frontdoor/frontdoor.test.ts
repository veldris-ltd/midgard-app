/* The front door's parts that need no browser: the square code, the authenticator link
 * and its codes, and what a refusal says. Run with
 * `pnpm --filter @midgard/ui-shared test`. [RC-29] [RC-37] [NFR-SEC-1] */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';

import { returned, why } from './microsoft.ts';
import { belongs, codeAt, readLink } from './otp.ts';
import { alreadyOver, CLOCK_AHEAD, passwordLength, problem, secondsIn, waitFor } from './problems.ts';
import { qrMatrix, qrPath } from './qr.ts';
import { detailFor, rgb } from './scene.ts';

const SECRET = 'JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP';
const LINK = `otpauth://totp/Midgard:j.smith?secret=${SECRET}&issuer=Midgard&algorithm=SHA256&digits=6&period=30`;

class Refused extends Error {
  status: number;
  constructor(status: number, message = '') {
    super(message);
    this.status = status;
  }
}

test('codes match RFC 6238 for SHA-256', async () => {
  const secret = new TextEncoder().encode('12345678901234567890123456789012');
  // Appendix B gives eight digits; six are the last six.
  for (const [seconds, code] of [
    [59, '119246'],
    [1111111109, '084774'],
    [1111111111, '062674'],
    [1234567890, '819424'],
    [2000000000, '698825'],
    [20000000000, '737706'],
  ] as const) {
    assert.equal(await codeAt(secret, Math.floor(seconds / 30)), code);
  }
});

test('the entry is named apart from an administrator of the same name, and keeps its secret', () => {
  const link = readLink(LINK, 'j.smith');
  assert.equal(link.entry, 'Midgard user: j.smith');
  assert.match(link.uri, /^otpauth:\/\/totp\/Midgard%20user:j\.smith\?secret=JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP&/);
  assert.match(link.uri, /&algorithm=SHA256&digits=6&period=30$/);
  assert.equal(link.key, 'JBSW Y3DP EHPK 3PXP JBSW Y3DP EHPK 3PXP');
  assert.equal(link.secret.length, 20);
  assert.throws(() => readLink('https://example.org/?secret=ABCD', 'x'), /damaged/);
});

test('a code from another account is caught; a clock that is out is not blamed on the app', async () => {
  const link = readLink(LINK, 'j.smith');
  const now = 1_800_000_000_000;
  const step = Math.floor(now / 30_000);
  assert.equal(await belongs(link.secret, await codeAt(link.secret, step), now), true);
  assert.equal(await belongs(link.secret, await codeAt(link.secret, step - 12), now), true);
  const other = readLink(LINK.replace(SECRET, SECRET.replace(/J/g, 'K')), 'j.smith');
  assert.equal(await belongs(link.secret, await codeAt(other.secret, step), now), false);
});

test('a refused sign-in never says which part was wrong', () => {
  const said = problem(new Refused(401, 'invalid credentials'), 'sign-in');
  assert.match(said, /name, password or code/);
  assert.match(problem(new Refused(401), 'activation'), /ask an administrator/);
});

test('a lockout says how long, an outage says so, and nothing raw is shown for a fault', () => {
  assert.equal(secondsIn('too many failed attempts: try again in 240 seconds'), 240);
  assert.match(problem(new Refused(429, 'try again in 240 seconds'), 'sign-in'), /Wait 4 minutes/);
  assert.match(problem(new Refused(429, 'busy'), 'sign-in'), /Wait a few minutes/);
  assert.equal(waitFor(1), '1 second');
  assert.equal(waitFor(45), '45 seconds');
  assert.match(problem(new TypeError('Failed to fetch'), 'sign-in'), /cannot be reached/);
  assert.doesNotMatch(problem(new Refused(500, 'disk full at /state'), 'sign-in'), /disk/);
});

test('a session over as it starts is refused with a hint about the clock', () => {
  assert.equal(alreadyOver(1_000, 999_999), false);
  assert.equal(alreadyOver(1_000, 1_000_000), true);
  assert.match(problem(new Error(CLOCK_AHEAD), 'sign-in'), /computer's date and time/);
  const gate = readFileSync(new URL('../AuthGate.tsx', import.meta.url), 'utf8');
  const [check, opened] = [gate.indexOf('alreadyOver(s.expiresAt'), gate.indexOf('setToken(fresh)')];
  assert.ok(check > 0 && check < opened, 'checked before the console opens');
  // Every way in goes through that check: a password, Microsoft and another app.
  assert.equal(gate.split('setToken(fresh)').length, 2);
});

test('passwords are counted as the gateway counts them', () => {
  assert.equal(passwordLength('😀'.repeat(6)), 6);
});

test('a square code has its finders, timing and size, and refuses what it cannot hold', () => {
  const m = qrMatrix(readLink(LINK, 'j.smith').uri);
  assert.equal((m.length - 17) % 4, 0);
  const n = m.length;
  for (const [x, y] of [[0, 0], [n - 7, 0], [0, n - 7]]) {
    assert.deepEqual(m[y].slice(x, x + 7), Array(7).fill(true));
    assert.deepEqual(m[y + 1].slice(x, x + 7), [true, false, false, false, false, false, true]);
  }
  for (let i = 8; i < n - 8; i++) assert.equal(m[6][i], i % 2 === 0);
  assert.equal(qrPath([[true, true, false, true]]), 'M0 0h2v1h-2zM3 0h1v1h-1z');
  assert.throws(() => qrMatrix('x'.repeat(413)), /too long/);
  assert.equal(qrMatrix('x'.repeat(412)).length, 15 * 4 + 17);
});

// These symbols were read back by zbar when the digests were taken: a change to the
// encoder that alters one must be read back again before its digest is replaced.
test('square codes are the ones an independent reader has read', () => {
  const digest = (text: string) =>
    createHash('sha256').update(qrMatrix(text).map((r) => r.map(Number).join('')).join('\n')).digest('hex').slice(0, 16);
  const READ: Record<number, string> = {
    5: '9a830533c3cc7f7c', 14: '6cc90a894d8eaf29', 20: 'd841726b72f7a667',
    26: '2787c24c197b8623', 42: '18272ed73ac4e5d4', 60: '9a4fba5aaa85c56d',
    62: '280522d11a331206', 84: '9e7f339b16dbb742', 100: '4584e418d43cf428',
    106: '4736ddfbc6937b4c', 122: 'a5ac9522070bc9a5', 140: 'c34d4d28a1ee6df8',
    152: 'e83bc4727c060bdb', 170: 'bbb603e9a4a5882f', 180: 'c5397d2887ba15cc',
    200: 'ec460b7f6e4ffcfe', 213: 'b51fd4b72c99aa05', 230: '72910ccd23b24ebe',
    251: '60ac78543daa976d', 280: 'f15257de2f5904dd', 287: '1243285ee9c1c80c',
    320: 'ada9caba819c03bf', 331: 'e1af440d2b41a8b8', 360: 'c4ce751523471a69',
    362: 'eedf6e737f040371', 400: '2740b0d80543046e', 412: '536f6362a9351d8f',
  };
  for (const [length, expected] of Object.entries(READ)) {
    assert.equal(digest('Midgard/'.repeat(60).slice(0, Number(length))), expected, `length ${length}`);
  }
});

test('back from Microsoft is told by the address, and each refusal says what to do', () => {
  assert.equal(returned(''), null);
  assert.equal(returned('?other=1'), null);
  assert.equal(returned('?microsoft'), '');
  assert.equal(returned('?microsoft=expired'), 'expired');
  for (const reason of ['expired', 'off', 'cancelled', 'failed', 'mfa', 'unknown', 'no-code', 'busy', 'codes']) {
    assert.ok(why(reason).length > 20 && (reason === 'failed' || why(reason) !== why('failed')), reason);
  }
  assert.equal(why('<b>anything else</b>'), why('failed'));
});

test('the picture draws in the accent, and less when frames are slow', () => {
  assert.equal(rgb('#23a8b6'), '35,168,182');
  assert.equal(rgb('var(--x)'), '202,29,37');
  assert.equal(detailFor(0, 16), 0);
  assert.equal(detailFor(0, 40), 1);
  assert.equal(detailFor(2, 40), 2);
});

test('the front door stores and logs nothing, and reaches nothing outside the enclosure', () => {
  for (const file of ['FrontDoor.tsx', 'otp.ts', 'qr.ts', 'scene.ts', 'styles.ts', 'problems.ts', 'microsoft.ts']) {
    const source = readFileSync(new URL(`./${file}`, import.meta.url), 'utf8');
    assert.doesNotMatch(source, /sessionStorage|localStorage|document\.cookie|console\.|https?:\/\/|\bfetch\(/, file);
  }
});
