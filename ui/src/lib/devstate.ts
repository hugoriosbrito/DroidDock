import { api } from './api';
import { t } from './i18n';

export const LOCATION_PRESETS: { name: string; lat: number; lon: number }[] = [
  { name: 'Brisbane', lat: -27.4698, lon: 153.0251 },
  { name: 'San Francisco', lat: 37.7749, lon: -122.4194 },
  { name: 'London', lat: 51.5074, lon: -0.1278 },
  { name: 'Tokyo', lat: 35.6762, lon: 139.6503 },
  { name: 'Berlin', lat: 52.52, lon: 13.405 }
];

export const NETWORK_TYPES = ['5g', 'lte', '3g', 'edge', '2g'] as const;
export const NETWORK_CONSOLE: Record<string, string> = {
  '5g': 'full',
  lte: 'lte',
  '3g': 'umts',
  '2g': 'gsm',
  edge: 'edge'
};

export const HARDWARE_BUTTONS: { id: string; label: string; hint: string }[] = [
  { id: 'back', label: 'Back', hint: 'KEYCODE_BACK' },
  { id: 'home', label: 'Home', hint: 'KEYCODE_HOME' },
  { id: 'recents', label: 'Recents', hint: 'KEYCODE_APP_SWITCH' },
  { id: 'power', label: 'Power', hint: 'KEYCODE_POWER' },
  { id: 'camera', label: 'Camera', hint: 'IMAGE_CAPTURE' },
  { id: 'volume-up', label: 'Volume up', hint: 'KEYCODE_VOLUME_UP' },
  { id: 'volume-down', label: 'Volume down', hint: 'KEYCODE_VOLUME_DOWN' },
  { id: 'rotate', label: 'Rotate', hint: 'user_rotation' },
  { id: 'call', label: 'Incoming call', hint: 'gsm call (emulator)' },
  { id: 'sms', label: 'sendSMS', hint: 'SENDTO (real + emulator)' }
];

export function isEmulatorSerial(serial: string): boolean {
  return serial.startsWith('emulator-');
}

export async function isEmulator(serial: string): Promise<boolean> {
  if (!serial) return false;
  if (isEmulatorSerial(serial)) return true;
  try {
    const kind = await api.deviceKind(serial);
    return kind.isEmulator;
  } catch {
    return isEmulatorSerial(serial);
  }
}

export async function setAirplaneMode(serial: string, next: boolean): Promise<string> {
  const mode = next ? 'enable' : 'disable';
  const viaCmd = await api
    .shell(serial, `cmd connectivity airplane-mode ${mode}`)
    .catch((error: unknown) => `__droiddock_error__ ${String(error)}`);
  if (!/__droiddock_error__|unknown command|SecurityException|Permission Denial/i.test(viaCmd)) {
    return t('cmd connectivity airplane-mode {mode}: applied (airplane_mode_on = {val}).', { mode, val: next ? '1' : '0' });
  }
  await api.settingsPut(serial, 'global', 'airplane_mode_on', next ? '1' : '0');
  const legacy = await api
    .shell(serial, `am broadcast -a android.intent.action.AIRPLANE_MODE --ez state ${next ? 'true' : 'false'}`)
    .catch((error: unknown) => String(error));
  if (/SecurityException|Permission Denial/i.test(legacy)) {
    return t('airplane_mode_on = {val} was written to settings. This Android refuses the notification broadcast for the shell without root, so the radio only changes on the next boot.', { val: next ? '1' : '0' });
  }
  return legacy.trim() || t('airplane_mode_on = {val} written to settings.', { val: next ? '1' : '0' });
}

export async function setWifi(serial: string, next: boolean): Promise<string> {
  return api.shell(serial, `svc wifi ${next ? 'enable' : 'disable'}`);
}

export async function setMobileData(serial: string, next: boolean): Promise<string> {
  return api.shell(serial, `svc data ${next ? 'enable' : 'disable'}`);
}
export async function setBluetooth(serial: string, next: boolean): Promise<string> {
  return api.shell(serial, `svc bluetooth ${next ? 'enable' : 'disable'}`);
}

export async function setLocation(serial: string, next: boolean): Promise<string> {
  const viaCmd = await api
    .shell(serial, `cmd location set-location-enabled ${next ? 'true' : 'false'}`)
    .catch((error: unknown) => `__droiddock_error__ ${String(error)}`);
  if (!/__droiddock_error__|unknown command|SecurityException|Permission Denial/i.test(viaCmd)) {
    return t('cmd location set-location-enabled {val}: applied (location_mode = {mode}).', { val: next ? 'true' : 'false', mode: next ? '3' : '0' });
  }
  return api.settingsPut(serial, 'secure', 'location_mode', next ? '3' : '0');
}

export async function setBatteryLevel(serial: string, level: number): Promise<string> {
  return api.shell(serial, `dumpsys battery set level ${Math.max(0, Math.min(100, Math.round(level)))}`);
}

export async function setCharging(serial: string, next: boolean): Promise<string> {
  return next
    ? api.shell(serial, 'dumpsys battery set ac 1 && dumpsys battery set status 2')
    : api.shell(serial, 'dumpsys battery unplug');
}

export async function setBatterySaver(serial: string, next: boolean): Promise<string> {
  return api.settingsPut(serial, 'global', 'low_power', next ? '1' : '0');
}

export async function setBatteryHealth(serial: string, code: number): Promise<string> {
  return api.shell(serial, `dumpsys battery set health ${code}`);
}

export async function setOverheat(serial: string, next: boolean): Promise<string> {
  return api.shell(serial, next ? 'dumpsys battery set temperature 450' : 'dumpsys battery set temperature 250');
}

export async function resetBattery(serial: string): Promise<string> {
  return api.shell(serial, 'dumpsys battery reset');
}

export async function setDarkTheme(serial: string, next: boolean): Promise<string> {
  return api.shell(serial, `cmd uimode night ${next ? 'yes' : 'no'}`);
}

export async function setShowTouches(serial: string, next: boolean): Promise<string> {
  return api.settingsPut(serial, 'system', 'show_touches', next ? '1' : '0');
}

export async function setFontScale(serial: string, scale: number): Promise<string> {
  return api.settingsPut(serial, 'system', 'font_scale', String(scale));
}

export async function setLocale(serial: string, locale: string): Promise<string> {
  const out = await api.shell(serial, `setprop persist.sys.locale ${locale}`);
  return api.shell(serial, 'setprop ctl.restart zygote').then((restart) => `${out}${restart}`);
}

export async function setTimezone(serial: string, timezone: string): Promise<string> {
  return api.shell(serial, `setprop persist.sys.timezone ${timezone}`);
}

export async function setDemoMode(serial: string, next: boolean): Promise<string> {
  await api.settingsPut(serial, 'global', 'sysui_demo_allowed', '1');
  if (!next) return api.shell(serial, 'am broadcast -a com.android.systemui.demo --es command exit');
  await api.shell(serial, 'am broadcast -a com.android.systemui.demo --es command enter');
  return api.shell(serial, 'am broadcast -a com.android.systemui.demo --es command network --es slot 0 --es mobile show');
}

export async function setStatusBarDemo(serial: string, next: boolean): Promise<string> {
  return api.shell(
    serial,
    next
      ? 'am broadcast -a com.android.systemui.demo --es command clock --es time 1200 --es visible true'
      : 'am broadcast -a com.android.systemui.demo --es command clock --es visible false'
  );
}

const KEYCODES: Record<string, number> = {
  back: 4,
  home: 3,
  recents: 187,
  power: 26,
  'volume-up': 24,
  'volume-down': 25
};

export async function keyevent(serial: string, id: string): Promise<string> {
  const code = KEYCODES[id];
  if (code === undefined) throw new Error(t('no keycode mapped for key {id}', { id }));
  return api.shell(serial, `input keyevent ${code}`);
}

export async function takePicture(serial: string): Promise<string> {
  return api.shell(serial, 'am start -a android.media.action.IMAGE_CAPTURE');
}

export async function rotateDevice(serial: string, quarter: number): Promise<string> {
  const value = ((quarter % 4) + 4) % 4;
  await api.shell(serial, 'settings put system accelerometer_rotation 0');
  return api.shell(serial, `settings put system user_rotation ${value}`);
}

export async function geoFix(
  serial: string,
  lat: number,
  lon: number,
  altitude?: number,
  speed?: number
): Promise<string> {
  let command = `geo fix ${lon} ${lat}`;
  if (altitude !== undefined) command += ` ${altitude} 9`;
  if (speed !== undefined && altitude !== undefined) command += ` ${speed}`;
  return api.emuCommand(serial, command);
}

export async function setNetworkType(serial: string, label: string): Promise<string> {
  const mapped = NETWORK_CONSOLE[label];
  if (!mapped) throw new Error(t('no mapping for network type {label}', { label }));
  return api.emuCommand(serial, `network speed ${mapped}`);
}

export async function setCellular(serial: string, kind: 'data' | 'voice', state: string): Promise<string> {
  return api.emuCommand(serial, `gsm ${kind} ${state}`);
}

export async function setSignal(serial: string, level: number): Promise<string> {
  return api.emuCommand(serial, `gsm signal ${Math.max(0, Math.min(31, Math.round(level)))}`);
}

export async function incomingCall(serial: string, number: string): Promise<string> {
  if (!isEmulatorSerial(serial)) {
    const isEmuDevice = await isEmulator(serial).catch(() => true);
    if (!isEmuDevice) {
      throw new Error(
        t('Simulated incoming call (gsm call) is emulator-only. On a physical phone use "Dial" (opens the dialer) or "Call" (ACTION_CALL places a real call).')
      );
    }
  }
  return api.emuCommand(serial, `gsm call ${number}`);
}

export async function sendSms(serial: string, number: string, message: string): Promise<string> {
  const clean = number.trim();
  if (!clean) throw new Error(t('Enter the SMS destination number.'));
  const out = await api.intentSend(serial, 'android.intent.action.SENDTO', {
    data: `smsto:${clean}`,
    extras: [{ key: 'sms_body', value: message, type: 'string' }]
  });
  return `${out}\n(${t('SMS app opened with the message ready. Sending is manual on the device.')})`;
}

export async function dialNumber(serial: string, number: string): Promise<string> {
  const clean = number.trim();
  if (!clean) throw new Error(t('Enter the number to dial.'));
  return api.intentSend(serial, 'android.intent.action.DIAL', { data: `tel:${clean}` });
}

export async function placeCall(serial: string, number: string): Promise<string> {
  const clean = number.trim();
  if (!clean) throw new Error(t('Enter the number to call.'));
  return api.intentSend(serial, 'android.intent.action.CALL', { data: `tel:${clean}` });
}

export async function setThrottle(serial: string, profile: 'none' | 'gsm' | 'edge' | 'umts' | 'lte'): Promise<string> {
  return api.emuCommand(serial, `network speed ${profile === 'none' ? 'full' : profile}`);
}