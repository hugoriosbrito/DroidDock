'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { applySession, mergeSnapshot, followSelection } = require('../ui/src/lib/sessions.ts');

const session = (id, patch = {}) => ({ id, identity: id, phase: 'live', serial: id, ...patch });
const device = (serial, identity, state = 'device') => ({ serial, identity, state });

test('a session view replaces the previous one in place and a stopped one leaves', () => {
  let list = applySession([], session('a', { phase: 'starting' }));
  list = applySession(list, session('b'));
  list = applySession(list, session('a'));
  assert.deepEqual(list.map((entry) => [entry.id, entry.phase]), [['a', 'live'], ['b', 'live']]);
  list = applySession(list, session('a', { phase: 'stopped' }));
  assert.deepEqual(list.map((entry) => entry.id), ['b']);
});

test('a stale snapshot never overrides an event that arrived first', () => {
  const list = applySession([], session('a', { phase: 'reconnecting' }));
  const merged = mergeSnapshot(list, [session('a'), session('b')], new Set(['a']));
  assert.deepEqual(merged.map((entry) => [entry.id, entry.phase]), [['a', 'reconnecting'], ['b', 'live']]);
});

test('the selection follows a phone from the cable to Wi-Fi', () => {
  const next = followSelection({ serial: 'USB1', identity: 'USB1' }, [device('10.0.0.2:5555', 'USB1')], () => false);
  assert.deepEqual(next, { serial: '10.0.0.2:5555', identity: 'USB1' });
});

test('the selection stays on a mirrored phone while it is away', () => {
  const current = { serial: 'USB1', identity: 'USB1' };
  assert.deepEqual(followSelection(current, [device('OTHER', 'OTHER')], () => true), current);
  assert.deepEqual(followSelection(current, [device('OTHER', 'OTHER')], () => false), {
    serial: 'OTHER',
    identity: 'OTHER'
  });
});

test('an offline serial gives way to the online route of the same phone', () => {
  const next = followSelection(
    { serial: 'USB1', identity: 'P1' },
    [device('USB1', 'P1', 'offline'), device('10.0.0.2:5555', 'P1')],
    () => true
  );
  assert.deepEqual(next, { serial: '10.0.0.2:5555', identity: 'P1' });
});

test('the Live deck holds only mirrored, starting and selected phones', () => {
  const { deckIdentities } = require('../ui/src/lib/sessions.ts');
  assert.deepEqual(deckIdentities([], new Set(), 'a'), ['a']);
  assert.deepEqual(deckIdentities([session('a')], new Set(), 'a'), ['a']);
  assert.deepEqual(deckIdentities([session('a')], new Set(['b']), 'a'), ['a', 'b']);
  assert.deepEqual(deckIdentities([], new Set(), ''), []);
});

test('only online phones outside the deck can be added, once per phone', () => {
  const { addablePhones } = require('../ui/src/lib/sessions.ts');
  const phones = addablePhones(
    [
      device('USB1', 'P1'),
      device('USB2', 'P2'),
      device('10.0.0.2:5555', 'P2'),
      device('USB3', 'P3', 'offline')
    ],
    ['P1']
  );
  assert.deepEqual(phones.map((entry) => entry.serial), ['USB2']);
});
