/* Headless screenshot capture & runtime verification for DroidDock Flagship UI.
   Injects full Tauri v2 __TAURI_INTERNALS__ mock (matching ui/src/lib/types.ts 1:1)
   plus a local RFC-6455 WebSocket 0x02 RGBA stream so PhoneStage + mirrorDecoder.worker.ts
   render a live 60 FPS Android 15 frame onto OffscreenCanvas. */

import { chromium } from 'playwright';
import { createServer as createViteServer } from 'vite';
import http from 'node:http';
import crypto from 'node:crypto';
import { resolve, join } from 'node:path';
import { mkdirSync } from 'node:fs';

const ROOT = resolve(import.meta.dirname, '..', '..');
const OUT_DIR = process.argv[2] || join(ROOT, 'tests', 'scratch');
mkdirSync(OUT_DIR, { recursive: true });

const WIDTH = 1440;
const HEIGHT = 900;

/** Build a crisp 270x600 RGBA Android 15 home screen frame wrapped in DroidDock's 0x02 binary header. */
function buildMockRgbaFrame(w = 270, h = 600, tick = 0) {
  const headerLen = 6;
  const buf = Buffer.allocUnsafe(headerLen + w * h * 4);
  buf[0] = 0x02; // FRAME_TYPE_RGBA
  buf[1] = 0x01; // pixelFormat = RGBA (4 bytes/px)
  buf.writeUInt16LE(w, 2);
  buf.writeUInt16LE(h, 4);

  for (let y = 0; y < h; y++) {
    const ny = y / h;
    for (let x = 0; x < w; x++) {
      const nx = x / w;
      const off = headerLen + (y * w + x) * 4;

      // Deep Obsidian-to-Emerald/Cyan Material You atmospheric wallpaper
      const glow1 = Math.exp(-((nx - 0.32) ** 2 + (ny - 0.28) ** 2) * 7.5);
      const glow2 = Math.exp(-((nx - 0.72) ** 2 + (ny - 0.62) ** 2) * 6.5);
      let r = Math.round(11 + glow1 * 16 + glow2 * 14);
      let g = Math.round(16 + glow1 * 115 + glow2 * 92);
      let b = Math.round(26 + glow1 * 88 + glow2 * 138);

      // Status bar subtle tint (top 26px)
      if (y < 26) {
        r = Math.round(r * 0.7);
        g = Math.round(g * 0.7);
        b = Math.round(b * 0.75);
      }

      // Clock / status bar pills (y: 10..15)
      if (y >= 10 && y <= 15) {
        if ((x >= 22 && x <= 52) || (x >= w - 58 && x <= w - 42) || (x >= w - 36 && x <= w - 18)) {
          r = 228; g = 236; b = 244;
        }
      }

      // Hero Widget card (x: 22..w-22, y: 58..156)
      if (x >= 22 && x <= w - 22 && y >= 58 && y <= 156) {
        const border = x === 22 || x === w - 22 || y === 58 || y === 156;
        if (border) {
          r = 52; g = 211; b = 153;
        } else {
          r = Math.round(r * 0.45 + 16);
          g = Math.round(g * 0.45 + 28);
          b = Math.round(b * 0.45 + 36);
          // Inner accent bar + text lines
          if (x >= 38 && x <= 118 && y >= 78 && y <= 88) {
            r = 52; g = 211; b = 153;
          } else if (x >= 38 && x <= 185 && y >= 102 && y <= 109) {
            r = 220; g = 230; b = 240;
          } else if (x >= 38 && x <= 150 && y >= 120 && y <= 126) {
            r = 138; g = 152; b = 168;
          }
        }
      }

      // 4x2 App icons grid
      for (let row = 0; row < 2; row++) {
        for (let col = 0; col < 4; col++) {
          const cx = 45 + col * 60;
          const cy = 220 + row * 74;
          const dx = x - cx;
          const dy = y - cy;
          if (dx * dx + dy * dy <= 21 * 21) {
            if ((row + col) % 3 === 0) { r = 16; g = 185; b = 129; }
            else if ((row + col) % 3 === 1) { r = 6; g = 182; b = 212; }
            else { r = 38; g = 52; b = 72; }
            if (dx * dx + dy * dy <= 8 * 8) {
              r = 240; g = 248; b = 255;
            }
          }
        }
      }

      // Search pill near dock (y: 492..522, x: 24..w-24)
      if (x >= 24 && x <= w - 24 && y >= 492 && y <= 522) {
        r = 24; g = 32; b = 44;
        if (y === 492 || y === 522) { r = 46; g = 60; b = 78; }
        if (x >= 40 && x <= 52 && y >= 503 && y <= 511) { r = 56; g = 189; b = 248; }
        if (x >= 62 && x <= 168 && y >= 505 && y <= 510) { r = 160; g = 174; b = 190; }
      }

      // Bottom gesture bar (y: h-14..h-10, x: w/2-36..w/2+36)
      if (y >= h - 14 && y <= h - 10 && x >= Math.floor(w / 2) - 36 && x <= Math.floor(w / 2) + 36) {
        r = 230; g = 236; b = 242;
      }

      // Subtle animated scan pulse so consecutive frames advance cleanly
      if (Math.abs(y - ((tick * 12) % h)) < 1) {
        g = Math.min(255, g + 4);
      }

      buf[off] = r;
      buf[off + 1] = g;
      buf[off + 2] = b;
      buf[off + 3] = 255;
    }
  }
  return buf;
}

function wrapWsBinaryFrame(payload) {
  const len = payload.length;
  let header;
  if (len < 126) {
    header = Buffer.alloc(2);
    header[0] = 0x82;
    header[1] = len;
  } else if (len < 65536) {
    header = Buffer.alloc(4);
    header[0] = 0x82;
    header[1] = 126;
    header.writeUInt16BE(len, 2);
  } else {
    header = Buffer.alloc(10);
    header[0] = 0x82;
    header[1] = 127;
    header.writeUInt32BE(0, 2);
    header.writeUInt32BE(len, 6);
  }
  return Buffer.concat([header, payload]);
}

async function startMockMirrorWsServer() {
  const frame0 = wrapWsBinaryFrame(buildMockRgbaFrame(270, 600, 0));
  const frame1 = wrapWsBinaryFrame(buildMockRgbaFrame(270, 600, 8));
  const sockets = new Set();

  const server = http.createServer((_req, res) => {
    res.writeHead(200);
    res.end('ok');
  });

  server.on('upgrade', (req, socket) => {
    const key = req.headers['sec-websocket-key'];
    if (!key) {
      socket.destroy();
      return;
    }
    const accept = crypto
      .createHash('sha1')
      .update(key + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11')
      .digest('base64');
    socket.write(
      'HTTP/1.1 101 Switching Protocols\r\n' +
        'Upgrade: websocket\r\n' +
        'Connection: Upgrade\r\n' +
        `Sec-WebSocket-Accept: ${accept}\r\n\r\n`
    );
    socket.setNoDelay(true);
    sockets.add(socket);

    let count = 0;
    const sendFrame = () => {
      if (socket.destroyed) return;
      try {
        socket.write(count % 2 === 0 ? frame0 : frame1);
        count++;
      } catch {
        // ignore closed socket
      }
    };
    sendFrame();
    const interval = setInterval(sendFrame, 16);

    socket.on('error', () => {});
    socket.on('close', () => {
      clearInterval(interval);
      sockets.delete(socket);
    });
  });

  await new Promise((resolveListen) => server.listen(0, '127.0.0.1', resolveListen));
  const address = server.address();
  return {
    port: address.port,
    close: () => {
      for (const s of sockets) s.destroy();
      return new Promise((r) => server.close(() => r()));
    }
  };
}

function makeTauriMockScript(wsPort) {
  return `
(() => {
  let perfIdx = 0;
  const perfSeries = [
    { fps: 59.8, jank: 1, cpu: 19.4, freeKb: 3920000, p50: 7.8, p90: 11.4, p99: 14.9 },
    { fps: 60.0, jank: 0, cpu: 21.8, freeKb: 3860000, p50: 7.6, p90: 10.9, p99: 13.8 },
    { fps: 58.6, jank: 2, cpu: 27.5, freeKb: 3790000, p50: 8.4, p90: 13.2, p99: 16.4 },
    { fps: 59.4, jank: 1, cpu: 23.1, freeKb: 3810000, p50: 8.0, p90: 12.1, p99: 15.2 },
    { fps: 57.9, jank: 3, cpu: 31.2, freeKb: 3710000, p50: 8.9, p90: 14.1, p99: 17.6 },
    { fps: 59.9, jank: 0, cpu: 20.6, freeKb: 3750000, p50: 7.7, p90: 11.2, p99: 14.3 },
    { fps: 60.0, jank: 1, cpu: 18.9, freeKb: 3780000, p50: 7.5, p90: 10.8, p99: 13.9 },
    { fps: 59.6, jank: 1, cpu: 22.4, freeKb: 3740000, p50: 7.9, p90: 11.6, p99: 14.6 },
  ];

  let mirrorActive = false;
  const eventListeners = new Map();

  function makeMockPngDataUrl() {
    const c = document.createElement('canvas');
    c.width = 360;
    c.height = 800;
    const ctx = c.getContext('2d');
    if (ctx) {
      const grad = ctx.createLinearGradient(0, 0, 360, 800);
      grad.addColorStop(0, '#0b131e');
      grad.addColorStop(0.5, '#0f2926');
      grad.addColorStop(1, '#091522');
      ctx.fillStyle = grad;
      ctx.fillRect(0, 0, 360, 800);
      ctx.fillStyle = '#34d399';
      ctx.fillRect(32, 84, 296, 120);
    }
    return c.toDataURL('image/png');
  }

  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = {
    unregisterListener: () => {},
  };

  window.__TAURI_INTERNALS__ = {
    metadata: {
      currentWindow: { label: 'main' },
      currentWebview: { windowLabel: 'main', label: 'main' },
      windows: [{ label: 'main' }],
      webviews: [{ windowLabel: 'main', label: 'main' }],
    },
    transformCallback: (cb) => {
      const id = Math.floor(Math.random() * 1e9);
      window['_' + id] = cb || (() => {});
      return id;
    },
    unregisterCallback: () => {},
    convertFileSrc: (p) => p,
    invoke: async (cmd, args) => {
      if (cmd === 'plugin:event|listen') {
        const handlerId = args?.handler;
        const evName = args?.event;
        if (evName && handlerId) {
          const list = eventListeners.get(evName) || [];
          list.push(handlerId);
          eventListeners.set(evName, list);
          if (evName === 'logcat-batch') {
            setTimeout(() => {
              const fn = window['_' + handlerId];
              if (fn) {
                fn({
                  event: 'logcat-batch',
                  id: 1,
                  payload: [
                    '11-18 12:00:01.104  1420  1488 I ActivityTaskManager: Displayed com.example.flagship/.MainActivity: +182ms',
                    '11-18 12:00:01.215  2810  2842 D VulkanRenderer: Swapchain initialized (1080x2400 @ 120Hz)',
                    '11-18 12:00:01.340  2810  2810 I Choreographer: Frame pipeline steady: 0 janky frames in 120 vsyncs',
                    '11-18 12:00:01.512  1420  1510 D ConnectivityService: NetworkAgentInfo [WIFI () - 104] validation passed'
                  ]
                });
              }
            }, 60);
          }
        }
        return Math.floor(Math.random() * 10000) + 1;
      }
      if (cmd.startsWith('plugin:event|')) return null;
      if (cmd.startsWith('plugin:window|')) return null;
      if (cmd.startsWith('plugin:webview|')) return null;
      if (cmd.startsWith('plugin:')) return null;

      switch (cmd) {
        case 'list_devices':
          return [
            { serial: 'emulator-5554', state: 'device', model: 'Pixel 8 Pro', transport: 'local' },
            { serial: 'R5CX9082KLA', state: 'device', model: 'Galaxy S24 Ultra', transport: 'usb' },
            { serial: '192.168.1.48:5555', state: 'device', model: 'Pixel 9', transport: 'wifi' }
          ];
        case 'device_info':
          return {
            serial: args?.serial || 'emulator-5554',
            model: args?.serial === 'R5CX9082KLA' ? 'Galaxy S24 Ultra' : args?.serial === '192.168.1.48:5555' ? 'Pixel 9' : 'Pixel 8 Pro',
            androidVersion: '15',
            sdk: '35',
            resolution: '1344x2992',
            refreshRate: 120,
            batteryLevel: 88,
            charging: true
          };
        case 'display_geometry':
          return { width: 1080, height: 2400, rotation: 0 };
        case 'sdk_status':
          return {
            found: true,
            root: 'C:\\\\Android\\\\Sdk',
            avdmanager: true,
            emulator: true,
            sdkmanager: true
          };
        case 'list_avds':
          return [
            {
              name: 'Pixel_8_Pro_API_35',
              device: 'pixel_8_pro (Google)',
              target: 'Android 15.0 (API level 35)',
              abi: 'google_apis_playstore/x86_64',
              path: 'C:\\\\Users\\\\Dev\\\\.android\\\\avd\\\\Pixel_8_Pro_API_35.avd'
            },
            {
              name: 'Pixel_Fold_API_34',
              device: 'pixel_fold (Google)',
              target: 'Android 14.0 (API level 34)',
              abi: 'google_apis_playstore/x86_64',
              path: 'C:\\\\Users\\\\Dev\\\\.android\\\\avd\\\\Pixel_Fold_API_34.avd'
            },
            {
              name: 'Pixel_Tablet_API_35',
              device: 'pixel_tablet (Google)',
              target: 'Android 15.0 (API level 35)',
              abi: 'google_apis/x86_64',
              path: 'C:\\\\Users\\\\Dev\\\\.android\\\\avd\\\\Pixel_Tablet_API_35.avd'
            }
          ];
        case 'list_device_profiles':
          return [
            { id: 'pixel_8_pro', name: 'Pixel 8 Pro', oem: 'Google', tag: 'google_apis_playstore', category: 'Phone' },
            { id: 'pixel_fold', name: 'Pixel Fold', oem: 'Google', tag: 'google_apis_playstore', category: 'Foldable' },
            { id: 'pixel_tablet', name: 'Pixel Tablet', oem: 'Google', tag: 'google_apis', category: 'Tablet' },
            { id: 'galaxy_s24', name: 'Galaxy S24 Ultra', oem: 'Samsung', tag: '', category: 'Phone' }
          ];
        case 'list_system_images':
          return [
            'system-images;android-35;google_apis_playstore;x86_64',
            'system-images;android-34;google_apis_playstore;x86_64'
          ];
        case 'avd_name':
          return args?.serial === 'emulator-5554' ? 'Pixel_8_Pro_API_35' : '';
        case 'adb_server_version':
          return { version: '35.0.2', path: 'C:\\\\Android\\\\Sdk\\\\platform-tools\\\\adb.exe' };
        case 'emulator_info':
          return {
            version: '35.3.11.0',
            path: 'C:\\\\Android\\\\Sdk\\\\emulator\\\\emulator.exe',
            revision: '35.3.11',
            installed: true
          };
        case 'start_canvas_mirror':
          mirrorActive = true;
          return {
            wsUrl: 'ws://127.0.0.1:${wsPort}',
            mode: 'emulator-grpc',
            width: 270,
            height: 600,
            note: 'Emulator gRPC stream'
          };
        case 'stop_mirror':
          mirrorActive = false;
          return null;
        case 'mirror_running':
          return mirrorActive;
        case 'mirror_fps':
          return mirrorActive ? 60 : 0;
        case 'mirror_renderer':
          return mirrorActive ? 'emulator-grpc (OffscreenCanvas)' : '';
        case 'record_running':
          return false;
        case 'proxy_status':
          return {
            running: true,
            port: 8888,
            captured: 24,
            caPath: 'C:\\\\Users\\\\Dev\\\\.droiddock\\\\ca.pem',
            caFingerprint: '9F:2A:8B:4C:11:E0',
            caInstalledSerial: 'emulator-5554'
          };
        case 'mcp_status':
          return {
            running: true,
            port: 8765,
            tools: 42,
            endpoint: 'http://127.0.0.1:8765/mcp',
            requests: 18,
            uptimeSeconds: 1420
          };
        case 'replay_status':
          return {
            running: true,
            serial: 'emulator-5554',
            seconds: 30,
            segmentSeconds: 5,
            segments: 6,
            capacity: 6,
            size: '1080x2400',
            elapsed: 184,
            lastError: '',
            outputDir: 'C:\\\\Users\\\\Dev\\\\Videos\\\\DroidDock',
            ffmpeg: 'ffmpeg 7.1'
          };
        case 'perf_sample': {
          const s = perfSeries[perfIdx % perfSeries.length];
          perfIdx += 1;
          return {
            fps: s.fps,
            jankyFrames: s.jank,
            totalFrames: 120,
            p50: s.p50,
            p90: s.p90,
            p99: s.p99,
            cpuPercent: s.cpu,
            memTotalKb: 8388608,
            memFreeKb: s.freeKb,
            top: [
              { name: 'com.example.flagship', cpu: '12.4%', mem: '312M' },
              { name: 'surfaceflinger', cpu: '5.1%', mem: '148M' },
              { name: 'system_server', cpu: '3.2%', mem: '420M' },
              { name: 'com.android.systemui', cpu: '1.7%', mem: '204M' }
            ]
          };
        }
        case 'battery_state':
          return {
            level: 88,
            status: 'Charging',
            charging: true,
            health: 'Good',
            temperature: 29.4,
            saver: false,
            overheated: false,
            present: true
          };
        case 'connectivity_state':
          return {
            airplaneMode: false,
            wifi: true,
            mobileData: true,
            bluetooth: true,
            location: true,
            wifiSsid: 'Studio-5GHz'
          };
        case 'live_telemetry':
          return {
            battery: {
              level: 88,
              status: 'Charging',
              charging: true,
              health: 'Good',
              temperature: 29.4,
              saver: false,
              overheated: false,
              present: true
            },
            connectivity: {
              airplaneMode: false,
              wifi: true,
              mobileData: true,
              bluetooth: true,
              location: true,
              wifiSsid: 'Studio-5GHz'
            }
          };
        case 'display_state':
          return {
            width: 1080,
            height: 2400,
            density: 420,
            rotation: 0,
            refreshRate: 120,
            fontScale: 1.0,
            darkTheme: true,
            locale: 'en-US',
            timezone: 'America/Sao_Paulo',
            showTouches: false,
            demoMode: false,
            statusBarDemo: false
          };
        case 'sensor_state':
          return { sensors: [{ name: 'BMI260 Accelerometer', vendor: 'Bosch', value: '0.0, 9.81, 0.1' }] };
        case 'cellular_state':
          return { network: '5G NR', voiceState: 'In service', dataState: 'Connected', signal: '-78 dBm', operator: 'Android WiFi' };
        case 'load_profiles':
          return {};
        case 'device_kind':
          return { serial: args?.serial || 'emulator-5554', isEmulator: true, reason: 'serial starts with emulator-' };
        case 'catalog_list':
          return {
            available: 12,
            installed: 2,
            variants: 3,
            installedBytes: 3221225472,
            apis: ['35', '34'],
            variantNames: ['Google Play', 'Google APIs'],
            abis: ['x86_64'],
            images: []
          };
        case 'catalog_install_status':
          return { running: false, image: '', progress: 0, lastLine: '', finished: false, ok: true, log: [] };
        case 'pkg_list':
          return [
            { package: 'com.example.flagship', label: 'Flagship Studio', system: false, path: '/data/app/base.apk', versionCode: '142' },
            { package: 'com.google.android.apps.maps', label: 'Maps', system: false, path: '/data/app/maps.apk', versionCode: '119800' },
            { package: 'com.android.systemui', label: 'System UI', system: true, path: '/system_ext/priv-app/SystemUI.apk', versionCode: '35' }
          ];
        case 'proxy_requests':
        case 'proxy_requests_summary':
          return [];
        case 'screen_png':
          return makeMockPngDataUrl();
        case 'set_mirror_bounds':
        case 'window_command':
        case 'resume_mirror_surface':
          return null;
        default:
          console.log('[mock-tauri] unhandled:', cmd, JSON.stringify(args));
          return null;
      }
    }
  };
})();
`;
}

async function captureScreenshots() {
  const wsServer = await startMockMirrorWsServer();
  const viteServer = await createViteServer({
    root: join(ROOT, 'ui'),
    configFile: join(ROOT, 'vite.config.ts'),
    server: { port: 0, host: '127.0.0.1' }
  });
  await viteServer.listen();
  const vitePort = viteServer.httpServer.address().port;
  const baseUrl = `http://127.0.0.1:${vitePort}`;
  console.log(`Vite server at ${baseUrl}, Mock WS server at ws://127.0.0.1:${wsServer.port}`);

  const browser = await chromium.launch({ headless: true });
  const errors = [];
  const consoleErrors = [];
  const mockScript = makeTauriMockScript(wsServer.port);

  async function withPage(name, colorScheme, fn) {
    const context = await browser.newContext({
      viewport: { width: WIDTH, height: HEIGHT },
      colorScheme,
      deviceScaleFactor: 1
    });
    await context.addInitScript(mockScript);
    await context.addInitScript((theme) => {
      localStorage.setItem('droiddock-theme', theme);
      localStorage.setItem('droiddock.locale', 'en');
    }, colorScheme);

    const page = await context.newPage();
    page.on('pageerror', (err) => {
      const msg = `[pageerror:${name}] ${err.stack || err.message}`;
      errors.push(msg);
      console.error(msg);
    });
    page.on('console', (msg) => {
      if (msg.type() === 'error') {
        const text = `[console.error:${name}] ${msg.text()}`;
        consoleErrors.push(text);
        console.error(text);
      }
    });

    await page.goto(baseUrl, { waitUntil: 'networkidle', timeout: 20000 });
    await page.waitForSelector('.shell', { timeout: 10000 });
    await page.waitForTimeout(600);

    await fn(page);

    const outPath = join(OUT_DIR, `${name}.png`);
    await page.screenshot({ path: outPath, fullPage: false });
    console.log(`Saved: ${outPath}`);

    await page.close();
    await context.close();
  }

  try {
    // 1. Devices view (Dark) — hover first running device card slightly for spotlight glow
    await withPage('ui_devices_dark', 'dark', async (page) => {
      const firstRow = await page.$('.dv-row, .spotlight-surface');
      if (firstRow) {
        const box = await firstRow.boundingBox();
        if (box) await page.mouse.move(box.x + 120, box.y + box.height / 2);
      }
      await page.waitForTimeout(400);
    });

    // 2. Live Studio view (Dark) — navigate to Live & start 60 FPS canvas mirror stream
    await withPage('ui_live_studio', 'dark', async (page) => {
      await page.click('[data-nav-id="live"]');
      await page.waitForTimeout(500);
      // Click "Start mirror" inside PhoneStage or toolbar so real 60 FPS OffscreenCanvas renders!
      const startBtn = await page.$('.mirror-empty-action button, button:has-text("Start mirror")');
      if (startBtn) {
        await startBtn.click();
        await page.waitForTimeout(1200);
      }
    });

    // 3. Performance Bento view (Dark) — navigate to Performance, collect 7 samples for rich Cyan sparklines, and verify Design navigation too
    await withPage('ui_performance_bento', 'dark', async (page) => {
      // Quick check on Design view first to ensure 0 runtime errors there too
      await page.click('[data-nav-id="design"]');
      await page.waitForTimeout(500);

      // Navigate to Performance view
      await page.click('[data-nav-id="performance"]');
      await page.waitForTimeout(400);
      for (let i = 0; i < 6; i++) {
        const refreshBtn = await page.$('button:has-text("Refresh")');
        if (refreshBtn) {
          await refreshBtn.click();
          await page.waitForTimeout(120);
        }
      }
      await page.waitForTimeout(350);
    });

    // 4. Light Mode validation (Devices view with droiddock-theme = 'light')
    await withPage('ui_light_mode', 'light', async (page) => {
      await page.waitForTimeout(500);
    });
  } finally {
    await browser.close();
    await viteServer.close();
    await wsServer.close();
  }

  console.log(`\nSummary: ${errors.length} pageerrors, ${consoleErrors.length} console.errors`);
  if (errors.length > 0) {
    process.exitCode = 1;
  }
}

captureScreenshots().catch((err) => {
  console.error(err);
  process.exit(1);
});
