import { useEffect, useMemo, useState } from 'react';
import {
  Check, LoaderCircle, Monitor, Play, Plus, Smartphone, Square, SquareStack, Trash2, Unlink, Wifi, X, Zap
} from 'lucide-react';
import { ConfirmAction, Empty, SearchField, SpotlightSurface } from '../components/kit';
import { AvdWizard, categoryIcon } from '../components/avdwizard';
import { api } from '../lib/api';
import { localeTag, t, useT } from '../lib/i18n';
import { identityOf } from '../lib/sessions';
import type { Avd, Device, DeviceProfile, KnownDevice, MirrorSession, SdkStatus, ViewProps } from '../lib/types';
import '../styles/devices.css';

export type DevicesProps = ViewProps & {
  devices: Device[];
  avds: Avd[];
  sdk: SdkStatus | null;
  emuNames: Record<string, string>;
  startingAvds: ReadonlySet<string>;
  bootingSerials?: ReadonlySet<string>;
  stoppingTargets?: ReadonlySet<string>;
  images: string[];
  busy: string;
  known: KnownDevice[];
  sessions: MirrorSession[];
  onReconnect: (id: string) => void;
  onForget: (id: string) => void;
  onSelect: (serial: string) => void;
  onRefreshAvds: () => void;
  onLoadImages: () => void;
  onStartAvd: (name: string, headless?: boolean) => void;
  onStopAvd: (serial: string, avdName?: string) => void;
  onDisconnectDevice?: (serial: string) => void;
  onStopMirror?: () => void;
  onDeleteAvd: (name: string) => void;
  onBusy: (label: string) => void;
  onCreateAvd: (name: string, image: string, device?: string) => void;
  onPairWifi: () => void;
};

const SAVED_PHASES: Record<Exclude<KnownDevice['phase'], 'online'>, string> = {
  connecting: 'Reconnecting…',
  waiting: 'Waiting for the phone',
  refused: 'Needs pairing again',
  paused: 'Disconnected by you'
};

function transportKey(device: Device): string {
  return `${identityOf(device)} ${device.transport}`;
}

function preferredRows(devices: Device[], selected: string): ReadonlySet<string> {
  const chosen = new Map<string, Device>();
  for (const device of devices) {
    const key = transportKey(device);
    const current = chosen.get(key);
    const better =
      !current ||
      device.serial === selected ||
      (current.serial !== selected && current.state !== 'device' && device.state === 'device');
    if (better) chosen.set(key, device);
  }
  return new Set([...chosen.values()].map((device) => device.serial));
}

const EMBEDDED_STORAGE_KEY = 'droiddock.embedded-avd';

const FORM_FACTOR_CHIPS = ['Phone', 'Foldable', 'Tablet', 'Watch', 'TV'] as const;

function parseApiLevel(value: string): number | null {
  const match = /(?:android[-\s]|api(?:\s*level)?\s*)(\d+)/i.exec(value);
  return match ? Number.parseInt(match[1], 10) : null;
}

function avdProfileId(avd: Avd): string {
  return avd.device.replace(/\s*\([^)]*\)\s*$/, '').trim().toLowerCase();
}

function isPlayStore(avd: Avd | undefined): boolean {
  return !!avd && /playstore/i.test(`${avd.target} ${avd.abi}`);
}

function stateLabel(
  state: string,
  isEmulator: boolean,
  booting: boolean,
  stopping = false,
  isWifi = false
): string {
  if (stopping) return isWifi ? t('Disconnecting…') : t('Stopping…');
  if (booting) return t('Starting…');
  if (state === 'device') return t('Running');
  if (state === 'offline') return isEmulator ? t('Starting…') : isWifi ? t('Offline') : t('Connecting…');
  if (state === 'unauthorized') return t('Allow on device');
  return state ? state[0].toUpperCase() + state.slice(1) : t('Unknown');
}

function readPersistedEmbeddedMode(): boolean {
  try {
    const stored = localStorage.getItem(EMBEDDED_STORAGE_KEY);
    if (stored === 'false') return false;
    if (stored === 'true') return true;
  } catch { }
  return true;
}

export function DevicesView(props: DevicesProps) {
  const t = useT();
  const [query, setQuery] = useState('');
  const [chip, setChip] = useState('all');
  const [embeddedMode, setEmbeddedMode] = useState<boolean>(readPersistedEmbeddedMode);
  const [wizardOpen, setWizardOpen] = useState(false);
  const [profiles, setProfiles] = useState<DeviceProfile[] | null>(null);

  const changeEmbeddedMode = (next: boolean) => {
    setEmbeddedMode(next);
    try { localStorage.setItem(EMBEDDED_STORAGE_KEY, String(next)); } catch { }
  };

  useEffect(() => {
    let alive = true;
    void api
      .listDeviceProfiles()
      .then((list) => {
        if (alive) setProfiles(list);
      })
      .catch(() => {
        if (alive) setProfiles(null);
      });
    return () => {
      alive = false;
    };
  }, []);

  const formFactor = profiles !== null && profiles.length > 0;
  useEffect(() => {
    if (!formFactor && chip.startsWith('cat:')) setChip('all');
  }, [formFactor, chip]);

  const profileById = useMemo(() => {
    const map = new Map<string, DeviceProfile>();
    for (const profile of profiles ?? []) map.set(profile.id.toLowerCase(), profile);
    return map;
  }, [profiles]);
  const profileByName = useMemo(() => {
    const map = new Map<string, DeviceProfile>();
    for (const profile of profiles ?? []) {
      if (profile.name) map.set(profile.name.toLowerCase(), profile);
    }
    return map;
  }, [profiles]);
  const avdByName = useMemo(() => new Map(props.avds.map((avd) => [avd.name, avd])), [props.avds]);

  const avdCategory = (avd: Avd): string => profileById.get(avdProfileId(avd))?.category ?? '';
  const avdForDevice = (device: Device): Avd | undefined => {
    const name = props.emuNames[device.serial];
    return name ? avdByName.get(name) : undefined;
  };
  const deviceCategory = (device: Device): string => {
    const avd = avdForDevice(device);
    if (avd) return avdCategory(avd);
    return profileByName.get(device.model.trim().toLowerCase())?.category ?? '';
  };
  const deviceApiLevel = (device: Device): number | null => {
    if (device.serial === props.serial && props.info) {
      const sdk = Number.parseInt(props.info.sdk, 10);
      if (Number.isFinite(sdk)) return sdk;
    }
    const avd = avdForDevice(device);
    return avd ? parseApiLevel(`${avd.target} ${avd.device} ${avd.abi}`) : null;
  };

  const bootingSerials = props.bootingSerials ?? new Set<string>();
  const stoppingTargets = props.stoppingTargets ?? new Set<string>();
  const runningNames = new Set(Object.values(props.emuNames).filter(Boolean));
  const singleStartingName = props.startingAvds.size === 1 ? Array.from(props.startingAvds)[0] : '';
  const unnamedBootingEmu = props.devices.find(
    (d) => d.serial.startsWith('emulator-') && !props.emuNames[d.serial]
  );
  if (singleStartingName && unnamedBootingEmu) {
    runningNames.add(singleStartingName);
  }
  const stoppedAvds = props.avds.filter((avd) => !runningNames.has(avd.name));

  const needle = query.trim().toLowerCase();
  const deviceVisible = (device: Device): boolean => {
    const label = props.emuNames[device.serial] || device.model || device.serial;
    if (needle && !`${label} ${device.serial} ${device.model}`.toLowerCase().includes(needle)) return false;
    if (chip === 'all') return true;
    if (chip === 'running') return device.state === 'device';
    if (chip === 'api33') {
      const level = deviceApiLevel(device);
      return level !== null && level >= 33;
    }
    return deviceCategory(device) === chip.slice(4);
  };
  const avdVisible = (avd: Avd): boolean => {
    if (needle && !`${avd.name} ${avd.device} ${avd.target} ${avd.abi}`.toLowerCase().includes(needle)) return false;
    if (chip === 'all') return true;
    if (chip === 'running') return false;
    if (chip === 'api33') {
      const level = parseApiLevel(`${avd.target} ${avd.device} ${avd.abi}`);
      return level !== null && level >= 33;
    }
    return avdCategory(avd) === chip.slice(4);
  };

  const preferred = preferredRows(props.devices, props.serial);
  const deviceRows = props.devices.filter((device) => preferred.has(device.serial) && deviceVisible(device));
  const savedRows =
    chip === 'all'
      ? props.known.filter(
          (saved) =>
            saved.phase !== 'online' &&
            (!needle || `${saved.name} ${saved.address ?? ''}`.toLowerCase().includes(needle))
        )
      : [];
  const avdRows = stoppedAvds.filter(avdVisible);
  const filtering = needle !== '' || chip !== 'all';

  const chips = [
    { id: 'all', label: t('All') },
    { id: 'running', label: t('Running') },
    ...(formFactor ? FORM_FACTOR_CHIPS.map((name) => ({ id: `cat:${name}`, label: t(name) })) : []),
    { id: 'api33', label: t('API 33+') }
  ];

  const pairDevice = () => props.onPairWifi();

  const openWizard = () => {
    if (props.sdk && !props.sdk.found) {
      props.notify('error', t('Android SDK not found. Set ANDROID_HOME or ANDROID_SDK_ROOT.'));
    }
    setWizardOpen(true);
  };

  const sectionHead = (icon: 'run' | 'avd' | 'saved', label: string, count: number) => (
    <header className="dev-sec-head">
      {icon === 'run' ? <Zap size={13} /> : icon === 'saved' ? <Wifi size={13} /> : <SquareStack size={13} />}
      <h2>{label}</h2>
      <span className="dev-n">{count}</span>
    </header>
  );

  return (
    <div className="vw-devices">
      <div className="dev-topbar">
        <SearchField
          value={query}
          onValue={setQuery}
          placeholder={t('Search devices…')}
          ariaLabel={t('Search devices')}
          clearLabel={t('Clear search')}
          className="dev-search"
        />
        <div className="dev-chips" role="group" aria-label={t('Filters')}>
          {chips.map((item) => (
            <button
              key={item.id}
              type="button"
              className={chip === item.id ? 'dev-chip on' : 'dev-chip'}
              aria-pressed={chip === item.id}
              onClick={() => setChip(item.id)}
            >
              {item.label}
            </button>
          ))}
        </div>
        <div className="dev-actions">
          <button
            type="button"
            className="emu-btn"
            disabled={!!props.busy}
            data-tip={t('Pair over Wi-Fi with a QR code or a pairing code (Android 11+)')}
            onClick={() => pairDevice()}
          >
            <Wifi size={13} /> {t('Pair device')}
          </button>
          <button type="button" className="emu-btn primary" onClick={openWizard}>
            <Plus size={13} /> {t('Add device')}
          </button>
        </div>
      </div>

      {props.busy ? (
        <p className="vw-busy" role="status">
          <LoaderCircle size={14} className="spin" /> {props.busy}
        </p>
      ) : null}

      <div className="dev-scroll">
        {deviceRows.length > 0 ? (
          <section className="dev-section" aria-label={t('Running')}>
            {sectionHead('run', t('Running'), deviceRows.length)}
            <ul className="dev-list">
              {deviceRows.map((device) => {
                const isEmulator = device.serial.startsWith('emulator-');
                const isWifi = !isEmulator && (device.transport === 'Wi-Fi' || device.serial.includes(':'));
                const inferredName =
                  props.emuNames[device.serial] ||
                  (isEmulator && singleStartingName && !props.emuNames[device.serial] ? singleStartingName : '');
                const avd = inferredName ? avdByName.get(inferredName) : avdForDevice(device);
                const label = inferredName || device.model || device.serial;
                const isSelected = device.serial === props.serial;
                const stopping =
                  stoppingTargets.has(device.serial) ||
                  (isEmulator && Boolean(inferredName) && stoppingTargets.has(inferredName));
                const booting =
                  !stopping &&
                  isEmulator &&
                  (device.state !== 'device' || bootingSerials.has(device.serial));
                const running = device.state === 'device' && !booting && !stopping;
                const wifiOffline = isWifi && !running && !stopping;
                const showStateSpinner =
                  stopping || booting || (!running && !isWifi && device.state === 'offline');
                const Icon = categoryIcon(deviceCategory(device));
                const rowClass = stopping
                  ? 'dev-row stopping'
                  : booting
                    ? 'dev-row starting'
                    : isSelected
                      ? 'dev-row active'
                      : 'dev-row';
                return (
                  <li key={device.serial}>
                    <SpotlightSurface active={isSelected && running} className={rowClass}>
                      <span className="dev-ico" aria-hidden="true">
                        <Icon size={18} strokeWidth={1.75} />
                      </span>
                      <div className="dev-main">
                        <span className="dev-name">
                          <b>{label}</b>
                          {isPlayStore(avd) ? <span className="dev-play">{t('Play')}</span> : null}
                          <span className={running ? 'dev-state run' : stopping ? 'dev-state stopping' : 'dev-state start'}>
                            {showStateSpinner ? <LoaderCircle size={11} className="spin" aria-hidden="true" /> : null}
                            {stateLabel(device.state, isEmulator, booting, stopping, isWifi)}
                          </span>
                        </span>
                        <span className="dev-meta">
                          {stopping ? (
                            <span>{isWifi ? t('Disconnecting device…') : t('Stopping emulator…')}</span>
                          ) : booting ? (
                            <span>{t('Preparing Android system…')}</span>
                          ) : (
                            <>
                              <span className="mono">{device.serial}</span>
                              <span>{device.transport}</span>
                              {wifiOffline && device.state === 'offline' ? <span>{t('Connection lost')}</span> : null}
                            </>
                          )}
                        </span>
                      </div>
                      <span className="dev-row-actions">
                        {stopping ? (
                          <button type="button" className="emu-btn" disabled>
                            <LoaderCircle size={13} className="spin" /> {isWifi ? t('Disconnecting…') : t('Stopping…')}
                          </button>
                        ) : booting ? (
                          <button type="button" className="emu-btn" disabled>
                            <LoaderCircle size={13} className="spin" /> {t('Starting…')}
                          </button>
                        ) : wifiOffline ? (
                          props.onDisconnectDevice ? (
                            <button
                              type="button"
                              className="emu-btn"
                              data-tip={t('Cancel connection and remove')}
                              onClick={() => props.onDisconnectDevice?.(device.serial)}
                            >
                              <X size={13} /> {t('Cancel')}
                            </button>
                          ) : null
                        ) : (
                          <>
                            {isSelected ? (
                              <span className="dev-active-badge">
                                <Check size={12} strokeWidth={2.25} aria-hidden="true" />
                                {t('Active')}
                              </span>
                            ) : (
                              <button
                                type="button"
                                className="emu-btn"
                                disabled={!running}
                                onClick={() => props.onSelect(device.serial)}
                              >
                                {t('Use')}
                              </button>
                            )}
                            <button
                              type="button"
                              className={isSelected ? 'emu-btn primary' : 'emu-btn'}
                              disabled={!running}
                              data-tip={t('Open the Live screen for this device')}
                              onClick={() => {
                                if (!isSelected) props.onSelect(device.serial);
                                props.goTo('live');
                              }}
                            >
                              <Monitor size={13} /> {t('Live')}
                            </button>
                            {isSelected && props.mirroring && !isEmulator && !isWifi && props.onStopMirror ? (
                              <button
                                type="button"
                                className="emu-btn"
                                data-tip={t('Stop live mirror')}
                                onClick={() => props.onStopMirror?.()}
                              >
                                <Square size={11} /> {t('Stop')}
                              </button>
                            ) : null}
                            {isWifi && props.onDisconnectDevice ? (
                              <button
                                type="button"
                                className="emu-btn"
                                data-tip={t('Disconnect this Wi-Fi device')}
                                onClick={() => props.onDisconnectDevice?.(device.serial)}
                              >
                                <Unlink size={12} /> {t('Disconnect')}
                              </button>
                            ) : null}
                          </>
                        )}
                        {isEmulator && !stopping ? (
                          <button
                            type="button"
                            className="emu-btn"
                            disabled={!!props.busy}
                            data-tip={t('Stop this emulator')}
                            onClick={() => props.onStopAvd(device.serial, inferredName || undefined)}
                          >
                            {t('Stop')}
                          </button>
                        ) : null}
                      </span>
                    </SpotlightSurface>
                  </li>
                );
              })}
            </ul>
          </section>
        ) : null}

        {savedRows.length > 0 ? (
          <section className="dev-section" aria-label={t('Saved phones')}>
            {sectionHead('saved', t('Saved phones'), savedRows.length)}
            <ul className="dev-list">
              {savedRows.map((saved) => {
                const phase = saved.phase === 'online' ? 'waiting' : saved.phase;
                const connecting = phase === 'connecting';
                return (
                  <li key={saved.id}>
                    <SpotlightSurface active={false} className="dev-row">
                      <span className="dev-ico" aria-hidden="true">
                        <Smartphone size={18} strokeWidth={1.75} />
                      </span>
                      <div className="dev-main">
                        <span className="dev-name">
                          <b>{saved.name || saved.id}</b>
                          <span
                            className={
                              phase === 'refused' ? 'dev-state warn' : connecting ? 'dev-state start' : 'dev-state stop'
                            }
                          >
                            {connecting ? <LoaderCircle size={11} className="spin" aria-hidden="true" /> : null}
                            {t(SAVED_PHASES[phase])}
                          </span>
                        </span>
                        <span className="dev-meta">
                          {saved.address ? <span className="mono">{saved.address}</span> : null}
                          {saved.lastSeen > 0 ? (
                            <span>
                              {t('Last seen {when}', {
                                when: new Date(saved.lastSeen * 1000).toLocaleString(localeTag(), {
                                  dateStyle: 'short',
                                  timeStyle: 'short'
                                })
                              })}
                            </span>
                          ) : null}
                          {phase === 'refused' && saved.error ? <span>{saved.error}</span> : null}
                        </span>
                      </div>
                      <span className="dev-row-actions">
                        {phase === 'refused' ? (
                          <button type="button" className="emu-btn primary" onClick={() => props.onPairWifi()}>
                            <Wifi size={13} /> {t('Pair again')}
                          </button>
                        ) : (
                          <button
                            type="button"
                            className="emu-btn"
                            disabled={connecting}
                            onClick={() => props.onReconnect(saved.id)}
                          >
                            {t('Reconnect')}
                          </button>
                        )}
                        <ConfirmAction
                          size="sm"
                          icon={<Trash2 size={13} />}
                          confirmLabel={t('Confirm?')}
                          tip={t('Forget {name}', { name: saved.name || saved.id })}
                          onConfirm={() => props.onForget(saved.id)}
                        />
                      </span>
                    </SpotlightSurface>
                  </li>
                );
              })}
            </ul>
          </section>
        ) : null}

        {avdRows.length > 0 ? (
          <section className="dev-section" aria-label={t('Available AVDs')}>
            {sectionHead('avd', t('Available AVDs'), avdRows.length)}
            <ul className="dev-list">
              {avdRows.map((avd) => {
                const stopping = stoppingTargets.has(avd.name);
                const starting = !stopping && (props.startingAvds.has(avd.name) || props.busy === t('Start {name}', { name: avd.name }));
                const meta = [avd.device, avd.target, avd.abi].filter((part) => part && part.trim());
                const Icon = categoryIcon(avdCategory(avd));
                return (
                  <li key={avd.name}>
                    <SpotlightSurface active={false} className={stopping ? 'dev-row stopping' : starting ? 'dev-row starting' : 'dev-row'}>
                      <span className="dev-ico" aria-hidden="true">
                        <Icon size={18} strokeWidth={1.75} />
                      </span>
                      <div className="dev-main">
                        <span className="dev-name">
                          <b>{avd.name}</b>
                          {isPlayStore(avd) ? <span className="dev-play">{t('Play')}</span> : null}
                          <span className={stopping ? 'dev-state stopping' : starting ? 'dev-state start' : 'dev-state stop'}>
                            {starting || stopping ? <LoaderCircle size={11} className="spin" aria-hidden="true" /> : null}
                            {stopping ? t('Stopping…') : starting ? t('Starting…') : t('Stopped')}
                          </span>
                        </span>
                        <span className="dev-meta">
                          {stopping ? (
                            <span>{t('Stopping emulator…')}</span>
                          ) : starting ? (
                            <span>{t('Turning on Android…')}</span>
                          ) : meta.length > 0 ? (
                            meta.map((part) => <span key={part}>{part}</span>)
                          ) : (
                            <span>-</span>
                          )}
                        </span>
                      </div>
                      <span className="dev-row-actions">
                        {stopping ? (
                          <button type="button" className="emu-btn" disabled>
                            <LoaderCircle size={13} className="spin" /> {t('Stopping…')}
                          </button>
                        ) : starting ? (
                          <>
                            <button type="button" className="emu-btn" disabled>
                              <LoaderCircle size={13} className="spin" /> {t('Starting…')}
                            </button>
                            <button
                              type="button"
                              className="emu-btn"
                              data-tip={t('Stop this emulator')}
                              onClick={() => props.onStopAvd(avd.name, avd.name)}
                            >
                              {t('Stop')}
                            </button>
                          </>
                        ) : (
                          <>
                            <button
                              type="button"
                              className="emu-btn"
                              disabled={!!props.busy}
                              onClick={() => props.onStartAvd(avd.name, embeddedMode)}
                            >
                              <Play size={13} /> {t('Start')}
                            </button>
                            <ConfirmAction
                              size="sm"
                              icon={<Trash2 size={13} />}
                              confirmLabel={t('Confirm?')}
                              tip={t('Delete {name}', { name: avd.name })}
                              disabled={!!props.busy}
                              onConfirm={() => props.onDeleteAvd(avd.name)}
                            />
                          </>
                        )}
                      </span>
                    </SpotlightSurface>
                  </li>
                );
              })}
            </ul>
          </section>
        ) : null}

        {deviceRows.length === 0 && avdRows.length === 0 && savedRows.length === 0 ? (
          <div className="dd-inset-frame">
            <Empty
              text={
                filtering
                  ? t('Nothing matches the current filter.')
                  : t('No authorized devices and no AVDs yet. Use + Add device to create one.')
              }
            />
          </div>
        ) : null}
      </div>

      {wizardOpen ? (
        <AvdWizard
          images={props.images}
          busy={props.busy}
          onCreate={(name, image, device) => props.onCreateAvd(name, image, device)}
          onClose={() => setWizardOpen(false)}
          onBrowseCatalog={() => {
            setWizardOpen(false);
            props.goTo('catalog');
          }}
          onReloadImages={props.onLoadImages}
        />
      ) : null}
    </div>
  );
}
