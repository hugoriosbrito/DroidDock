'use strict';

const { spawn } = require('child_process');
const { EventEmitter } = require('events');
const win32 = require('./win32');

const PRESETS = {
  development: { maxSize: 1920, maxFps: 60, bitrate: '12M', audio: false, codec: 'h264' },
  latency: { maxSize: 1280, maxFps: 60, bitrate: '6M', audio: false, codec: 'h264' },
  recording: { maxSize: 0, maxFps: 60, bitrate: '16M', audio: true, codec: 'h264' },
  presentation: { maxSize: 1920, maxFps: 60, bitrate: '12M', audio: true, codec: 'h264', alwaysOnTop: true },
  wifi: { maxSize: 1280, maxFps: 45, bitrate: '6M', audio: true, codec: 'h264' },
  readonly: { maxSize: 1920, maxFps: 30, bitrate: '8M', audio: true, codec: 'h264', control: false },
};

function buildArgs(serial, options = {}) {
  const args = ['-s', serial, '--window-title', options.windowTitle || 'DroidDock Studio', '--window-borderless'];
  if (Number(options.maxSize) > 0) args.push('--max-size', String(options.maxSize));
  if (Number(options.maxFps) > 0) args.push('--max-fps', String(options.maxFps));
  if (options.bitrate) args.push('--video-bit-rate', String(options.bitrate));
  if (options.codec && options.codec !== 'auto') args.push('--video-codec', options.codec);
  if (options.audio === false) args.push('--no-audio');
  if (options.control === false) args.push('--no-control');
  if (options.clipboard === false) args.push('--no-clipboard-autosync');
  if (options.alwaysOnTop) args.push('--always-on-top');
  if (options.screenOff) args.push('--turn-screen-off');
  if (options.stayAwake !== false) args.push('--stay-awake');
  if (options.showTouches) args.push('--show-touches');
  if (options.keyboard === 'uhid') args.push('--keyboard=uhid');
  if (options.mouse === 'uhid') args.push('--mouse=uhid');
  return args;
}

function buildRecordArgs(serial, options = {}, file) {
  const args = ['-s', serial, '--no-window', '--record', file];
  if (Number(options.maxSize) > 0) args.push('--max-size', String(options.maxSize));
  if (Number(options.recordFps || options.maxFps) > 0) args.push('--max-fps', String(options.recordFps || options.maxFps));
  const bitrate = options.recordBitrate ? `${options.recordBitrate}M` : options.bitrate;
  if (bitrate) args.push('--video-bit-rate', String(bitrate));
  if (options.codec && options.codec !== 'auto') args.push('--video-codec', options.codec);
  if (options.recordAudio === false || options.audio === false) args.push('--no-audio');
  return args;
}

class ScrcpyManager extends EventEmitter {
  constructor(scrcpyPath) {
    super();
    this.scrcpyPath = scrcpyPath;
    this.child = null;
    this.hwnd = null;
    this.title = null;
    this.lastArgs = [];
    this.recordChild = null;
    this.recordFile = null;
  }

  get running() {
    return !!this.child && !this.child.killed;
  }

  get recording() {
    return !!this.recordChild && !this.recordChild.killed;
  }

  async start(serial, options, parentHandle) {
    this.stop();
    this.title = options.windowTitle || `DroidDock Studio ${Date.now()}`;
    this.lastArgs = buildArgs(serial, { ...options, windowTitle: this.title });
    const child = spawn(this.scrcpyPath, this.lastArgs, {
      windowsHide: true,
      stdio: ['ignore', 'pipe', 'pipe'],
      cwd: require('path').dirname(this.scrcpyPath),
    });
    this.child = child;
    const log = (level) => (chunk) => {
      String(chunk).split(/\r?\n/).filter(Boolean).forEach((message) => this.emit('log', { level, message, time: Date.now() }));
    };
    child.stdout.on('data', log('info'));
    child.stderr.on('data', log('info'));
    child.once('error', (error) => this.emit('error', error));
    child.once('close', (code) => {
      if (this.child === child) {
        this.child = null;
        this.hwnd = null;
      }
      this.emit('stopped', { code });
    });

    if (parentHandle && win32.isAvailable()) {
      this.hwnd = await this.waitForWindow(this.title, 12000);
      if (!this.hwnd) throw new Error('A janela do scrcpy não apareceu dentro do tempo limite.');
      win32.embed(this.hwnd, parentHandle);
    }
    this.emit('started', { pid: child.pid, args: this.lastArgs, embedded: !!this.hwnd });
    return { pid: child.pid, args: this.lastArgs, embedded: !!this.hwnd };
  }

  waitForWindow(title, timeoutMs) {
    return new Promise((resolve) => {
      const started = Date.now();
      const timer = setInterval(() => {
        const hwnd = win32.findWindowByTitle(title);
        if (hwnd || Date.now() - started >= timeoutMs || !this.running) {
          clearInterval(timer);
          resolve(hwnd || null);
        }
      }, 100);
    });
  }

  resize(bounds) {
    if (!this.hwnd) return false;
    return win32.resize(this.hwnd, bounds.x, bounds.y, bounds.width, bounds.height);
  }

  stop() {
    if (this.hwnd) {
      try { win32.release(this.hwnd); } catch {}
      this.hwnd = null;
    }
    if (this.child && !this.child.killed) this.child.kill();
    this.child = null;
  }

  async startRecording(serial, options, file) {
    this.stopRecording();
    const args = buildRecordArgs(serial, options, file);
    const child = spawn(this.scrcpyPath, args, {
      windowsHide: true,
      stdio: ['ignore', 'pipe', 'pipe'],
      cwd: require('path').dirname(this.scrcpyPath),
    });
    this.recordChild = child;
    this.recordFile = file;

    const log = (level) => (chunk) => {
      String(chunk).split(/\r?\n/).filter(Boolean).forEach((message) => this.emit('log', { level: `record:${level}`, message, time: Date.now() }));
    };
    child.stdout.on('data', log('info'));
    child.stderr.on('data', log('info'));
    child.once('error', (error) => this.emit('error', error));
    child.once('close', (code) => {
      const savedFile = this.recordFile;
      if (this.recordChild === child) {
        this.recordChild = null;
        this.recordFile = null;
      }
      this.emit('record-stopped', { code, file: savedFile });
    });
    return { pid: child.pid, file, args };
  }

  stopRecording() {
    if (this.recordChild && !this.recordChild.killed) {
      this.recordChild.kill('SIGINT');
      setTimeout(() => {
        if (this.recordChild && !this.recordChild.killed) {
          this.recordChild.kill();
        }
      }, 1000);
    }
    this.recordChild = null;
  }
}

module.exports = { ScrcpyManager, buildArgs, buildRecordArgs, PRESETS };
