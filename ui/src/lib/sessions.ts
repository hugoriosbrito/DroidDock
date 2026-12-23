import type { Device, KnownDevice, MirrorSession } from './types';

export type Selection = { serial: string; identity: string };

export function applySession(list: MirrorSession[], view: MirrorSession): MirrorSession[] {
  const at = list.findIndex((session) => session.id === view.id);
  if (view.phase === 'stopped') return at < 0 ? list : list.filter((session) => session.id !== view.id);
  if (at < 0) return [...list, view];
  const next = list.slice();
  next[at] = view;
  return next;
}

export function mergeSnapshot(
  list: MirrorSession[],
  snapshot: MirrorSession[],
  announced: ReadonlySet<string>
): MirrorSession[] {
  return snapshot.filter((view) => !announced.has(view.id)).reduce(applySession, list);
}

export function identityOf(device: Device): string {
  return device.identity || device.owner || device.serial;
}

export function rowKey(device: Device): string {
  return `${identityOf(device)} ${device.transport}`;
}

type SavedPhone = Pick<KnownDevice, 'id' | 'name' | 'address' | 'phase'>;

export function placeOf(serial: string, phone: Pick<KnownDevice, 'address'> | undefined): string {
  return (connectionLabel(serial, undefined) === 'Wi-Fi' && phone?.address) || serial;
}

function isReturning(phone: SavedPhone): boolean {
  return phone.phase === 'returning' || phone.phase === 'online';
}

function onePerRow(devices: Device[], selected: string): Device[] {
  const chosen = new Map<string, Device>();
  for (const device of devices) {
    const current = chosen.get(rowKey(device));
    const better =
      !current ||
      device.serial === selected ||
      (current.serial !== selected && current.state !== 'device' && device.state === 'device');
    if (better) chosen.set(rowKey(device), device);
  }
  return [...chosen.values()];
}

export function listedDevices(devices: Device[], saved: readonly SavedPhone[], selected: string): Device[] {
  const phones = new Map(saved.map((phone) => [phone.id, phone]));
  const present = onePerRow(devices.filter((device) => !device.owner), selected)
    .map((device) => ({ ...device, model: phones.get(identityOf(device))?.name || device.model }));
  const seen = new Set(present.map(identityOf));
  const returning = saved
    .filter((phone) => isReturning(phone) && !seen.has(phone.id))
    .map((phone) => ({
      serial: phone.address ?? phone.id,
      state: 'returning',
      model: phone.name || phone.id,
      transport: 'Wi-Fi',
      identity: phone.id
    }));
  return [...present, ...returning].sort((a, b) => (rowKey(a) < rowKey(b) ? -1 : rowKey(a) > rowKey(b) ? 1 : 0));
}

export function awayPhones<Phone extends SavedPhone>(saved: readonly Phone[], listed: Device[]): Phone[] {
  const seen = new Set(listed.map(identityOf));
  return saved.filter((phone) => !seen.has(phone.id));
}

export function isExpectedBack(saved: readonly SavedPhone[], identity: string): boolean {
  return saved.some((phone) => phone.id === identity && isReturning(phone));
}

export function connectionLabel(serial: string, transport: string | undefined): string {
  if (transport) return transport;
  if (serial.startsWith('emulator-')) return 'Emulator';
  return serial.includes(':') || serial.includes('._adb') ? 'Wi-Fi' : 'USB';
}

export function deckIdentities(
  sessions: MirrorSession[],
  starting: ReadonlySet<string>,
  selected: string
): string[] {
  return [...new Set([...sessions.map((session) => session.identity), ...starting, selected].filter(Boolean))];
}

export function addablePhones(devices: Device[], taken: readonly string[]): Device[] {
  const seen = new Set(taken);
  return devices.filter((device) => {
    const identity = identityOf(device);
    if (device.state !== 'device' || seen.has(identity)) return false;
    seen.add(identity);
    return true;
  });
}

export function followSelection(current: Selection, devices: Device[], isHeld: (identity: string) => boolean): Selection {
  const online = devices.filter((device) => device.state === 'device');
  const sameSerial = devices.find((device) => device.serial === current.serial);
  if (sameSerial && (sameSerial.state === 'device' || !online.some((d) => identityOf(d) === current.identity))) {
    return { serial: sameSerial.serial, identity: identityOf(sameSerial) };
  }
  const sameIdentity = online.find((device) => identityOf(device) === current.identity);
  if (sameIdentity) return { serial: sameIdentity.serial, identity: current.identity };
  if (current.identity && isHeld(current.identity)) return current;
  const fallback = online[0] ?? devices[0];
  return fallback ? { serial: fallback.serial, identity: identityOf(fallback) } : { serial: '', identity: '' };
}
