/* Guards for the capabilities the old monolithic `main.tsx` carried inline.
   The Emu-style information architecture (approved scope) moved each of them to
   a real home, so these checks follow the behaviour instead of the old file:
     - the action row  -> the Live action bar + the command palette in App.tsx
     - the capture window -> Studio.tsx, selected at runtime from the window label
     - the APK flow    -> lib/api.ts, driven by the Apps detail view
     - the logcat UI   -> the Logcat workspace toolbar (+ lib/logcat.ts for the math)
   The assertions still fail if any of those behaviours disappears. */
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

function read(relative) {
  return readFileSync(new URL(`../${relative}`, import.meta.url), 'utf8');
}

const api = read('ui/src/lib/api.ts');
const app = read('ui/src/App.tsx');
const workspace = read('ui/src/views/workspace.tsx');
const live = read('ui/src/views/live.tsx');
const studio = read('ui/src/Studio.tsx');
const main = read('ui/src/main.tsx');

function escapeLiteral(text) {
  return text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

test('reference action row retains the core actions', () => {
  // mirror lifecycle, still backed by the real Tauri commands
  assert.match(api, /'start_mirror'/);
  assert.match(api, /'stop_mirror'/);
  assert.match(app, /t\('Stop mirror'\) : t\('Start mirror'\)/);
  assert.match(app, /t\('Restart mirror'\)/);
  // the Live action bar: Capture / Record / Bug / Pop Out / Deep link. The bar
  // lives in views/live.tsx since the workspace split.
  for (const label of ['Capture', 'Record', 'Bug', 'Pop Out']) {
    assert.match(live, new RegExp(escapeLiteral(label)));
  }
  assert.match(live, /t\('Stop'\) : t\('Record'\)/);
  assert.match(live, /aria-label="Deep link"/);
  // the remaining core actions kept their commands and their affordances
  assert.match(api, /'screenshot'/);
  assert.match(api, /'connect_wifi'/);
  assert.match(app, /'Connect Wi-Fi'/);
});

test('capture window is visually isolated', () => {
  // Studio renders one mirrored stage and nothing else: no workspace sidebar,
  // no device tabs, no action row, no command box.
  assert.match(studio, /className="capture-only-shell"/);
  assert.match(studio, /capture-only-stage/);
  assert.doesNotMatch(studio, /bottom-actions/);
  assert.doesNotMatch(studio, /command-box/);
  assert.doesNotMatch(studio, /DEVICE_TABS|WORKSPACE_ITEMS/);
  // ...and the shell picks it from the runtime window label, not from a URL.
  assert.match(main, /isStudioWindow/);
  assert.match(main, /label === 'studio'/);
  assert.match(main, /isStudioWindow\(\) \? <Studio \/> : <App \/>/);
});

test('apk installation requests the native picker before installation', () => {
  assert.match(api, /invoke<string \| null>\('pick_apk'\)/);
  assert.match(api, /invoke<string>\('install_apk'/);
  // the view asks for a file first, bails out when the picker is cancelled and
  // only then installs exactly the returned path.
  const call = workspace.indexOf('await api.pickApk()');
  assert.ok(call > -1, 'the Apps view never calls the native picker');
  const flow = workspace.slice(call, call + 400);
  assert.match(flow, /if \(!path\)/);
  assert.match(flow, /return api\.installApk\(serial, path\)/);
});

test('logcat view supports pause, text search and level filtering', () => {
  // pause / resume
  assert.match(workspace, /onTogglePause/);
  assert.match(workspace, /props\.paused \? t\('Resume'\) : t\('Pause'\)/);
  // free-text search
  assert.match(workspace, /placeholder=\{t\('Filter lines…'\)\}/);
  assert.match(workspace, /value=\{query\}/);
  // level filtering, with every Android priority exposed
  assert.match(workspace, /<Field label=\{t\('Level'\)\}>/);
  assert.match(workspace, /value=\{level\}/);
  for (const level of ['Verbose (V+)', 'Debug (D+)', 'Info (I+)', 'Warning (W+)', 'Error (E+)', 'Fatal (F)']) {
    assert.match(workspace, new RegExp(escapeLiteral(level)));
  }
  // and the filtering itself ships as tested pure functions
  const logcatLib = read('ui/src/lib/logcat.ts');
  assert.match(logcatLib, /export function matchesText/);
  assert.match(logcatLib, /export function matchesLevel/);
  assert.match(logcatLib, /export function foldLog/);
});
