'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const { buildArgs, buildRecordArgs, PRESETS } = require('../src/main/scrcpy');

test('buildArgs generates correct CLI options for scrcpy', () => {
  const args = buildArgs('RX2T70165JE', {
    maxSize: 1920,
    maxFps: 60,
    bitrate: '12M',
    audio: false,
    stayAwake: true,
    showTouches: true,
    windowTitle: 'Custom Title',
  });

  assert.ok(args.includes('-s'), 'Should include -s flag');
  assert.ok(args.includes('RX2T70165JE'), 'Should include target serial');
  assert.ok(args.includes('--max-size'), 'Should include --max-size');
  assert.ok(args.includes('1920'), 'Should set max-size value');
  assert.ok(args.includes('--no-audio'), 'Should include --no-audio flag when audio is false');
  assert.ok(args.includes('--stay-awake'), 'Should include --stay-awake');
  assert.ok(args.includes('--show-touches'), 'Should include --show-touches');
  assert.ok(args.includes('Custom Title'), 'Should set custom window title');
});

test('buildRecordArgs generates recording options with file output', () => {
  const args = buildRecordArgs('RX2T70165JE', { recordFps: 30, recordBitrate: 16 }, 'C:/temp/test.mp4');
  assert.ok(args.includes('--no-window'), 'Should include --no-window flag for background recording');
  assert.ok(args.includes('--record'), 'Should include --record flag');
  assert.ok(args.includes('C:/temp/test.mp4'), 'Should include destination video file path');
});

test('PRESETS exports valid configuration options', () => {
  assert.ok(PRESETS.development, 'development preset should exist');
  assert.ok(PRESETS.recording, 'recording preset should exist');
  assert.equal(PRESETS.development.maxFps, 60);
});
