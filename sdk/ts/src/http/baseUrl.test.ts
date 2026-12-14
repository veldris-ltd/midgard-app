/* The base URL guard over the four cases of AC-13.4: loopback http:// and any https://
 * pass unchanged, plaintext to another host is refused. The URLs are inert literals.
 * [RC-24] [AC-13.4] [VLD-ANB-MIDGARD-0014] */

import { test } from 'node:test';
import assert from 'node:assert/strict';

import { assertSafeBaseUrl, gatewayBaseUrl } from './baseUrl.ts';

test('loopback http:// and https:// base URLs are returned unchanged', () => {
  for (const url of [
    'http://127.0.0.1:7710/api/v1',
    'http://localhost:7710/api/v1',
    'http://[::1]:7710/api/v1',
    'https://edge.example/api/v1',
  ]) {
    assert.equal(assertSafeBaseUrl(url), url);
  }
});

test('a plaintext base URL off loopback is refused, naming https', () => {
  for (const url of [
    'http://10.0.0.5:7710/api/v1',
    'http://127.0.0.1.edge.example:7710/api/v1',
    'ftp://127.0.0.1/api/v1',
    'not a url',
  ]) {
    assert.throws(() => assertSafeBaseUrl(url), /https|does not parse/, url);
  }
  assert.throws(() => assertSafeBaseUrl('http://10.0.0.5:7710/api/v1'), /https:\/\//);
});

/* A console served over https:// by mg-install's TLS proxy reaches the gateway on its
 * own origin; anywhere else the built URL stands. [RC-33] [RC-37] */
const tunnel = { protocol: 'http:', origin: 'http://127.0.0.1:5173' };
const published = { protocol: 'https:', origin: 'https://midgard.example' };

test('over the SSH tunnel the built URL is used, the loopback edge when none was built in', () => {
  assert.equal(gatewayBaseUrl(undefined, tunnel), 'http://127.0.0.1:7710/api/v1');
  assert.equal(gatewayBaseUrl('', tunnel), 'http://127.0.0.1:7710/api/v1');
  assert.equal(gatewayBaseUrl('http://localhost:7710/api/v1', tunnel), 'http://localhost:7710/api/v1');
});

test('served over https://, a console built for loopback uses its own origin and the same path', () => {
  assert.equal(gatewayBaseUrl(undefined, published), 'https://midgard.example/api/v1');
  assert.equal(gatewayBaseUrl('http://127.0.0.1:7710/api/v1/', published), 'https://midgard.example/api/v1');
  assert.equal(gatewayBaseUrl('http://[::1]:7710/api/v1', published), 'https://midgard.example/api/v1');
  assert.equal(assertSafeBaseUrl(gatewayBaseUrl(undefined, published)), 'https://midgard.example/api/v1');
});

test('a console built for another edge keeps it, published or not', () => {
  for (const built of ['https://edge.example/api/v1', 'http://10.0.0.5:7710/api/v1', 'not a url']) {
    assert.equal(gatewayBaseUrl(built, published), built);
    assert.equal(gatewayBaseUrl(built, tunnel), built);
  }
});
