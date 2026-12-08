'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('path');

const { findBundledScrcpyDir, resolveBinaries, PROJECT_ROOT } = require('../src/main/paths');

test('findBundledScrcpyDir finds scrcpy folder in project root', () => {
  const dir = findBundledScrcpyDir(PROJECT_ROOT);
  assert.ok(dir, 'Bundled scrcpy directory should be found');
});

test('resolveBinaries resolves valid binary paths', () => {
  const bins = resolveBinaries({}, PROJECT_ROOT);
  assert.ok(bins.scrcpyPath, 'scrcpyPath should be set');
  assert.ok(bins.adbPath, 'adbPath should be set');
});
