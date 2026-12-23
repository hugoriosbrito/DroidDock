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

const saved = (id, phase, patch = {}) => ({ id, name: `Phone ${id}`, address: `10.0.0.9:${id.length}`, phase, ...patch });
const pending = (serial, owner, state) => ({ serial, identity: null, owner, state, transport: 'Wi-Fi' });
const wifi = (serial, identity) => ({ ...device(serial, identity), transport: 'Wi-Fi', model: 'raw' });
const usb = (serial, identity) => ({ ...device(serial, identity), transport: 'USB', model: 'raw' });

test('a phone keeps one row, one name and one place through a whole drop and return', () => {
  const { listedDevices, awayPhones, rowKey } = require('../ui/src/lib/sessions.ts');
  const redmi = usb('USB1', 'EAIZ');
  const moments = [
    [[wifi('127.0.0.1:37535', 'R3C'), redmi], 'online'],
    [[pending('127.0.0.1:37535', 'R3C', 'offline'), redmi], 'online'],
    [[pending('127.0.0.1:37535', 'R3C', 'offline'), redmi], 'returning'],
    [[redmi], 'returning'],
    [[redmi, pending('127.0.0.1:2992', 'R3C', 'device')], 'returning'],
    [[redmi, wifi('127.0.0.1:2992', 'R3C')], 'returning'],
    [[redmi, wifi('127.0.0.1:2992', 'R3C')], 'online']
  ];
  for (const [devices, phase] of moments) {
    const phones = [saved('R3C', phase)];
    const listed = listedDevices(devices, phones, '127.0.0.1:37535');
    assert.deepEqual(listed.map(rowKey), ['EAIZ USB', 'R3C Wi-Fi'], phase);
    assert.equal(listed[1].model, 'Phone R3C');
    assert.deepEqual(awayPhones(phones, listed), []);
  }
});

test('a phone reached by two network links is one row and the cable is another', () => {
  const { listedDevices } = require('../ui/src/lib/sessions.ts');
  const links = [wifi('127.0.0.1:1', 'R3C'), wifi('adb-R3C-x._adb-tls-connect._tcp', 'R3C'), usb('R3C', 'R3C')];
  const serials = (selected) => listedDevices(links, [saved('R3C', 'online')], selected).map((entry) => entry.serial);
  assert.deepEqual(serials(''), ['R3C', '127.0.0.1:1']);
  assert.deepEqual(serials(links[1].serial), ['R3C', links[1].serial]);
});

test('a phone that is really gone moves to the saved list once', () => {
  const { listedDevices, awayPhones } = require('../ui/src/lib/sessions.ts');
  for (const phase of ['waiting', 'connecting', 'refused', 'paused']) {
    const phones = [saved('R3C', phase)];
    const listed = listedDevices([pending('127.0.0.1:1', 'R3C', 'offline')], phones, '');
    assert.deepEqual(listed, []);
    assert.deepEqual(awayPhones(phones, listed).map((phone) => phone.id), ['R3C']);
  }
});

test('phones that nobody saved are still listed whatever their state', () => {
  const { listedDevices } = require('../ui/src/lib/sessions.ts');
  const devices = [device('USB2', null, 'unauthorized'), device('10.0.0.3:5555', null, 'offline')];
  assert.deepEqual(listedDevices(devices, [], '').map((entry) => entry.state).sort(), ['offline', 'unauthorized']);
});

test('a saved phone is shown at its network address and not at the relay port', () => {
  const { placeOf } = require('../ui/src/lib/sessions.ts');
  const phone = { address: '192.168.0.9:45617' };
  assert.equal(placeOf('127.0.0.1:37535', phone), '192.168.0.9:45617');
  assert.equal(placeOf('USB1', phone), 'USB1');
  assert.equal(placeOf('emulator-5554', undefined), 'emulator-5554');
  assert.equal(placeOf('192.168.0.9:1', undefined), '192.168.0.9:1');
});

test('the selection only waits for a phone that is expected back', () => {
  const { isExpectedBack } = require('../ui/src/lib/sessions.ts');
  const expected = (phase) => isExpectedBack([saved('R3C', phase)], 'R3C');
  assert.deepEqual(['online', 'returning', 'connecting', 'waiting', 'refused', 'paused'].filter(expected), [
    'online',
    'returning'
  ]);
  assert.equal(isExpectedBack([saved('R3C', 'returning')], 'OTHER'), false);
});

test('the selection waits for a saved phone that dropped and follows it to its new port', () => {
  const current = { serial: '127.0.0.1:37535', identity: 'R3C' };
  const redmi = device('USB1', 'P1');
  const waiting = followSelection(current, [pending('127.0.0.1:37535', 'R3C', 'offline'), redmi], () => false);
  assert.deepEqual(waiting, current);
  assert.deepEqual(followSelection(waiting, [redmi, device('127.0.0.1:2992', 'R3C')], () => false), {
    serial: '127.0.0.1:2992',
    identity: 'R3C'
  });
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
