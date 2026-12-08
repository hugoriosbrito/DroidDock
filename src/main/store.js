'use strict';

const fs = require('fs');
const path = require('path');

const DEFAULTS = {
  preset: 'development',
  maxSize: 1600,
  maxFps: 60,
  bitrate: '12M',
  codec: 'h264',
  audio: true,
  control: true,
  clipboard: true,
  stayAwake: true,
  screenOff: false,
  showTouches: false,
  alwaysOnTop: false,
  keyboard: 'sdk',
  mouse: 'sdk',
  frameStyle: 'modern',
  frameColor: '#0b0d10',
  frameScale: 0.42,
  frameShadow: true,
  studioBackground: '#101317',
  recordFormat: 'webm',
  recordFps: 30,
  recordBitrate: 12,
  outputDir: '',
  lastSerial: '',
  favoriteApps: [],
  wifiHistory: [],
};

class Store {
  constructor(filePath, defaults = DEFAULTS) {
    this.filePath = filePath;
    this.defaults = defaults;
    this.data = { ...defaults };
    this.load();
  }

  load() {
    try {
      const parsed = JSON.parse(fs.readFileSync(this.filePath, 'utf8'));
      this.data = { ...this.defaults, ...parsed };
    } catch {
      this.data = { ...this.defaults };
    }
    return this.data;
  }

  save() {
    try {
      fs.mkdirSync(path.dirname(this.filePath), { recursive: true });
      fs.writeFileSync(this.filePath, JSON.stringify(this.data, null, 2), 'utf8');
      return true;
    } catch {
      return false;
    }
  }

  get all() {
    return { ...this.data };
  }

  get(key) {
    return this.data[key];
  }

  set(patch) {
    this.data = { ...this.data, ...patch };
    this.save();
    return this.all;
  }

  reset() {
    this.data = { ...this.defaults };
    this.save();
    return this.all;
  }
}

module.exports = { Store, DEFAULTS };
