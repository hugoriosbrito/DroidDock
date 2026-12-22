/* Flagship UI/UX & 60 FPS Mirroring — Cross-Layer Contract Tests.
   Validates the new Duotone tokens, .emu-btn CSS primitives, logcatStore
   ring-buffer behavior, mirrorDecoder.worker binary frame contracts,
   api.ts bridge completeness, and i18n PT dictionary coverage.
   Run with: node --test tests/flagship-contracts.test.js */

import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, existsSync } from 'node:fs';
import { resolve, join } from 'node:path';

const ROOT = resolve(import.meta.dirname, '..');
const UI = join(ROOT, 'ui', 'src');

function readFile(rel) {
  return readFileSync(join(ROOT, rel), 'utf8');
}

// ---------------------------------------------------------------------------
// 1. Duotone Token Contracts
// ---------------------------------------------------------------------------

describe('Duotone design tokens', () => {
  const tokens = readFile('ui/src/styles/tokens.css');

  it('defines the Emerald accent (#3ddc84 dark / #0d8a47 light)', () => {
    assert.match(tokens, /--accent:\s*light-dark\(#0d8a47,\s*#3ddc84\)/);
  });

  it('defines the Cyan secondary accent (#38bdf8 dark / #0284c7 light)', () => {
    assert.match(tokens, /--accent-2:\s*light-dark\(#0284c7,\s*#38bdf8\)/);
  });

  it('defines --bg-well, --bg, --bg-alt, --surface, --surface-elevated', () => {
    for (const token of ['--bg-well', '--bg:', '--bg-alt', '--surface:', '--surface-elevated']) {
      assert.ok(tokens.includes(token), `Missing token ${token}`);
    }
  });

  it('uses oklch ONLY for the duotone gradient, never for neutrals', () => {
    // Strip CSS comments first, then check that oklch only appears in gradient lines
    const stripped = tokens.replace(/\/\*[\s\S]*?\*\//g, '');
    const oklchMatches = [...stripped.matchAll(/in oklch/g)];
    assert.ok(oklchMatches.length >= 1, 'Expected at least 1 oklch use (duotone gradient)');
    for (const match of oklchMatches) {
      const lineStart = stripped.lastIndexOf('\n', match.index) + 1;
      const lineEnd = stripped.indexOf('\n', match.index);
      const line = stripped.slice(lineStart, lineEnd).trim();
      assert.ok(
        line.includes('gradient') || line.includes('--duotone'),
        `oklch used outside gradient context: ${line}`
      );
    }
  });

  it('mixes all neutrals/alphas in oklab (not oklch)', () => {
    const oklab = [...tokens.matchAll(/color-mix\(in oklab/g)];
    assert.ok(oklab.length >= 5, `Expected >=5 oklab mixes, got ${oklab.length}`);
  });

  it('contains zero legacy orange hexes (#c96442, #e8c4b4)', () => {
    assert.ok(!tokens.includes('#c96442'), 'Legacy orange #c96442 found');
    assert.ok(!tokens.includes('#C96442'), 'Legacy orange #C96442 found');
    assert.ok(!tokens.includes('#e8c4b4'), 'Legacy peach #e8c4b4 found');
    assert.ok(!tokens.includes('#E8C4B4'), 'Legacy peach #E8C4B4 found');
  });

  it('declares @property --spot-opacity for animatable spotlight', () => {
    assert.match(tokens, /@property --spot-opacity/);
  });
});

// ---------------------------------------------------------------------------
// 2. .emu-btn 4-Layer CSS Rules
// ---------------------------------------------------------------------------

describe('.emu-btn tactile button system', () => {
  const kit = readFile('ui/src/styles/kit.css');

  it('defines .emu-btn base rule', () => {
    assert.match(kit, /\.emu-btn\s*\{/);
  });

  it('has .primary variant', () => {
    assert.match(kit, /\.emu-btn\.primary/);
  });

  it('has .duotone variant', () => {
    assert.match(kit, /\.emu-btn\.duotone/);
  });

  it('has .ghost variant', () => {
    assert.match(kit, /\.emu-btn\.ghost/);
  });

  it('has .danger variant', () => {
    assert.match(kit, /\.emu-btn\.danger/);
  });

  it('has .recording variant', () => {
    assert.match(kit, /\.emu-btn\.recording/);
  });

  it('has .sm and .icon-only size variants', () => {
    assert.match(kit, /\.emu-btn\.sm/);
    assert.match(kit, /\.emu-btn\.icon-only/);
  });

  it('applies inner shadows via box-shadow with inset', () => {
    // The active/pressed state uses inset shadows
    const insetCount = [...kit.matchAll(/inset\s+0/g)].length;
    assert.ok(insetCount >= 3, `Expected >=3 inset shadows, got ${insetCount}`);
  });

  it('uses padding-box / border-box for metallic rim layers', () => {
    assert.ok(
      kit.includes('padding-box') || kit.includes('border-box'),
      'Missing padding-box/border-box background-clip for metallic rim'
    );
  });

  it('contains zero backdrop-filter: blur (MWG compliance)', () => {
    const blurMatches = [...kit.matchAll(/backdrop-filter\s*:\s*[^;]*blur/g)];
    assert.equal(blurMatches.length, 0, 'backdrop-filter: blur found in kit.css');
  });
});

// ---------------------------------------------------------------------------
// 3. logcatStore Ring-Buffer / Batch Behavior
// ---------------------------------------------------------------------------

describe('logcatStore contracts', () => {
  const store = readFile('ui/src/lib/logcatStore.ts');

  it('defines MAX_LINES = 2500 ring buffer', () => {
    assert.match(store, /MAX_LINES\s*=\s*2500/);
  });

  it('throttles notifications to 80ms', () => {
    assert.match(store, /NOTIFY_THROTTLE_MS\s*=\s*80/);
  });

  it('listens to logcat-batch events', () => {
    assert.ok(store.includes("'logcat-batch'"), 'Missing logcat-batch listener');
  });

  it('provides legacy logcat-log fallback', () => {
    assert.ok(store.includes("'logcat-log'"), 'Missing logcat-log fallback listener');
  });

  it('exports useLogcatRawLines, useLogcatParsedLines, useLogcatItems, useLogcatCount', () => {
    for (const fn of ['useLogcatRawLines', 'useLogcatParsedLines', 'useLogcatItems', 'useLogcatCount']) {
      assert.ok(store.includes(`export function ${fn}`), `Missing export: ${fn}`);
    }
  });

  it('exports clearLogcatLines and setLogcatPaused', () => {
    assert.ok(store.includes('export function clearLogcatLines'), 'Missing clearLogcatLines');
    assert.ok(store.includes('export function setLogcatPaused'), 'Missing setLogcatPaused');
  });

  it('uses useSyncExternalStore for all hooks', () => {
    const uses = [...store.matchAll(/useSyncExternalStore/g)];
    assert.ok(uses.length >= 4, `Expected >=4 useSyncExternalStore calls, got ${uses.length}`);
  });
});

// ---------------------------------------------------------------------------
// 4. mirrorDecoder.worker.ts Binary Frame Contracts
// ---------------------------------------------------------------------------

describe('mirrorDecoder.worker binary protocol', () => {
  const worker = readFile('ui/src/workers/mirrorDecoder.worker.ts');

  it('handles 0x01 H.264 frames', () => {
    assert.ok(worker.includes('0x01'), 'Missing 0x01 H.264 kind check');
    assert.ok(worker.includes('handleH264Packet'), 'Missing handleH264Packet');
  });

  it('handles 0x02 raw emulator frames', () => {
    assert.ok(worker.includes('0x02'), 'Missing 0x02 raw kind check');
    assert.ok(worker.includes('handleRawEmulatorFrame'), 'Missing handleRawEmulatorFrame');
  });

  it('reads H.264 header: flags@1, width@2 LE, height@6 LE, ptsUs@10 LE, nalu@18', () => {
    assert.ok(worker.includes('getUint8(1)'), 'Missing flags at offset 1');
    assert.ok(worker.includes('getUint32(2, true)'), 'Missing width at offset 2 LE');
    assert.ok(worker.includes('getUint32(6, true)'), 'Missing height at offset 6 LE');
    assert.ok(worker.includes('getBigUint64(10, true)'), 'Missing ptsUs at offset 10 LE');
    assert.ok(worker.includes('new Uint8Array(buffer, 18)'), 'Missing nalu at offset 18');
  });

  it('reads RGBA header: pixelFormat@1, width@2 LE, height@6 LE, pixels@10', () => {
    // The raw handler reads pixelFormat, width, height from same offsets
    assert.ok(worker.includes('getUint8(1)'), 'Missing pixelFormat at offset 1');
    assert.ok(worker.includes('10 + needed'), 'Missing pixels at offset 10');
  });

  it('uses optimizeForLatency: true for WebCodecs', () => {
    assert.ok(worker.includes('optimizeForLatency: true'), 'Missing optimizeForLatency');
  });

  it('backpressures through the decode gate and asks the sender for a keyframe', () => {
    assert.ok(worker.includes('new DecodeGate()'), 'Missing decode gate');
    assert.ok(worker.includes('decodeQueueSize'), 'Missing decoder queue depth');
    assert.ok(worker.includes("type: 'keyframe'"), 'Missing keyframe request');
  });

  it('extracts SPS avc1.<PPCCLL> codec string', () => {
    assert.ok(worker.includes('avc1.'), 'Missing avc1. codec extraction');
    assert.ok(worker.includes('hexByte'), 'Missing hexByte helper');
  });

  it('closes each VideoFrame immediately after drawing', () => {
    assert.ok(worker.includes('frame.close()'), 'Missing frame.close()');
  });
});

// ---------------------------------------------------------------------------
// 5. api.ts Bridge Completeness
// ---------------------------------------------------------------------------

describe('api.ts Tauri command bridge', () => {
  const api = readFile('ui/src/lib/api.ts');

  it('exports startCanvasMirror calling start_canvas_mirror', () => {
    assert.ok(api.includes("startCanvasMirror"), 'Missing startCanvasMirror');
    assert.ok(api.includes("'start_canvas_mirror'"), 'Missing start_canvas_mirror invoke');
  });

  it('exports screenPng calling screen_png', () => {
    assert.ok(api.includes("screenPng"), 'Missing screenPng');
    assert.ok(api.includes("'screen_png'"), 'Missing screen_png invoke');
  });

  it('exports liveTelemetry calling live_telemetry with graceful fallback', () => {
    assert.ok(api.includes("liveTelemetry"), 'Missing liveTelemetry');
    assert.ok(api.includes("'live_telemetry'"), 'Missing live_telemetry invoke');
    // Graceful fallback on unknown command
    assert.ok(api.includes('unknown') || api.includes('not found'), 'Missing graceful fallback');
  });

  it('exports proxyRequestsSummary with sinceId and limit params', () => {
    assert.ok(api.includes("proxyRequestsSummary"), 'Missing proxyRequestsSummary');
    assert.ok(api.includes("sinceId"), 'Missing sinceId param');
    assert.ok(api.includes("'proxy_requests_summary'"), 'Missing proxy_requests_summary invoke');
  });

  it('exports proxyRequestDetail calling proxy_request_detail', () => {
    assert.ok(api.includes("proxyRequestDetail"), 'Missing proxyRequestDetail');
    assert.ok(api.includes("'proxy_request_detail'"), 'Missing proxy_request_detail invoke');
  });

  it('passes maxWidth/maxHeight to start_canvas_mirror (camelCase for Tauri v2)', () => {
    assert.ok(api.includes('maxWidth'), 'Missing maxWidth param');
    assert.ok(api.includes('maxHeight'), 'Missing maxHeight param');
  });
});

// ---------------------------------------------------------------------------
// 6. i18n PT Dictionary Completeness
// ---------------------------------------------------------------------------

describe('i18n PT dictionary', () => {
  const pt = readFile('ui/src/lib/i18n/pt.ts');

  it('has at least 150 translation entries', () => {
    // Count lines that look like key: value pairs
    const keyLines = pt.match(/^\s+['"]?\w/gm) || [];
    assert.ok(keyLines.length >= 150, `Expected >=150 entries, got ${keyLines.length}`);
  });

  it('contains flagship UI strings', () => {
    const required = ['Theme', 'Dark', 'Light', 'CPU', 'FPS', 'Memory'];
    for (const key of required) {
      assert.ok(
        pt.toLowerCase().includes(key.toLowerCase()),
        `Missing PT translation for: ${key}`
      );
    }
  });

  it('translates Android Auto', () => {
    assert.ok(pt.includes('Android Auto'), 'Missing Android Auto translation');
  });
});

// ---------------------------------------------------------------------------
// 7. Cross-Layer Structural Integrity
// ---------------------------------------------------------------------------

describe('cross-layer structural integrity', () => {
  it('lib.rs generate_handler registers all new commands', () => {
    const lib = readFile('src-tauri/src/lib.rs');
    const handler = lib.slice(lib.indexOf('generate_handler'));
    for (const cmd of [
      'screen_png',
      'start_canvas_mirror',
      'proxy_requests_summary',
      'proxy_request_detail',
      'live_telemetry'
    ]) {
      assert.ok(handler.includes(cmd), `Missing generate_handler registration: ${cmd}`);
    }
  });

  it('mirror_stream.rs defines MirrorStreamInfo with camelCase serde', () => {
    const ms = readFile('src-tauri/src/mirror_stream.rs');
    assert.ok(ms.includes('MirrorStreamInfo'), 'Missing MirrorStreamInfo');
    assert.ok(ms.includes('rename_all = "camelCase"'), 'Missing camelCase serde');
  });

  it('zero legacy orange hexes in any CSS file', () => {
    const cssDir = join(UI, 'styles');
    const files = ['tokens.css', 'kit.css'].map(f => readFileSync(join(cssDir, f), 'utf8'));
    files.push(readFileSync(join(UI, 'styles.css'), 'utf8'));
    const all = files.join('\n');
    assert.ok(!all.includes('#c96442'), 'Legacy #c96442 in CSS');
    assert.ok(!all.includes('#C96442'), 'Legacy #C96442 in CSS');
    assert.ok(!all.includes('#e8c4b4'), 'Legacy #e8c4b4 in CSS');
  });

  it('zero backdrop-filter: blur over live surfaces in any CSS', () => {
    const cssDir = join(UI, 'styles');
    const kitCss = readFileSync(join(cssDir, 'kit.css'), 'utf8');
    const liveCSS = existsSync(join(cssDir, 'live.css'))
      ? readFileSync(join(cssDir, 'live.css'), 'utf8')
      : '';
    const combined = kitCss + liveCSS;
    const blurs = [...combined.matchAll(/backdrop-filter\s*:\s*[^;]*blur/g)];
    assert.equal(blurs.length, 0, 'backdrop-filter: blur found on live surface');
  });

  it('styles.css declares cascade @layer ordering', () => {
    const styles = readFile('ui/src/styles.css');
    assert.ok(styles.includes('@layer'), 'Missing @layer declaration');
  });

  it('worker emits geometry, frame-ready, fps, and closed messages', () => {
    const worker = readFile('ui/src/workers/mirrorDecoder.worker.ts');
    for (const msgType of ['geometry', 'frame-ready', 'fps', 'closed']) {
      assert.ok(worker.includes(`type: '${msgType}'`), `Missing worker message: ${msgType}`);
    }
  });
});
