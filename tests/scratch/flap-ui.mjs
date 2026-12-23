import { chromium } from 'playwright';
import { createReadStream, existsSync } from 'node:fs';
import { createServer } from 'node:http';
import { extname, join, resolve } from 'node:path';

const DIST = resolve(import.meta.dirname, '..', '..', 'dist');
const TYPES = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.woff2': 'font/woff2' };
const server = createServer((req, res) => {
  const path = join(DIST, new URL(req.url, 'http://x').pathname.replace(/\/$/, '/index.html'));
  if (!existsSync(path)) return res.writeHead(404).end();
  res.writeHead(200, { 'content-type': TYPES[extname(path)] ?? 'application/octet-stream' });
  createReadStream(path).pipe(res);
});
await new Promise((ready) => server.listen(0, '127.0.0.1', ready));

const browser = await chromium.launch({ headless: true });
const page = await (await browser.newContext({ viewport: { width: 1440, height: 900 } })).newPage();
const errors = [];
page.on('pageerror', (error) => errors.push(String(error)));
await page.addInitScript(() => {
  const handlers = {};
  const usb = { serial: 'EAIZ', state: 'device', model: '2303CRA44A', transport: 'USB', identity: 'EAIZ', owner: null };
  const wifi = (port, state, identity, owner) => ({
    serial: `127.0.0.1:${port}`, state, model: state === 'device' ? 'SM S931B' : 'Android device', transport: 'Wi-Fi', identity, owner
  });
  const known = (phase, serials) => [
    { id: 'R3C', name: 'SM-S931B', address: '192.168.0.9:45617', autoConnect: true, lastSeen: 1797995700, phase, serials, error: null }
  ];
  const state = { devices: [wifi(37535, 'device', 'R3C', null), usb], known: known('online', ['127.0.0.1:37535']) };
  const emit = (event, payload) => (handlers[event] ?? []).forEach((id) => window[`_${id}`]({ event, id, payload }));
  window.play = async (cycles) => {
    const pause = (ms) => new Promise((done) => setTimeout(done, ms));
    const devices = (list) => { state.devices = list; emit('devices-changed', list); };
    const phones = (list) => { state.known = list; emit('known-devices-changed', list); };
    let port = 37535;
    for (let n = 0; n < cycles; n += 1) {
      devices([wifi(port, 'offline', null, 'R3C'), usb]);
      await pause(20);
      phones(known('returning', []));
      await pause(40);
      devices([usb]);
      await pause(40);
      port = 10000 + ((n * 7919) % 50000);
      devices([usb, wifi(port, 'device', null, 'R3C')]);
      await pause(40);
      devices([usb, wifi(port, 'device', 'R3C', null)]);
      await pause(20);
      phones(known('online', [`127.0.0.1:${port}`]));
      await pause(40);
    }
  };
  const answers = {
    list_devices: () => state.devices, known_devices: () => state.known, list_avds: () => [], list_device_profiles: () => [],
    list_system_images: () => [], adb_server_version: () => ({ version: '1.0.41', path: 'adb' }), mirror_sessions: () => [],
    device_info: ({ serial }) => ({ serial, model: serial === 'EAIZ' ? '2303CRA44A' : 'SM-S931B', androidVersion: '17', sdk: '37', resolution: '1080x2340', charging: true }),
    display_geometry: () => ({ width: 1080, height: 2340, rotation: 0 })
  };
  const label = { label: 'main', windowLabel: 'main' };
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
  window.__TAURI_INTERNALS__ = {
    metadata: { currentWindow: label, currentWebview: label, windows: [label], webviews: [label] },
    transformCallback: (callback) => { const id = Math.floor(Math.random() * 1e9); window[`_${id}`] = callback ?? (() => {}); return id; },
    unregisterCallback: () => {}, convertFileSrc: (path) => path,
    invoke: async (command, args) => {
      if (command === 'plugin:event|listen') { (handlers[args.event] ??= []).push(args.handler); return args.handler; }
      return answers[command]?.(args ?? {}) ?? null;
    }
  };
});
await page.goto(`http://127.0.0.1:${server.address().port}/`, { waitUntil: 'load' });
await page.waitForFunction(() => document.querySelectorAll('.dev-list li').length === 2, null, { timeout: 8000 });

const result = await page.evaluate(async (cycles) => {
  const seen = { frames: 0, layouts: {}, states: {}, counts: {}, removed: 0, saved: 0, pill: {} };
  const bump = (bag, key) => { bag[key] = (bag[key] ?? 0) + 1; };
  new MutationObserver((records) => records.forEach((record) => record.removedNodes.forEach((node) => {
    if (node.nodeName === 'LI' || node.nodeName === 'SECTION') seen.removed += 1;
  }))).observe(document.querySelector('.dev-scroll'), { childList: true, subtree: true });
  let running = true;
  const sample = () => {
    seen.frames += 1;
    const rows = [...document.querySelectorAll('.dev-list li')];
    bump(seen.layouts, rows.map((row) => `${row.querySelector('b').textContent}@${Math.round(row.getBoundingClientRect().top)}`).join(' + '));
    bump(seen.states, rows.find((row) => row.textContent.includes('S931B'))?.querySelector('.dev-state')?.textContent ?? 'MISSING');
    bump(seen.counts, document.querySelector('.nav-count')?.textContent ?? '?');
    bump(seen.pill, document.querySelector('.device-pill')?.textContent ?? '?');
    seen.saved += document.querySelectorAll('[aria-label="Saved phones"], [aria-label="Celulares salvos"]').length;
    if (running) requestAnimationFrame(sample);
  };
  requestAnimationFrame(sample);
  await window.play(cycles);
  running = false;
  return seen;
}, 40);
console.log(JSON.stringify(result, null, 1));
console.log('page errors:', errors.length, errors.slice(0, 2));
await page.screenshot({ path: process.argv[2] });
const steady = [result.layouts, result.pill, result.counts].every((bag) => Object.keys(bag).length === 1) && result.removed === 0 && result.saved === 0 && errors.length === 0;
console.log(steady ? 'STEADY' : 'FLICKERS');
await browser.close();
server.close();
process.exitCode = steady ? 0 : 1;
