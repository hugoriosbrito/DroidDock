/* Devices workspace: a flat list. Search and filter chips on top, one
   "Running" section (every connected device, emulators included) and one
   "Available AVDs" section (stopped AVDs) of dense rows, plus the
   "Create virtual device" wizard behind "+ Add device". Each running row
   carries a one-click Live action. */
import { useEffect, useMemo, useState } from 'react';
import {
  Check, LoaderCircle, Monitor, Play, Plus, Square, SquareStack, Trash2, Unlink, Wifi, X, Zap
} from 'lucide-react';
import { ConfirmAction, Empty, SearchField, SpotlightSurface } from '../components/kit';
import { AvdWizard, categoryIcon } from '../components/avdwizard';
import { api } from '../lib/api';
import { t, useT } from '../lib/i18n';
import type { Avd, Device, DeviceProfile, SdkStatus, ViewProps } from '../lib/types';
import '../styles/devices.css';

/* --------------------------------------------------------------- devices */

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
  /** Opens the wireless-debugging pairing dialog (QR + code), which lives in the
   *  shell so the command palette can reach it too. */
  onPairWifi: () => void;
};

const EMBEDDED_STORAGE_KEY = 'droiddock.embedded-avd';

/** Form-factor chips shown only while `avdmanager list device` answered. */
const FORM_FACTOR_CHIPS = ['Phone', 'Foldable', 'Tablet', 'Watch', 'TV'] as const;

/** "Android API 35" / "API level 33" / "android-34" -> 35/33/34. Matches only
    when an `api`/`android` prefix guards the digits, so ABI text like
    `google_apis_playstore/x86_64` never yields a phantom level. */
function parseApiLevel(value: string): number | null {
  const match = /(?:android[-\s]|api(?:\s*level)?\s*)(\d+)/i.exec(value);
  return match ? Number.parseInt(match[1], 10) : null;
}

/** avdmanager records the AVD's device as `pixel_6 (Google)`; the profile id
    (`-d` value) is the part before the " (oem)" tail. */
function avdProfileId(avd: Avd): string {
  return avd.device.replace(/\s*\([^)]*\)\s*$/, '').trim().toLowerCase();
}

/** Play-Store AVDs: the tag text lives in avd.abi (`...playstore/x86_64`) and
    sometimes in avd.target. We only mark what the tooling actually says. */
function isPlayStore(avd: Avd | undefined): boolean {
  return !!avd && /playstore/i.test(`${avd.target} ${avd.abi}`);
}

/** Human-friendly device state label. */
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
  } catch { /* storage unavailable */ }
  return true;
}

export function DevicesView(props: DevicesProps) {
  const t = useT();
  const [query, setQuery] = useState('');
  const [chip, setChip] = useState('all');
  const [embeddedMode, setEmbeddedMode] = useState<boolean>(readPersistedEmbeddedMode);
  const [wizardOpen, setWizardOpen] = useState(false);
  /* Device profiles power the form-factor chips AND the running/available
     category match. On failure the chips hide, so no fake categories. */
  const [profiles, setProfiles] = useState<DeviceProfile[] | null>(null);

  const changeEmbeddedMode = (next: boolean) => {
    setEmbeddedMode(next);
    try { localStorage.setItem(EMBEDDED_STORAGE_KEY, String(next)); } catch { /* private mode */ }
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

  /* If the profiles call ends up empty/failed, a form-factor chip that is
     still selected would blank the whole list, so fall back to All. */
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
  /** A running emulator inherits its AVD's profile category; a physical
      device matches its model against profile names. '' = unknown. */
  const deviceCategory = (device: Device): string => {
    const avd = avdForDevice(device);
    if (avd) return avdCategory(avd);
    return profileByName.get(device.model.trim().toLowerCase())?.category ?? '';
  };
  /** Only the selected device carries a real DeviceInfo (`info.sdk`); other
      serials fall back to their AVD's target text, else unknown -> filtered
      out under "API 33+" rather than guessed. */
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
  /* If an emulator just appeared in ADB before `avd_name` resolved and exactly
     one AVD is starting, bind that AVD name seamlessly so there is never a
     confusing duplicate ghost row ("emulator-5554 Offline" + "Galaxy_S25"). */
  const singleStartingName = props.startingAvds.size === 1 ? Array.from(props.startingAvds)[0] : '';
  const unnamedBootingEmu = props.devices.find(
    (d) => d.serial.startsWith('emulator-') && !props.emuNames[d.serial]
  );
  if (singleStartingName && unnamedBootingEmu) {
    runningNames.add(singleStartingName);
  }
  /* One AVD, one row: a running AVD already has an emulator-* serial and lives
     in Running; Available lists only the stopped ones. */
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
    /* A stopped AVD is never Running; the running ones render as device rows. */
    if (chip === 'running') return false;
    if (chip === 'api33') {
      const level = parseApiLevel(`${avd.target} ${avd.device} ${avd.abi}`);
      return level !== null && level >= 33;
    }
    return avdCategory(avd) === chip.slice(4);
  };

  const deviceRows = props.devices.filter(deviceVisible);
  const avdRows = stoppedAvds.filter(avdVisible);
  const filtering = needle !== '' || chip !== 'all';

  const chips = [
    { id: 'all', label: t('All') },
    { id: 'running', label: t('Running') },
    ...(formFactor ? FORM_FACTOR_CHIPS.map((name) => ({ id: `cat:${name}`, label: t(name) })) : []),
    { id: 'api33', label: t('API 33+') }
  ];

  /* Wireless debugging pairing: the dialog shows the QR the device camera reads
     and the code/address for the typing path. It needs no USB device, which is
     the whole point of the Android 11+ flow. */
  const pairDevice = () => props.onPairWifi();

  const openWizard = () => {
    if (props.sdk && !props.sdk.found) {
      props.notify('error', t('Android SDK not found. Set ANDROID_HOME or ANDROID_SDK_ROOT.'));
    }
    setWizardOpen(true);
  };

  const sectionHead = (icon: 'run' | 'avd', label: string, count: number) => (
    <header className="dev-sec-head">
      {icon === 'run' ? <Zap size={13} /> : <SquareStack size={13} />}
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

        {avdRows.length > 0 ? (
          <section className="dev-section" aria-label={t('Available AVDs')}>
            {sectionHead('avd', t('Available AVDs'), avdRows.length)}
            <ul className="dev-list">
              {avdRows.map((avd) => {
                /* `startingAvds` persists until `emu avd name` resolves the
                   serial (boot is ~25 s); the guard label only covers the
                   invoke itself. */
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

        {deviceRows.length === 0 && avdRows.length === 0 ? (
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
