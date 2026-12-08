'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('path');
const fs = require('fs');
const os = require('os');

const { Store, DEFAULTS } = require('../src/main/store');

test('Store initializes with default settings when file does not exist', () => {
  const tmpFile = path.join(os.tmpdir(), `droiddock-test-store-${Date.now()}.json`);
  try {
    const store = new Store(tmpFile);
    assert.equal(store.get('preset'), 'development');
    assert.equal(store.get('maxFps'), 60);
    assert.equal(store.get('codec'), 'h264');
  } finally {
    try { fs.unlinkSync(tmpFile); } catch {}
  }
});

test('Store persists changes and reloads updated data', () => {
  const tmpFile = path.join(os.tmpdir(), `droiddock-test-store-${Date.now()}.json`);
  try {
    const store1 = new Store(tmpFile);
    store1.set({ recordFormat: 'webm', maxFps: 45 });

    const store2 = new Store(tmpFile);
    assert.equal(store2.get('recordFormat'), 'webm');
    assert.equal(store2.get('maxFps'), 45);
  } finally {
    try { fs.unlinkSync(tmpFile); } catch {}
  }
});
