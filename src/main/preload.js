'use strict';

const { contextBridge, ipcRenderer } = require('electron');

contextBridge.exposeInMainWorld('api', {
  getSystemInfo: () => ipcRenderer.invoke('system:info'),
  listDevices: () => ipcRenderer.invoke('devices:list'),
  restartAdb: () => ipcRenderer.invoke('adb:restart'),

  sendKey: (serial, keyCode) => ipcRenderer.invoke('device:key', { serial, keyCode }),
  rotateDevice: (serial) => ipcRenderer.invoke('device:rotate', { serial }),
  setScreenPower: (serial, on) => ipcRenderer.invoke('device:screenpower', { serial, on }),
  takeScreenshot: (serial) => ipcRenderer.invoke('device:screenshot', { serial }),

  listApps: (serial, filter) => ipcRenderer.invoke('apps:list', { serial, filter }),
  launchApp: (serial, packageName) => ipcRenderer.invoke('apps:launch', { serial, packageName }),
  clearApp: (serial, packageName) => ipcRenderer.invoke('apps:clear', { serial, packageName }),
  forceStopApp: (serial, packageName) => ipcRenderer.invoke('apps:forcestop', { serial, packageName }),
  openUrl: (serial, url) => ipcRenderer.invoke('apps:openUrl', { serial, url }),
  installApk: (serial) => ipcRenderer.invoke('apps:install', { serial }),

  enableTcpip: (serial) => ipcRenderer.invoke('wifi:enableTcpip', { serial }),
  connectWifi: (address) => ipcRenderer.invoke('wifi:connect', { address }),
  disconnectWifi: (address) => ipcRenderer.invoke('wifi:disconnect', { address }),

  startLogcat: (serial) => ipcRenderer.send('logcat:start', { serial }),
  stopLogcat: () => ipcRenderer.send('logcat:stop'),
  onLogcatLine: (callback) => {
    const handler = (_event, data) => callback(data);
    ipcRenderer.on('logcat:line', handler);
    return () => ipcRenderer.removeListener('logcat:line', handler);
  },
  onLogcatState: (callback) => {
    const handler = (_event, data) => callback(data);
    ipcRenderer.on('logcat:state', handler);
    return () => ipcRenderer.removeListener('logcat:state', handler);
  },

  getSettings: () => ipcRenderer.invoke('settings:get'),
  setSettings: (patch) => ipcRenderer.invoke('settings:set', patch),
  resetSettings: () => ipcRenderer.invoke('settings:reset'),
  pickOutputDir: () => ipcRenderer.invoke('settings:pickOutputDir'),

  openStudio: (serial, options) => ipcRenderer.invoke('studio:open', { serial, options }),
  closeStudio: () => ipcRenderer.invoke('studio:close'),

  startScrcpy: (serial, options) => ipcRenderer.invoke('scrcpy:start', { serial, options }),
  stopScrcpy: () => ipcRenderer.invoke('scrcpy:stop'),
  resizeScrcpy: (bounds) => ipcRenderer.invoke('scrcpy:resize', bounds),

  recordScrcpy: (serial, options) => ipcRenderer.invoke('scrcpy:record', { serial, options }),
  stopRecord: () => ipcRenderer.invoke('record:stop'),

  openPath: (targetPath) => ipcRenderer.invoke('shell:openPath', targetPath),
  showItemInFolder: (targetPath) => ipcRenderer.invoke('shell:showItem', targetPath),

  onLogEntry: (callback) => {
    const handler = (_event, data) => callback(data);
    ipcRenderer.on('log:entry', handler);
    return () => ipcRenderer.removeListener('log:entry', handler);
  },
  onScrcpyState: (callback) => {
    const handler = (_event, data) => callback(data);
    ipcRenderer.on('scrcpy:state', handler);
    return () => ipcRenderer.removeListener('scrcpy:state', handler);
  },
  onRecordState: (callback) => {
    const handler = (_event, data) => callback(data);
    ipcRenderer.on('record:state', handler);
    return () => ipcRenderer.removeListener('record:state', handler);
  },
  onStudioState: (callback) => {
    const handler = (_event, data) => callback(data);
    ipcRenderer.on('studio:state', handler);
    return () => ipcRenderer.removeListener('studio:state', handler);
  },
  onStudioInit: (callback) => {
    const handler = (_event, data) => callback(data);
    ipcRenderer.on('studio:init', handler);
    return () => ipcRenderer.removeListener('studio:init', handler);
  },
  onStudioReflow: (callback) => {
    const handler = (_event, data) => callback(data);
    ipcRenderer.on('studio:reflow', handler);
    return () => ipcRenderer.removeListener('studio:reflow', handler);
  },
});
