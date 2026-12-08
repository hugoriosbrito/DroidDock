import { chromium } from 'playwright';
import { createServer } from 'vite';
import { resolve, join } from 'node:path';

const ROOT = resolve(import.meta.dirname, '..', '..');
const s = await createServer({ root: join(ROOT, 'ui'), configFile: join(ROOT, 'vite.config.ts'), server: { port: 0, host: '127.0.0.1' } });
await s.listen();
const url = 'http://127.0.0.1:' + s.httpServer.address().port;
const b = await chromium.launch({ headless: true });
const c = await b.newContext({ viewport: { width: 1440, height: 900 } });
await c.addInitScript(() => {
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
  window.__TAURI_INTERNALS__ = {
    metadata: { currentWindow: { label: 'main' }, currentWebview: { windowLabel: 'main', label: 'main' }, windows: [{ label: 'main' }], webviews: [{ windowLabel: 'main', label: 'main' }] },
    transformCallback: (cb) => { const id = Math.floor(Math.random() * 1e9); window['_' + id] = cb || (() => {}); return id; },
    unregisterCallback: () => {},
    convertFileSrc: (p) => p,
    invoke: async (cmd) => {
      if (cmd.startsWith('plugin:')) return 1;
      if (cmd === 'list_devices') return [{ serial: 'emulator-5554', state: 'device', model: 'Pixel 8 Pro', transport: 'local' }];
      if (cmd === 'device_info') return { serial: 'emulator-5554', model: 'Pixel 8 Pro', androidVersion: '15', sdk: '35', resolution: '1080x2400', charging: true };
      if (cmd === 'display_geometry') return { width: 1080, height: 2400, rotation: 0 };
      if (cmd === 'list_avds') return [];
      if (cmd === 'list_device_profiles') return [];
      if (cmd === 'list_system_images') return [];
      if (cmd === 'adb_server_version') return { version: '35.0.2', path: 'adb' };
      if (cmd === 'avd_name') return 'Pixel_8_Pro';
      if (cmd === 'start_canvas_mirror') return { wsUrl: 'ws://127.0.0.1:9999', mode: 'emulator-grpc', width: 270, height: 600 };
      return null;
    }
  };
});
const p = await c.newPage();
await p.goto(url, { waitUntil: 'networkidle' });
await p.waitForSelector('.shell');
await p.click('[data-nav-id="live"]');
await p.waitForTimeout(500);
const beforeStart = await p.evaluate(() => {
  const stage = document.querySelector('.capture-stage');
  const surf = document.querySelector('.capture-surface');
  const vp = document.querySelector('.mirror-viewport');
  const parent = stage?.parentElement;
  return {
    parentRect: parent?.getBoundingClientRect(),
    stageRect: stage?.getBoundingClientRect(),
    surfRect: surf?.getBoundingClientRect(),
    vpStyle: vp?.getAttribute('style'),
    vpRect: vp?.getBoundingClientRect()
  };
});
console.log('BEFORE START:', JSON.stringify(beforeStart, null, 2));
await p.click('.mirror-empty-action button');
await p.waitForTimeout(500);
const afterStart = await p.evaluate(() => {
  const stage = document.querySelector('.capture-stage');
  const surf = document.querySelector('.capture-surface');
  const vp = document.querySelector('.mirror-viewport');
  const cv = document.querySelector('.mirror-canvas');
  return {
    stageRect: stage?.getBoundingClientRect(),
    surfRect: surf?.getBoundingClientRect(),
    surfComputed: surf ? { w: getComputedStyle(surf).width, h: getComputedStyle(surf).height } : null,
    vpStyle: vp?.getAttribute('style'),
    vpRect: vp?.getBoundingClientRect(),
    vpComputed: vp ? { w: getComputedStyle(vp).width, h: getComputedStyle(vp).height } : null,
    cvRect: cv?.getBoundingClientRect(),
    cvAttrs: cv ? { w: cv.width, h: cv.height } : null
  };
});
console.log('AFTER START:', JSON.stringify(afterStart, null, 2));
await b.close();
await s.close();
