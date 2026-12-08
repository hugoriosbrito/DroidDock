'use strict';

const { execFile, spawn } = require('child_process');
const fs = require('fs');

function execFileAsync(file, args, options = {}) {
  return new Promise((resolve, reject) => {
    execFile(file, args, {
      windowsHide: true,
      timeout: options.timeout || 15000,
      maxBuffer: options.maxBuffer || 4 * 1024 * 1024,
      encoding: 'utf8',
    }, (error, stdout, stderr) => {
      if (error) {
        error.stdout = stdout;
        error.stderr = stderr;
        reject(error);
        return;
      }
      resolve({ stdout: stdout.trim(), stderr: stderr.trim() });
    });
  });
}

function parseDevices(output) {
  return output.split(/\r?\n/).slice(1).map((line) => line.trim()).filter(Boolean).map((line) => {
    const [serial, state, ...tokens] = line.split(/\s+/);
    const metadata = {};
    for (const token of tokens) {
      const index = token.indexOf(':');
      if (index > 0) metadata[token.slice(0, index)] = token.slice(index + 1);
    }
    return {
      serial,
      state,
      product: metadata.product || '',
      model: (metadata.model || serial).replace(/_/g, ' '),
      device: metadata.device || '',
      transport: serial.includes(':') ? 'Wi-Fi' : 'USB',
    };
  });
}

function parseBattery(output) {
  const values = {};
  for (const line of output.split(/\r?\n/)) {
    const match = line.match(/^\s*([^:]+):\s*(.+)$/);
    if (match) values[match[1].trim()] = match[2].trim();
  }
  return {
    level: Number(values.level || 0),
    status: Number(values.status || 0),
    temperature: Number(values.temperature || 0) / 10,
    powered: values['USB powered'] === 'true' || values['AC powered'] === 'true' || values['Wireless powered'] === 'true',
  };
}

class AdbClient {
  constructor(adbPath) {
    this.adbPath = adbPath;
    this.logcatProcess = null;
  }

  async run(args, options) {
    return execFileAsync(this.adbPath, args, options);
  }

  async shell(serial, args, options) {
    const list = Array.isArray(args) ? args : [String(args)];
    return this.run(['-s', serial, 'shell', ...list], options);
  }

  async startServer() {
    return this.run(['start-server']);
  }

  async killServer() {
    return this.run(['kill-server']);
  }

  async listDevices() {
    await this.startServer();
    const { stdout } = await this.run(['devices', '-l']);
    return parseDevices(stdout);
  }

  async getDeviceInfo(device) {
    if (device.state !== 'device') return { ...device, authorized: false };
    const serial = device.serial;
    const queries = await Promise.allSettled([
      this.shell(serial, ['getprop', 'ro.build.version.release']),
      this.shell(serial, ['getprop', 'ro.build.version.sdk']),
      this.shell(serial, ['getprop', 'ro.product.manufacturer']),
      this.shell(serial, ['getprop', 'ro.product.model']),
      this.shell(serial, ['wm', 'size']),
      this.shell(serial, ['dumpsys', 'battery']),
    ]);
    const value = (index) => queries[index].status === 'fulfilled' ? queries[index].value.stdout : '';
    const sizeMatch = value(4).match(/Physical size:\s*(\d+)x(\d+)/i) || value(4).match(/(\d+)x(\d+)/);
    return {
      ...device,
      authorized: true,
      androidVersion: value(0),
      sdk: value(1),
      manufacturer: value(2),
      model: value(3) || device.model,
      resolution: sizeMatch ? { width: Number(sizeMatch[1]), height: Number(sizeMatch[2]) } : null,
      battery: parseBattery(value(5)),
    };
  }

  async getDevicesDetailed() {
    const devices = await this.listDevices();
    return Promise.all(devices.map((device) => this.getDeviceInfo(device)));
  }

  async key(serial, keyCode) {
    return this.shell(serial, ['input', 'keyevent', String(keyCode)]);
  }

  async rotate(serial) {
    const { stdout } = await this.shell(serial, ['settings', 'get', 'system', 'user_rotation']);
    const next = (Number(stdout) + 1) % 4;
    await this.shell(serial, ['settings', 'put', 'system', 'accelerometer_rotation', '0']);
    return this.shell(serial, ['settings', 'put', 'system', 'user_rotation', String(next)]);
  }

  async setScreenPower(serial, on) {
    const { stdout } = await this.shell(serial, ['dumpsys', 'power']);
    const isOn = /Display Power: state=ON|mWakefulness=Awake/i.test(stdout);
    if (isOn !== on) await this.key(serial, 26);
    return { on };
  }

  async screenshot(serial, destination) {
    const { stdout } = await execFileAsync(this.adbPath, ['-s', serial, 'exec-out', 'screencap', '-p'], {
      timeout: 20000,
      encoding: null,
    }).catch(async () => {
      const remote = '/sdcard/droiddock-screenshot.png';
      await this.shell(serial, ['screencap', '-p', remote]);
      await this.run(['-s', serial, 'pull', remote, destination], { timeout: 30000 });
      await this.shell(serial, ['rm', remote]);
      return { stdout: null };
    });
    if (Buffer.isBuffer(stdout)) fs.writeFileSync(destination, stdout);
    return destination;
  }

  async installApk(serial, apkPath, reinstall = true) {
    const args = ['-s', serial, 'install'];
    if (reinstall) args.push('-r');
    args.push(apkPath);
    return this.run(args, { timeout: 180000, maxBuffer: 8 * 1024 * 1024 });
  }

  async listPackages(serial, filter = '') {
    const { stdout } = await this.shell(serial, ['pm', 'list', 'packages'], { timeout: 30000 });
    return stdout.split(/\r?\n/).map((line) => line.replace(/^package:/, '')).filter((name) => name && name.toLowerCase().includes(filter.toLowerCase()));
  }

  async clearApp(serial, packageName) {
    return this.shell(serial, ['pm', 'clear', packageName]);
  }

  async forceStop(serial, packageName) {
    return this.shell(serial, ['am', 'force-stop', packageName]);
  }

  async launchApp(serial, packageName) {
    return this.shell(serial, ['monkey', '-p', packageName, '-c', 'android.intent.category.LAUNCHER', '1']);
  }

  async openUrl(serial, url) {
    return this.shell(serial, ['am', 'start', '-a', 'android.intent.action.VIEW', '-d', url]);
  }

  async reverse(serial, devicePort, hostPort) {
    return this.run(['-s', serial, 'reverse', `tcp:${devicePort}`, `tcp:${hostPort}`]);
  }

  async connectWifi(address) {
    return this.run(['connect', address]);
  }

  async disconnectWifi(address) {
    return this.run(address ? ['disconnect', address] : ['disconnect']);
  }

  startLogcat(serial, onLine) {
    this.stopLogcat();
    const child = spawn(this.adbPath, ['-s', serial, 'logcat', '-v', 'threadtime'], {
      windowsHide: true,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    this.logcatProcess = child;
    const emit = (chunk) => String(chunk).split(/\r?\n/).filter(Boolean).forEach(onLine);
    child.stdout.on('data', emit);
    child.stderr.on('data', emit);
    child.once('close', () => {
      if (this.logcatProcess === child) this.logcatProcess = null;
    });
    return child.pid;
  }

  stopLogcat() {
    if (this.logcatProcess && !this.logcatProcess.killed) this.logcatProcess.kill();
    this.logcatProcess = null;
  }
}

module.exports = { AdbClient, execFileAsync, parseDevices, parseBattery };
