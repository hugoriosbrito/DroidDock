'use strict';

const { app, BrowserWindow, ipcMain, dialog, shell } = require('electron');
const path = require('path');
const fs = require('fs');

const { resolveBinaries } = require('./paths');
const { AdbClient } = require('./adb');
const { ScrcpyManager, PRESETS } = require('./scrcpy');
const { Store } = require('./store');
const win32 = require('./win32');

const isDev = process.argv.includes('--dev');

let mainWindow = null;
let studioWindow = null;

const binaries = resolveBinaries();
const adb = new AdbClient(binaries.adbPath);
const scrcpy = new ScrcpyManager(binaries.scrcpyPath);

const userDataDir = app.getPath('userData');
const store = new Store(path.join(userDataDir, 'droiddock-settings.json'));

function defaultOutputDir() {
  const configured = store.get('outputDir');
  if (configured && fs.existsSync(configured)) return configured;
  const videos = app.getPath('videos');
  const dir = path.join(videos, 'DroidDock');
  try { fs.mkdirSync(dir, { recursive: true }); } catch {}
  return dir;
}

function sendToPanel(channel, payload) {
  if (mainWindow && !mainWindow.isDestroyed()) mainWindow.webContents.send(channel, payload);
}

function sendToStudio(channel, payload) {
  if (studioWindow && !studioWindow.isDestroyed()) studioWindow.webContents.send(channel, payload);
}

function broadcastLog(entry) {
  sendToPanel('log:entry', entry);
}

scrcpy.on('log', (entry) => broadcastLog({ source: 'scrcpy', ...entry }));
scrcpy.on('error', (error) => broadcastLog({ source: 'scrcpy', level: 'error', message: String(error.message || error), time: Date.now() }));
scrcpy.on('stopped', (info) => {
  broadcastLog({ source: 'scrcpy', level: 'info', message: `scrcpy encerrado (code ${info.code})`, time: Date.now() });
  sendToPanel('scrcpy:state', { running: false });
  sendToStudio('scrcpy:state', { running: false });
});
scrcpy.on('record-stopped', (info) => {
  sendToPanel('record:state', { running: false, file: info.file });
});

function createMainWindow() {
  mainWindow = new BrowserWindow({
    width: 1180,
    height: 780,
    minWidth: 940,
    minHeight: 620,
    backgroundColor: '#0b0d10',
    title: 'DroidDock',
    autoHideMenuBar: true,
    webPreferences: {
      preload: path.join(__dirname, 'preload.js'),
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: false,
    },
  });
  mainWindow.loadFile(path.join(__dirname, '..', 'renderer', 'index.html'));
  if (isDev) mainWindow.webContents.openDevTools({ mode: 'detach' });
  mainWindow.on('closed', () => { mainWindow = null; });
}

function createStudioWindow(bounds) {
  if (studioWindow && !studioWindow.isDestroyed()) {
    studioWindow.focus();
    return studioWindow;
  }
  studioWindow = new BrowserWindow({
    width: bounds?.width || 420,
    height: bounds?.height || 820,
    minWidth: 240,
    minHeight: 480,
    backgroundColor: store.get('studioBackground') || '#101317',
    title: 'DroidDock Studio',
    frame: true,
    autoHideMenuBar: true,
    webPreferences: {
      preload: path.join(__dirname, 'preload.js'),
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: false,
    },
  });
  studioWindow.loadFile(path.join(__dirname, '..', 'renderer', 'studio.html'));
  studioWindow.on('closed', () => {
    scrcpy.stop();
    studioWindow = null;
    sendToPanel('studio:state', { open: false });
  });
  studioWindow.on('resize', () => scheduleStudioReflow());
  return studioWindow;
}

let reflowTimer = null;
function scheduleStudioReflow() {
  clearTimeout(reflowTimer);
  reflowTimer = setTimeout(() => sendToStudio('studio:reflow', {}), 60);
}

async function safe(fn) {
  try {
    const value = await fn();
    return { ok: true, ...(value && typeof value === 'object' ? value : { value }) };
  } catch (error) {
    return { ok: false, error: String((error && (error.stderr || error.message)) || error) };
  }
}

function timestamp() {
  const d = new Date();
  const pad = (n) => String(n).padStart(2, '0');
  return `${d.getFullYear()}${pad(d.getMonth() + 1)}${pad(d.getDate())}-${pad(d.getHours())}${pad(d.getMinutes())}${pad(d.getSeconds())}`;
}

function registerIpc() {
  ipcMain.handle('system:info', () => ({
    binaries,
    win32Available: win32.isAvailable(),
    win32Error: win32.getLoadError(),
    platform: process.platform,
    versions: process.versions,
    userDataDir,
    outputDir: defaultOutputDir(),
    presets: Object.keys(PRESETS),
  }));

  ipcMain.handle('devices:list', async () => {
    try {
      return { ok: true, devices: await adb.getDevicesDetailed() };
    } catch (error) {
      return { ok: false, error: String(error.message || error), devices: [] };
    }
  });

  ipcMain.handle('adb:restart', async () => {
    await adb.killServer().catch(() => {});
    await adb.startServer();
    return { ok: true };
  });

  ipcMain.handle('device:key', (_e, { serial, keyCode }) => safe(() => adb.key(serial, keyCode)));
  ipcMain.handle('device:rotate', (_e, { serial }) => safe(() => adb.rotate(serial)));
  ipcMain.handle('device:screenpower', (_e, { serial, on }) => safe(() => adb.setScreenPower(serial, on)));

  ipcMain.handle('device:screenshot', (_e, { serial }) => {
    const file = path.join(defaultOutputDir(), `screenshot-${timestamp()}.png`);
    return safe(async () => {
      await adb.screenshot(serial, file);
      return { file };
    });
  });

  ipcMain.handle('apps:list', (_e, { serial, filter }) => safe(async () => ({ packages: await adb.listPackages(serial, filter || '') })));
  ipcMain.handle('apps:launch', (_e, { serial, packageName }) => safe(() => adb.launchApp(serial, packageName)));
  ipcMain.handle('apps:clear', (_e, { serial, packageName }) => safe(() => adb.clearApp(serial, packageName)));
  ipcMain.handle('apps:forcestop', (_e, { serial, packageName }) => safe(() => adb.forceStop(serial, packageName)));
  ipcMain.handle('apps:openUrl', (_e, { serial, url }) => safe(() => adb.openUrl(serial, url)));

  ipcMain.handle('apps:install', async (_e, { serial }) => {
    const result = await dialog.showOpenDialog(mainWindow, {
      title: 'Selecionar APK',
      filters: [{ name: 'APK', extensions: ['apk'] }],
      properties: ['openFile'],
    });
    if (result.canceled || !result.filePaths.length) return { ok: false, canceled: true };
    return safe(async () => {
      const output = await adb.installApk(serial, result.filePaths[0]);
      return { output: output.stdout || output.stderr };
    });
  });

  ipcMain.handle('wifi:enableTcpip', (_e, { serial }) => safe(async () => {
    await adb.run(['-s', serial, 'tcpip', '5555']);
    const { stdout } = await adb.shell(serial, ['ip', '-f', 'inet', 'addr', 'show', 'wlan0']).catch(() => ({ stdout: '' }));
    const match = stdout.match(/inet\s+(\d+\.\d+\.\d+\.\d+)/);
    return { ip: match ? match[1] : null, port: 5555 };
  }));
  ipcMain.handle('wifi:connect', (_e, { address }) => safe(async () => {
    const out = await adb.connectWifi(address);
    const history = new Set([address, ...(store.get('wifiHistory') || [])]);
    store.set({ wifiHistory: [...history].slice(0, 8) });
    return { output: out.stdout };
  }));
  ipcMain.handle('wifi:disconnect', (_e, { address }) => safe(() => adb.disconnectWifi(address)));

  ipcMain.on('logcat:start', (_e, { serial }) => {
    try {
      adb.startLogcat(serial, (line) => sendToPanel('logcat:line', { line, time: Date.now() }));
      sendToPanel('logcat:state', { running: true });
    } catch (error) {
      broadcastLog({ source: 'logcat', level: 'error', message: String(error.message || error), time: Date.now() });
    }
  });
  ipcMain.on('logcat:stop', () => {
    adb.stopLogcat();
    sendToPanel('logcat:state', { running: false });
  });

  ipcMain.handle('settings:get', () => store.all);
  ipcMain.handle('settings:set', (_e, patch) => store.set(patch || {}));
  ipcMain.handle('settings:reset', () => store.reset());
  ipcMain.handle('settings:pickOutputDir', async () => {
    const result = await dialog.showOpenDialog(mainWindow, { properties: ['openDirectory', 'createDirectory'] });
    if (result.canceled || !result.filePaths.length) return { ok: false, canceled: true };
    store.set({ outputDir: result.filePaths[0] });
    return { ok: true, dir: result.filePaths[0] };
  });

  ipcMain.handle('studio:open', async (_e, { serial, options }) => {
    createStudioWindow(options && options.windowBounds);
    if (studioWindow.webContents.isLoading()) {
      await new Promise((resolve) => studioWindow.webContents.once('did-finish-load', resolve));
    }
    sendToStudio('studio:init', { serial, settings: store.all });
    sendToPanel('studio:state', { open: true });
    return { ok: true };
  });

  ipcMain.handle('studio:close', () => {
    if (studioWindow && !studioWindow.isDestroyed()) studioWindow.close();
    return { ok: true };
  });

  ipcMain.handle('scrcpy:start', async (_e, { serial, options, target }) => {
    if (!serial) return { ok: false, error: 'Nenhum dispositivo selecionado.' };
    let parentHandle = null;
    if (target === 'studio' && studioWindow && !studioWindow.isDestroyed()) {
      parentHandle = studioWindow.getNativeWindowHandle();
    } else if (mainWindow && !mainWindow.isDestroyed()) {
      parentHandle = mainWindow.getNativeWindowHandle();
    }
    return safe(async () => {
      const info = await scrcpy.start(serial, options || store.all, parentHandle);
      sendToPanel('scrcpy:state', { running: true, embedded: info.embedded });
      sendToStudio('scrcpy:state', { running: true, embedded: info.embedded });
      return info;
    });
  });

  ipcMain.handle('scrcpy:stop', () => {
    scrcpy.stop();
    return { ok: true };
  });

  ipcMain.handle('scrcpy:resize', (_e, bounds) => ({ ok: scrcpy.resize(bounds) }));

  ipcMain.handle('scrcpy:record', (_e, { serial, options }) => {
    const format = (options && options.recordFormat) || store.get('recordFormat') || 'mp4';
    const file = path.join(defaultOutputDir(), `recording-${timestamp()}.${format}`);
    return safe(async () => {
      const info = await scrcpy.startRecording(serial, { ...store.all, ...options }, file);
      sendToPanel('record:state', { running: true, file });
      return { file, pid: info.pid };
    });
  });

  ipcMain.handle('record:stop', () => {
    scrcpy.stopRecording();
    sendToPanel('record:state', { running: false });
    return { ok: true };
  });

  ipcMain.handle('shell:openPath', (_e, target) => {
    shell.openPath(target || defaultOutputDir());
    return { ok: true };
  });
  ipcMain.handle('shell:showItem', (_e, target) => {
    if (target && fs.existsSync(target)) shell.showItemInFolder(target);
    return { ok: true };
  });
}

app.whenReady().then(() => {
  registerIpc();
  createMainWindow();
  app.on('activate', () => {
    if (BrowserWindow.getAllWindows().length === 0) createMainWindow();
  });
});

app.on('window-all-closed', () => {
  adb.stopLogcat();
  scrcpy.stop();
  if (process.platform !== 'darwin') app.quit();
});

app.on('before-quit', () => {
  adb.stopLogcat();
  scrcpy.stop();
});

module.exports = { defaultOutputDir, timestamp, safe };
