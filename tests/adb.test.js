'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const { parseDevices, parseBattery } = require('../src/main/adb');

test('parseDevices parses adb devices -l output correctly', () => {
  const output = `List of devices attached
RX2T70165JE            device product:gta4xlvexx model:SM_P619 device:gta4xlve transport_id:10
192.168.1.50:5555      device product:gta4xlvexx model:SM_P619 device:gta4xlve transport_id:11
offline_device        offline product:dummy model:dummy device:dummy transport_id:12
`;
  const devices = parseDevices(output);
  assert.equal(devices.length, 3);
  assert.equal(devices[0].serial, 'RX2T70165JE');
  assert.equal(devices[0].state, 'device');
  assert.equal(devices[0].model, 'SM P619');
  assert.equal(devices[0].transport, 'USB');
  assert.equal(devices[1].transport, 'Wi-Fi');
});

test('parseBattery parses dumpsys battery output correctly', () => {
  const output = `Current Battery Service state:
  AC powered: false
  USB powered: true
  Wireless powered: false
  status: 2
  health: 2
  present: true
  level: 85
  scale: 100
  temperature: 312
`;
  const bat = parseBattery(output);
  assert.equal(bat.level, 85);
  assert.equal(bat.status, 2);
  assert.equal(bat.temperature, 31.2);
  assert.equal(bat.powered, true);
});
