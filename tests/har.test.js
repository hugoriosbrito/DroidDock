'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const har = require('../ui/src/lib/har.ts');

function entry(overrides) {
  return Object.assign({
    id: 1,
    method: 'POST',
    url: 'https://api.example.com/v1/items?page=2&q=a%20b',
    host: 'api.example.com',
    scheme: 'https',
    status: 201,
    statusText: 'Created',
    requestHeaders: [['Content-Type', 'application/json'], ['Host', 'api.example.com'], ['Content-Length', '13']],
    responseHeaders: [['Content-Type', 'application/json; charset=utf-8'], ['Location', '/v1/items/7']],
    requestBody: '{"a":"b c"}',
    responseBody: '{"id":7}',
    requestBytes: 13,
    responseBytes: 8,
    https: true,
    startedAt: '2026-07-04T10:00:00.000Z',
    durationMs: 42
  }, overrides || {});
}

test('toHar builds a HAR 1.2 document with the DroidDock creator', () => {
  const file = har.toHar([entry()]);
  assert.equal(file.log.version, '1.2');
  assert.equal(file.log.creator.name, 'DroidDock');
  assert.equal(file.log.entries.length, 1);
  assert.deepEqual(har.validateHar(file), []);
});

test('toHar maps request, response and timings', () => {
  const out = har.toHar([entry()]).log.entries[0];
  assert.equal(out.request.method, 'POST');
  assert.equal(out.request.httpVersion, 'HTTP/1.1');
  assert.equal(out.request.bodySize, 13);
  assert.equal(out.request.postData.text, '{"a":"b c"}');
  assert.equal(out.response.status, 201);
  assert.equal(out.response.statusText, 'Created');
  assert.equal(out.response.redirectURL, '/v1/items/7');
  assert.equal(out.response.content.mimeType, 'application/json');
  assert.equal(out.response.content.text, '{"id":7}');
  assert.equal(out.timings.wait, 42);
  assert.equal(out.timings.send, 0);
});

test('toHar keeps a compressed body verbatim and says so', () => {
  const raw = entry({ bodyCompressed: true, responseBody: '\u001f\u008b\u0008' });
  const out = har.toHar([raw]).log.entries[0];
  assert.equal(out.response.content.text, undefined);
  assert.match(out.response.content.comment, /compressed/);
});

test('toHar records a TLS failure as an entry comment', () => {
  const out = har.toHar([entry({ tlsError: 'handshake failed', https: true })]).log.entries[0];
  assert.match(out.comment, /handshake failed/);
});

test('toHar omits postData for a bodyless GET', () => {
  const out = har.toHar([entry({ method: 'GET', requestBody: '', requestBytes: 0 })]).log.entries[0];
  assert.equal(out.request.postData, undefined);
});

test('validateHar reports problems and never throws', () => {
  assert.deepEqual(har.validateHar(null), ['value is not an object']);
  assert.deepEqual(har.validateHar({}), ['missing log']);
  const problems = har.validateHar({ log: { version: '1.1', entries: [{}, 3] } });
  assert.ok(problems.includes('log.version is not 1.2'));
  assert.ok(problems.some((problem) => problem.startsWith('entries[0]')));
  assert.ok(problems.some((problem) => problem.startsWith('entries[1]')));
});

test('toCurl renders a replayable command and drops hop-by-hop headers', () => {
  const out = har.toCurl(har.toHar([entry()]).log.entries[0]);
  assert.match(out, /^curl/);
  assert.match(out, /--request POST/);
  assert.match(out, /--header 'Content-Type: application\/json'/);
  assert.match(out, /--data-raw '\{"a":"b c"\}'/);
  assert.ok(!/Host:/.test(out));
  assert.ok(!/Content-Length:/.test(out));
  assert.ok(!/Accept-Encoding:/.test(out));
});

test('toCurl escapes single quotes inside a body', () => {
  const out = har.toCurl(har.toHar([entry({ requestBody: "{\"a\":\"it's\"}" })]).log.entries[0]);
  assert.match(out, /--data-raw '\{"a":"it'\\''s"\}'/);
});

test('parseQueryString and headerValue are case-insensitive and tolerant', () => {
  assert.deepEqual(har.parseQueryString('https://x.dev/a?page=2&q=a%20b'), [
    { name: 'page', value: '2' },
    { name: 'q', value: 'a b' }
  ]);
  assert.deepEqual(har.parseQueryString('https://x.dev/a'), []);
  assert.equal(har.headerValue([{ name: 'Content-Type', value: 'text/plain' }], 'content-type'), 'text/plain');
  assert.equal(har.headerValue([], 'x'), '');
});