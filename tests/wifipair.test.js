'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const pair = require('../ui/src/lib/wifipair.ts');

/* The QR payload is the whole contract with the device's camera: it has to be
   byte-for-byte what AOSP documents, or the phone simply never starts a pairing
   server. The documented example is
   `WIFI:T:ADB;S:studio-g@<xeYnap/;P:(Aq+v9>Cx>!/;;`. */
test('the payload matches the format AOSP documents', () => {
  assert.equal(
    pair.pairingPayload('studio-g@<xeYnap/', '(Aq+v9>Cx>!/'),
    'WIFI:T:ADB;S:studio-g@<xeYnap/;P:(Aq+v9>Cx>!/;;'
  );
  assert.equal(pair.pairingPayload('studio-abc', 'xyz'), 'WIFI:T:ADB;S:studio-abc;P:xyz;;');
});

test('the instance asks for a studio- service instance name of ten characters', () => {
  const instance = pair.pairingInstance();
  assert.match(instance, /^studio-.{10}$/);
  assert.equal(instance.length, 17);
});

/* `;` is the token separator: a secret containing one would split the payload
   and the device would read a truncated instance or password. */
test('neither secret can contain the token separator', () => {
  for (let i = 0; i < 200; i += 1) {
    const instance = pair.pairingInstance();
    const password = pair.pairingPassword();
    assert.equal(password.length, 10);
    assert.ok(!instance.includes(';'), instance);
    assert.ok(!password.includes(';'), password);
    const payload = pair.pairingPayload(instance, password);
    assert.equal(payload.split(';').length, 5, payload);
  }
});

test('tokens are drawn from the pairing alphabet and are reproducible from injected bytes', () => {
  const bytes = Uint8Array.from([0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
  const first = pair.randomToken(10, bytes);
  const second = pair.randomToken(10, bytes);
  assert.equal(first, second, 'the same entropy must give the same token');
  assert.match(first, /^[a-zA-Z0-9]{10}$/);
  assert.ok(!/[;lI1O0]/.test(first), `ambiguous or separator glyph leaked: ${first}`);
});

test('a short byte buffer is topped up instead of producing a short token', () => {
  const token = pair.randomToken(10, Uint8Array.from([1, 2, 3]));
  assert.equal(token.length, 10);
  assert.match(token, /^[a-zA-Z0-9]{10}$/);
});

test('the manual fallback prints the command the user has to run', () => {
  assert.equal(pair.pairingCommand('192.168.86.38:33861', '515109'), 'adb pair 192.168.86.38:33861 515109');
});

test('the mDNS service types are the ones adb advertises', () => {
  assert.equal(pair.PAIRING_SERVICE, '_adb-tls-pairing._tcp');
  assert.equal(pair.CONNECT_SERVICE, '_adb-tls-connect._tcp');
});
