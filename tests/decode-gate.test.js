'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { DecodeGate, MAX_DECODE_QUEUE } = require('../ui/src/lib/decodeGate.ts');

test('nothing is decoded before the first keyframe', () => {
  const gate = new DecodeGate();
  assert.equal(gate.admit(false, 0), 'skip');
  assert.equal(gate.admit(true, 0), 'decode');
  assert.equal(gate.admit(false, 0), 'decode');
});

test('a short burst is decoded instead of dropped', () => {
  const gate = new DecodeGate();
  gate.admit(true, 0);
  for (let queued = 0; queued <= MAX_DECODE_QUEUE; queued += 1) {
    assert.equal(gate.admit(false, queued), 'decode');
  }
});

test('a backlog asks for a keyframe once and waits for it', () => {
  const gate = new DecodeGate();
  gate.admit(true, 0);
  assert.equal(gate.admit(false, MAX_DECODE_QUEUE + 1), 'resync');
  assert.equal(gate.admit(false, MAX_DECODE_QUEUE + 1), 'skip');
  assert.equal(gate.admit(false, 0), 'skip');
  assert.equal(gate.admit(true, 0), 'decode');
});

test('one decoder error keeps hardware decoding, repeated errors fall back to software and stop', () => {
  const gate = new DecodeGate();
  gate.failed();
  assert.equal(gate.preferSoftware, false);
  assert.equal(gate.admit(false, 0), 'skip');
  gate.failed();
  gate.failed();
  assert.equal(gate.preferSoftware, true);
  assert.equal(gate.exhausted, false);
  gate.failed();
  gate.failed();
  gate.failed();
  assert.equal(gate.exhausted, true);
});

test('a decoded frame forgives earlier errors', () => {
  const gate = new DecodeGate();
  gate.failed();
  gate.failed();
  gate.decoded();
  gate.failed();
  assert.equal(gate.preferSoftware, false);
});
