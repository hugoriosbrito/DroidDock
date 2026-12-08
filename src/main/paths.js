'use strict';

const fs = require('fs');
const path = require('path');

const PROJECT_ROOT = path.resolve(__dirname, '..', '..');

// The bundled scrcpy folder ships its own adb.exe; prefer it so DroidDock works
// without a system-wide platform-tools install.
function findBundledScrcpyDir(root = PROJECT_ROOT) {
  let entries;
  try {
    entries = fs.readdirSync(root, { withFileTypes: true });
  } catch {
    return null;
  }
  const candidates = entries
    .filter((e) => e.isDirectory() && /^scrcpy(-|$)/i.test(e.name))
    .map((e) => path.join(root, e.name))
    .filter((dir) => fs.existsSync(path.join(dir, 'scrcpy.exe')));
  candidates.sort().reverse();
  return candidates[0] || null;
}

function resolveBinaries(overrides = {}, root = PROJECT_ROOT) {
  const dir = findBundledScrcpyDir(root);
  const scrcpy = overrides.scrcpyPath && fs.existsSync(overrides.scrcpyPath)
    ? overrides.scrcpyPath
    : dir
      ? path.join(dir, 'scrcpy.exe')
      : 'scrcpy';
  const adb = overrides.adbPath && fs.existsSync(overrides.adbPath)
    ? overrides.adbPath
    : dir && fs.existsSync(path.join(dir, 'adb.exe'))
      ? path.join(dir, 'adb.exe')
      : 'adb';
  return { scrcpyDir: dir, scrcpyPath: scrcpy, adbPath: adb };
}

module.exports = { PROJECT_ROOT, findBundledScrcpyDir, resolveBinaries };
