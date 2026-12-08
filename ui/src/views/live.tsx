/* Live workspace section: interactive 60 FPS `<canvas>` PhoneStage in the
   centre column + 5-tab right rail (Controls, Mirror, Input, Window, Replay)
   + inspector quick jumps under the rail. */
import { useCallback, useEffect, useRef, useState } from 'react';
import type { RefObject } from 'react';
import { listen } from '@tauri-apps/api/event';
import {
  Accessibility, Activity, AppWindow, ArrowLeft, Bell, Camera, Car, ChevronRight, Crosshair, ExternalLink,
  Gauge, Home, Network, Package, Pin, PinOff, Play, Power, RefreshCw, RotateCw, Save, ScrollText, Sparkles,
  SquareArrowOutUpRight, Video, Volume1, Volume2
} from 'lucide-react';
import type { IconType } from '../components/shell';
import { Field, Kv, Range, SegmentedControl, Select, StatefulButton, Switch, bytes } from '../components/kit';
import { PhoneStage } from '../components/stage';
import { api } from '../lib/api';
import {
  AUTO_MAX_SIZE, encodedSize, fitMaxSize, FLOAT_CORNERS, FLOAT_OPACITIES, FLOAT_SCALES,
  floatGeometry, fpsChoices, GAMEPAD_MODES, INPUT_MODES, MOUSE_BINDS,
  qualityChoices, RENDER_DRIVERS, RENDER_FITS, REPLAY_SEGMENT_SECONDS, REPLAY_SECONDS,
  SHORTCUTS, screenAspect, useDeviceGeometry, useMirrorBounds
} from '../lib/mirror';
import {
  geoFix, setAirplaneMode, setBatteryLevel, setBatterySaver, setBluetooth,
  setCharging, setLocation, setMobileData, setWifi
} from '../lib/devstate';
import { useT } from '../lib/i18n';
import type {
  BatteryState, ConnectivityState, FloatCorner, FloatGeometry, LaunchedSession, MirrorOptions,
  MirrorStreamInfo, MirrorTelemetry, Page, ReplayClip, ReplayStatus, ViewProps
} from '../lib/types';
import '../styles/live.css';

/* ------------------------------------------------------------------ live */

export type LiveProps = ViewProps & {
  mirrorRef: RefObject<HTMLDivElement | null>;
  canvasStream?: MirrorStreamInfo | null;
  recording: boolean;
  recordPath: string;
  actions: string[];
  onToggleMirror: () => void;
  onScreenshot: () => Promise<unknown> | void;
  onRecord: () => void;
  onBug: () => Promise<unknown> | void;
  onPopOut: () => void;
  onRetryMirror: () => void;
  onDeepLink: (url: string) => void;
  onKey: (key: string) => void;
  options: MirrorOptions;
  launched: LaunchedSession | null;
  onQuality: (value: number) => void;
  onOption: (patch: Partial<MirrorOptions>) => void;
  onFloatPreset: (corner: FloatCorner, scale: number, rect: FloatGeometry) => void;
  onFloatOpacity: (percent: number) => void;
  replay: ReplayStatus | null;
  replayClip: ReplayClip | null;
  replayBusy: boolean;
  floatNote: string;
  onReplayToggle: (size: string) => void;
  onReplaySave: () => Promise<unknown> | void;
};

/** Visual groups inside the hardware key strip: navigation, power, volume,
    then notifications. */
const KEY_GROUPS: Record<string, string> = {
  back: 'nav',
  home: 'nav',
  apps: 'nav',
  power: 'system',
  rotate: 'system',
  volume_up: 'volume',
  volume_down: 'volume',
  notifications: 'alerts'
};

const KEY_ICONS: Record<string, IconType> = {
  back: ArrowLeft,
  home: Home,
  apps: AppWindow,
  power: Power,
  rotate: RotateCw,
  volume_up: Volume2,
  volume_down: Volume1,
  notifications: Bell
};

/** Consolidated 5-tab right rail (no 2-row tab wrap). */
type LiveTab = 'controls' | 'mirror' | 'input' | 'window' | 'replay';

const QUICK_JUMPS: { page: Page; label: string; icon: IconType }[] = [
  { page: 'logcat', label: 'Logcat', icon: ScrollText },
  { page: 'network', label: 'Network', icon: Network },
  { page: 'performance', label: 'Performance', icon: Gauge },
  { page: 'accessibility', label: 'Accessibility', icon: Accessibility }
];

export function LiveView(props: LiveProps) {
  const t = useT();
  const isActive = props.isActive !== false;
  const [battery, setBattery] = useState<BatteryState | null>(null);
  const [net, setNet] = useState<ConnectivityState | null>(null);
  const [fps, setFps] = useState(0);
  const [renderer, setRenderer] = useState('');
  const [replay, setReplay] = useState<ReplayStatus | null>(props.replay);
  const [deepLink, setDeepLink] = useState('app://');
  const [busy, setBusy] = useState('');
  const [timelineOpen, setTimelineOpen] = useState(false);
  const [tab, setTab] = useState<LiveTab>('controls');
  const [level, setLevel] = useState(50);
  const [lat, setLat] = useState('0');
  const [lon, setLon] = useState('0');

  const geometry = useDeviceGeometry(props.serial, props.mirroring);
  const mirrorMode = props.canvasStream?.wsUrl ? props.canvasStream.mode : 'embedded-hwnd';
  useMirrorBounds(props.mirrorRef, props.mirroring, isActive, mirrorMode);

  const [frame, setFrame] = useState({ width: 0, height: 0 });
  useEffect(() => {
    if (!isActive) return;
    let observer: ResizeObserver | null = null;
    let timer = 0;
    let tries = 0;
    let observed: HTMLDivElement | null = null;
    const measure = () => {
      const element = props.mirrorRef.current;
      if (!element) return false;
      const rect = element.getBoundingClientRect();
      setFrame((current) =>
        current.width === rect.width && current.height === rect.height
          ? current
          : { width: rect.width, height: rect.height }
      );
      if (element !== observed) {
        if (observer) observer.disconnect();
        observed = element;
        observer = new ResizeObserver(measure);
        observer.observe(element);
      }
      return true;
    };
    const attach = () => {
      if (measure()) return;
      if (tries < 40) {
        tries += 1;
        timer = window.setTimeout(attach, 250);
      }
    };
    const rearm = () => {
      if (timer) window.clearTimeout(timer);
      timer = 0;
      tries = 0;
      attach();
    };
    attach();
    window.addEventListener('resize', rearm);
    return () => {
      window.removeEventListener('resize', rearm);
      if (timer) window.clearTimeout(timer);
      if (observer) observer.disconnect();
    };
  }, [props.mirrorRef, isActive]);

  const requested = props.options.maxSize;
  const launched = props.launched;
  const applied =
    launched?.applied ?? (props.mirroring ? null : requested === AUTO_MAX_SIZE ? fitMaxSize(frame) : requested);
  const encoded = applied === null ? '' : encodedSize(geometry, applied);

  const stale =
    props.mirroring &&
    (launched === null ||
      launched.requested !== requested ||
      (launched.renderDriver !== undefined && launched.renderDriver !== props.options.renderDriver) ||
      (launched.renderFit !== undefined && launched.renderFit !== props.options.renderFit) ||
      (launched.applied > 0 && frame.width > 0 && fitMaxSize(frame) > launched.applied * 1.15));

  const windowSize = frame.width > 0 ? `${Math.round(frame.width)} × ${Math.round(frame.height)}` : '-';
  const replaySize =
    geometry && props.options.maxSize > 0 ? encodedSize(geometry, props.options.maxSize).replace(/\s*×\s*/, 'x') : '';

  const applyFloat = useCallback(
    (corner: FloatCorner, scale: number) => {
      props.onFloatPreset(corner, scale, floatGeometry(corner, props.options.floatOpacity, geometry, scale));
    },
    [geometry, props]
  );

  useEffect(() => {
    setReplay(props.replay);
  }, [props.replay]);

  const serial = props.serial;
  const serialRef = useRef(serial);
  serialRef.current = serial;

  /* Single compound `live_telemetry` read (replaces 8 separate adb spawns!). */
  const refresh = useCallback(async () => {
    if (!serial) {
      setBattery(null);
      setNet(null);
      return;
    }
    const telemetry = await api.liveTelemetry(serial).catch(() => null);
    if (serialRef.current !== serial) return;
    if (telemetry) {
      setBattery(telemetry.battery);
      setNet(telemetry.connectivity);
    }
  }, [serial]);

  /* Strictly gate telemetry polling to `tab === 'controls' && isActive` with
     an in-flight-guarded timeout loop so mirroring experiences zero contention. */
  useEffect(() => {
    if (!serial) {
      setBattery(null);
      setNet(null);
      return;
    }
    if (!isActive || tab !== 'controls') return;

    let cancelled = false;
    let timer = 0;

    const loop = async () => {
      await refresh();
      if (!cancelled) {
        timer = window.setTimeout(() => {
          void loop();
        }, 10000);
      }
    };

    void loop();
    return () => {
      cancelled = true;
      if (timer) window.clearTimeout(timer);
    };
  }, [serial, isActive, tab, refresh]);

  const levelEditAt = useRef(0);
  useEffect(() => {
    if (battery && Date.now() - levelEditAt.current > 6000) setLevel(battery.level);
  }, [battery]);

  /* Event-driven FPS & renderer updates (`mirror-telemetry` + worker FPS),
     completely eliminates the 1000ms `mirror_fps`/`mirror_renderer` poll! */
  useEffect(() => {
    if (!serial || !props.mirroring) {
      setFps(0);
      setRenderer('');
      return;
    }

    if (props.canvasStream?.mode === 'emulator-grpc') {
      setRenderer('emulator-grpc-d3d11');
    } else if (props.canvasStream?.mode === 'scrcpy-h264') {
      setRenderer('webcodecs-h264');
    }

    let disposed = false;
    let unlisten: (() => void) | null = null;

    void Promise.all([api.mirrorFps().catch(() => null), api.mirrorRenderer().catch(() => null)]).then(
      ([initialFps, initialRenderer]) => {
        if (disposed) return;
        if (typeof initialFps === 'number' && initialFps > 0) setFps(initialFps);
        if (typeof initialRenderer === 'string' && initialRenderer) setRenderer(initialRenderer);
      }
    );

    void listen<MirrorTelemetry>('mirror-telemetry', (event) => {
      if (disposed || !event.payload) return;
      if (typeof event.payload.fps === 'number') setFps(event.payload.fps);
      if (typeof event.payload.renderer === 'string' && event.payload.renderer) {
        setRenderer(event.payload.renderer);
      }
    })
      .then((stop) => {
        if (disposed) stop();
        else unlisten = stop;
      })
      .catch(() => {});

    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [serial, props.mirroring, props.canvasStream?.mode]);

  useEffect(() => {
    if (!props.replay?.running || !isActive) return;
    let alive = true;
    const tick = async () => {
      const next = await api.replayStatus().catch(() => null);
      if (alive && next) setReplay(next);
    };
    const timer = window.setInterval(() => {
      void tick();
    }, 3000);
    return () => {
      alive = false;
      window.clearInterval(timer);
    };
  }, [props.replay?.running, isActive]);

  const apply = async (label: string, run: () => Promise<string>) => {
    setBusy(label);
    try {
      const out = await run();
      props.notify('info', out || t('{label} applied', { label }));
    } catch (error) {
      props.notify('error', t('{label}: {error}', { label, error: String(error) }));
    } finally {
      setBusy('');
      void refresh();
    }
  };

  const commitLevel = () => {
    if (!props.serial) return;
    levelEditAt.current = Date.now();
    void apply(t('Battery level {level}%', { level }), () => setBatteryLevel(props.serial, level));
  };

  const applyGeo = () => {
    if (!props.serial) return;
    const latNum = lat.trim() === '' ? NaN : Number(lat);
    const lonNum = lon.trim() === '' ? NaN : Number(lon);
    if (!Number.isFinite(latNum) || !Number.isFinite(lonNum)) {
      props.notify('error', t('Latitude and longitude must be valid numbers.'));
      return;
    }
    void apply(`geo fix ${lat} ${lon}`, () => geoFix(props.serial, latNum, lonNum));
  };

  return (
    <div className="lv-live">
      <div className="lv-main">
        <div className="lv-actionbar" role="toolbar" aria-label={t('Stage actions')}>
          <div className="lv-action-group">
            <StatefulButton onAction={() => props.onScreenshot()} disabled={!props.serial}>
              <Camera size={14} /> {t('Capture')}
            </StatefulButton>
            <button
              type="button"
              className={props.recording ? 'emu-btn recording' : 'emu-btn'}
              aria-pressed={props.recording}
              onClick={props.onRecord}
              disabled={!props.serial}
            >
              <Video size={14} /> {props.recording ? t('Stop') : t('Record')}
            </button>
            <StatefulButton onAction={() => props.onBug()} disabled={!props.serial}>
              <Package size={14} /> {t('Bug')}
            </StatefulButton>
          </div>
          <div className="lv-action-group">
            <button
              type="button"
              className={props.options.floating ? 'emu-btn primary' : 'emu-btn ghost'}
              aria-pressed={props.options.floating}
              onClick={() => props.onOption({ floating: !props.options.floating })}
              disabled={!props.serial}
              data-tip={t('Floating scrcpy window (--always-on-top --window-borderless)')}
            >
              {props.options.floating ? <PinOff size={14} /> : <Pin size={14} />}
              {props.options.floating ? t('Dock') : t('Float')}
            </button>
            <button type="button" className="emu-btn ghost" onClick={props.onPopOut} disabled={!props.serial}>
              <SquareArrowOutUpRight size={14} /> {t('Pop Out')}
            </button>
          </div>
          {props.recordPath ? <span className="lv-record-path mono">{props.recordPath}</span> : null}
          <div className="lv-action-end">
            <button
              type="button"
              className={props.mirroring ? 'emu-btn' : 'emu-btn primary'}
              aria-pressed={props.mirroring}
              onClick={props.onToggleMirror}
              disabled={!props.serial}
            >
              {props.mirroring ? t('Stop mirror') : t('Start mirror')}
            </button>
            <button type="button" className="emu-btn ghost" onClick={props.onRetryMirror} disabled={!props.serial}>
              <RefreshCw size={13} /> {t('Restart')}
            </button>
            <span className="lv-fps" data-live={props.mirroring ? 'true' : undefined}>
              <Gauge size={14} aria-hidden="true" />
              {props.mirroring ? `${fps} FPS` : t('idle')}
            </span>
          </div>
        </div>

        <div className="lv-stage">
          <PhoneStage
            viewportRef={props.mirrorRef}
            aspect={screenAspect(geometry)}
            frame
            running={props.mirroring}
            stream={props.canvasStream}
            control={props.options.control}
            onStreamFps={(workerFps) => setFps(workerFps)}
            onStreamError={(message) => props.notify('error', message)}
            placeholder="DroidDock"
            hint={
              props.serial
                ? t('Start mirroring to see the device screen.')
                : t('Select a device and start mirroring.')
            }
            action={
              props.serial && !props.mirroring ? (
                <button type="button" className="emu-btn primary" onClick={props.onToggleMirror}>
                  <Play size={14} /> {t('Start mirror')}
                </button>
              ) : null
            }
          />
        </div>

        <div className="lv-keysbar">
          <div className="lv-keys" role="toolbar" aria-label={t('Hardware keys')}>
            {SHORTCUTS.map((item, index) => {
              const Icon = KEY_ICONS[item.key];
              const group = KEY_GROUPS[item.key] ?? 'misc';
              const prevGroup = index > 0 ? (KEY_GROUPS[SHORTCUTS[index - 1]?.key ?? ''] ?? 'misc') : group;
              return (
                <button
                  key={item.key}
                  type="button"
                  className="emu-btn ghost lv-key"
                  data-group={group}
                  data-group-start={group !== prevGroup ? 'true' : undefined}
                  onClick={() => props.onKey(item.key)}
                  disabled={!props.serial}
                >
                  <Icon size={13} />
                  {t(item.label)}
                </button>
              );
            })}
          </div>
          <button
            type="button"
            className={timelineOpen ? 'emu-btn ghost lv-timeline-toggle open' : 'emu-btn ghost lv-timeline-toggle'}
            aria-expanded={timelineOpen}
            aria-controls="lv-timeline-list"
            onClick={() => setTimelineOpen((open) => !open)}
          >
            <Activity size={14} aria-hidden="true" />
            {t('Action timeline')}
            <span className="lv-timeline-count">{props.actions.length}</span>
            <ChevronRight size={14} className="lv-timeline-chevron" aria-hidden="true" />
          </button>
        </div>

        {timelineOpen ? (
          <ul className="lv-timeline" id="lv-timeline-list">
            {props.actions.length === 0 ? (
              <li className="lv-timeline-empty">{t('No actions recorded yet.')}</li>
            ) : (
              props.actions.slice(-12).map((entry, index) => (
                <li key={`${index}-${entry}`} className="lv-timeline-item mono">
                  {entry}
                </li>
              ))
            )}
          </ul>
        ) : null}
      </div>

      <aside className="lv-rail">
        <SegmentedControl<LiveTab>
          size="sm"
          value={tab}
          onChange={setTab}
          ariaLabel={t('Live panels')}
          options={[
            { value: 'controls', label: t('Controls') },
            { value: 'mirror', label: t('Mirror') },
            { value: 'input', label: t('Input') },
            { value: 'window', label: t('Window') },
            { value: 'replay', label: t('Replay') }
          ]}
        />

        <div className="lv-rail-body" role="tabpanel" id="lv-panel">
          {tab === 'controls' ? (
            <>
              {!props.serial ? <p className="lv-note">{t('No device selected.')}</p> : null}

              <section className="lv-section">
                <h3 className="lv-heading">{t('Deep link')}</h3>
                <div className="lv-deeplink">
                  <input
                    type="text"
                    aria-label="Deep link"
                    value={deepLink}
                    placeholder="app://url"
                    onChange={(event) => setDeepLink(event.target.value)}
                    onKeyDown={(event) => {
                      if (event.key === 'Enter' && props.serial) props.onDeepLink(deepLink);
                    }}
                  />
                  <button
                    type="button"
                    className="emu-btn"
                    disabled={!props.serial}
                    onClick={() => props.onDeepLink(deepLink)}
                  >
                    <ExternalLink size={13} /> {t('Go')}
                  </button>
                </div>
              </section>

              <section className="lv-section">
                <h3 className="lv-heading">
                  {t('Battery')}
                  <span className="lv-heading-value">{battery ? `${battery.level}%` : '-'}</span>
                </h3>
                <Range
                  min={0}
                  max={100}
                  step={1}
                  aria-label={t('Battery level')}
                  data-tip="dumpsys battery set level"
                  value={level}
                  disabled={!props.serial || !battery || !!busy}
                  onChange={(next) => {
                    levelEditAt.current = Date.now();
                    setLevel(next);
                  }}
                  onPointerUp={commitLevel}
                  onKeyUp={commitLevel}
                />
                <Switch
                  label={t('Charging')}
                  on={!!battery?.charging}
                  disabled={!props.serial || !battery || !!busy}
                  onToggle={(next) => void apply(t('Charging'), () => setCharging(props.serial, next))}
                />
                <Switch
                  label={t('Battery saver')}
                  on={!!battery?.saver}
                  disabled={!props.serial || !battery || !!busy}
                  onToggle={(next) => void apply(t('Battery saver'), () => setBatterySaver(props.serial, next))}
                />
              </section>

              <section className="lv-section">
                <h3 className="lv-heading">{t('Connectivity')}</h3>
                <Switch
                  label={t('Airplane mode')}
                  on={!!net?.airplaneMode}
                  disabled={!props.serial || !net || !!busy}
                  onToggle={(next) => void apply(t('Airplane mode'), () => setAirplaneMode(props.serial, next))}
                />
                <Switch
                  label={t('Wi-Fi')}
                  on={!!net?.wifi}
                  disabled={!props.serial || !net || !!busy}
                  onToggle={(next) => void apply(t('Wi-Fi'), () => setWifi(props.serial, next))}
                />
                <Switch
                  label={t('Bluetooth')}
                  on={!!net?.bluetooth}
                  disabled={!props.serial || !net || !!busy}
                  onToggle={(next) => void apply(t('Bluetooth'), () => setBluetooth(props.serial, next))}
                />
                <Switch
                  label={t('Mobile data')}
                  on={!!net?.mobileData}
                  disabled={!props.serial || !net || !!busy}
                  onToggle={(next) => void apply(t('Mobile data'), () => setMobileData(props.serial, next))}
                />
              </section>

              <section className="lv-section">
                <Switch
                  label={t('Location')}
                  hint={t('Mock location')}
                  on={!!net?.location}
                  disabled={!props.serial || !net || !!busy}
                  onToggle={(next) => void apply(t('Location'), () => setLocation(props.serial, next))}
                />
                <div className="lv-geo">
                  <Field label={t('Lat')}>
                    <input type="number" step="any" value={lat} onChange={(event) => setLat(event.target.value)} />
                  </Field>
                  <Field label={t('Lng')}>
                    <input type="number" step="any" value={lon} onChange={(event) => setLon(event.target.value)} />
                  </Field>
                </div>
                <button
                  type="button"
                  className="emu-btn"
                  disabled={!props.serial || !!busy}
                  data-tip={t('geo fix <lng> <lat> on the emulator console')}
                  onClick={applyGeo}
                >
                  <Crosshair size={13} /> {t('Apply')}
                </button>
              </section>

              <section className="lv-section">
                <h3 className="lv-heading">{t('Android Auto')}</h3>
                <p className="lv-note">{t('Requires Android Auto app installed on the phone.')}</p>
                <button type="button" className="emu-btn" onClick={() => props.goTo('androidauto')}>
                  <Car size={13} /> {t('Connect')}
                </button>
              </section>

              {busy ? <p className="lv-note">{t('applying: {label}…', { label: busy })}</p> : null}
            </>
          ) : null}

          {tab === 'mirror' ? (
            <>
              <section className="lv-section">
                <Field label={t('Quality')}>
                  <Select
                    ariaLabel={t('Mirror quality')}
                    value={String(requested)}
                    options={qualityChoices(geometry)}
                    onChange={(value) => props.onQuality(Number(value))}
                  />
                </Field>
                <Field label={t('Frame rate')}>
                  <Select
                    ariaLabel={t('Mirror frame rate')}
                    value={String(props.options.maxFps)}
                    options={fpsChoices(props.info?.refreshRate)}
                    onChange={(value) => props.onOption({ maxFps: Number(value) })}
                  />
                </Field>
                <Field label={t('Renderer (--render-driver)')}>
                  <Select
                    ariaLabel={t('scrcpy renderer')}
                    value={props.options.renderDriver}
                    options={RENDER_DRIVERS}
                    onChange={(value) => props.onOption({ renderDriver: value as MirrorOptions['renderDriver'] })}
                  />
                </Field>
                <Field label={t('Render fit (--render-fit)')}>
                  <Select
                    ariaLabel={t('Render fit')}
                    value={props.options.renderFit}
                    options={RENDER_FITS}
                    onChange={(value) => props.onOption({ renderFit: value as MirrorOptions['renderFit'] })}
                  />
                </Field>
              </section>
              {stale ? (
                <section className="lv-section">
                  <p className="lv-note">{t('Resolution, renderer and fit only change when the session restarts.')}</p>
                  <button type="button" className="emu-btn ghost full" onClick={props.onRetryMirror}>
                    <RefreshCw size={13} /> {t('Apply now')}
                  </button>
                </section>
              ) : null}
              <section className="lv-section">
                <Kv
                  rows={[
                    [t('Stream'), encoded || '-'],
                    [t('Window'), windowSize],
                    ['FPS', props.mirroring ? String(fps) : t('stopped')],
                    [t('Renderer'), props.mirroring ? (renderer || t('waiting…')) : '-']
                  ]}
                />
                <p className="lv-note">
                  {props.canvasStream?.wsUrl
                    ? t('Streaming directly into the hardware-accelerated canvas pipeline.')
                    : props.options.renderDriver === 'auto'
                      ? t('In "Auto" SDL3 picks the driver. The Renderer field shows the active one.')
                      : t('"{driver}" is only a suggestion to SDL3; Renderer shows the active one.', {
                          driver: props.options.renderDriver
                        })}
                </p>
              </section>
              <section className="lv-section">
                <button type="button" className="emu-btn ghost" onClick={() => props.goTo('design')}>
                  <Sparkles size={13} /> {t('Design overlay')}
                </button>
              </section>
            </>
          ) : null}

          {tab === 'input' ? (
            <section className="lv-section">
              <Field label={t('Mouse (--mouse)')}>
                <Select
                  ariaLabel={t('Mouse mode')}
                  value={props.options.mouseMode}
                  options={INPUT_MODES}
                  disabled={!props.options.control}
                  onChange={(value) => props.onOption({ mouseMode: value as MirrorOptions['mouseMode'] })}
                />
              </Field>
              <Field label={t('Keyboard (--keyboard)')}>
                <Select
                  ariaLabel={t('Keyboard mode')}
                  value={props.options.keyboardMode}
                  options={INPUT_MODES}
                  disabled={!props.options.control}
                  onChange={(value) => props.onOption({ keyboardMode: value as MirrorOptions['keyboardMode'] })}
                />
              </Field>
              <Field label={t('Gamepad (--gamepad)')}>
                <Select
                  ariaLabel={t('Gamepad mode')}
                  value={props.options.gamepadMode}
                  options={GAMEPAD_MODES}
                  disabled={!props.options.control}
                  onChange={(value) => props.onOption({ gamepadMode: value as MirrorOptions['gamepadMode'] })}
                />
              </Field>
              <Field label={t('Secondary clicks (--mouse-bind)')}>
                <Select
                  ariaLabel={t('Mouse bindings')}
                  value={props.options.mouseBind}
                  options={MOUSE_BINDS}
                  disabled={!props.options.control}
                  onChange={(value) => props.onOption({ mouseBind: value })}
                />
              </Field>
              <Switch
                label={t('Mouse hover')}
                hint={t('off sends --no-mouse-hover')}
                on={props.options.mouseHover}
                disabled={!props.options.control}
                onToggle={(next) => props.onOption({ mouseHover: next })}
              />
              <p className="lv-note">{t('Multitouch needs a touchscreen or pen. The mouse only makes one pointer.')}</p>
              <p className="lv-note">{t('Mouse, keyboard, gamepad and bindings apply on the next session start.')}</p>
            </section>
          ) : null}

          {tab === 'window' ? (
            <section className="lv-section">
              <Switch
                label={t('Floating mode')}
                hint={
                  props.options.floating
                    ? t('detached window: --always-on-top --window-borderless')
                    : t('embedded in the DroidDock frame (default)')
                }
                on={props.options.floating}
                disabled={!props.serial}
                onToggle={(next) => props.onOption({ floating: next })}
              />
              <Field label={t('Position')}>
                <Select
                  ariaLabel={t('Floating window corner')}
                  value={props.options.floatCorner}
                  options={FLOAT_CORNERS}
                  disabled={!props.options.floating}
                  onChange={(corner) => applyFloat(corner as FloatCorner, props.options.floatScale)}
                />
              </Field>
              <Field label={t('Size')}>
                <Select
                  ariaLabel={t('Floating window size')}
                  value={String(props.options.floatScale)}
                  options={FLOAT_SCALES}
                  disabled={!props.options.floating}
                  onChange={(scale) => applyFloat(props.options.floatCorner, Number(scale))}
                />
              </Field>
              <Field label={t('Opacity')}>
                <Select
                  ariaLabel={t('Floating window opacity')}
                  value={String(props.options.floatOpacity)}
                  options={FLOAT_OPACITIES}
                  disabled={!props.options.floating}
                  onChange={(value) => props.onFloatOpacity(Number(value))}
                />
              </Field>
              <Kv
                rows={[
                  [
                    t('Geometry'),
                    props.options.floating && props.options.floatWidth > 0
                      ? `${props.options.floatWidth} × ${props.options.floatHeight} @ ${props.options.floatX},${props.options.floatY}`
                      : '-'
                  ],
                  [t('Always on top'), props.options.floating ? t('yes (--always-on-top)') : t('no')],
                  [t('Frame'), props.options.floating ? t('borderless') : t('embedded in DroidDock')]
                ]}
              />
              {props.floatNote ? <p className="lv-note">{props.floatNote}</p> : null}
              <p className="lv-note">
                {t('Toggling floating mode restarts the session; position, size and opacity apply instantly.')}
              </p>
            </section>
          ) : null}

          {tab === 'replay' ? (
            <section className="lv-section">
              <Switch
                label={t('Replay buffer')}
                hint={
                  replay?.running
                    ? t('segments of {sec}s, {used} of {cap} on the device', {
                        sec: replay.segmentSeconds,
                        used: replay.segments,
                        cap: replay.capacity
                      })
                    : t('segments of {sec}s, retaining ~{total}s', {
                        sec: REPLAY_SEGMENT_SECONDS,
                        total: REPLAY_SECONDS
                      })
                }
                on={!!replay?.running}
                disabled={!props.serial || props.replayBusy}
                onToggle={() => props.onReplayToggle(replaySize)}
              />
              <Kv
                rows={[
                  [t('State'), replay?.running ? t('active') : t('inactive')],
                  [
                    t('Retains'),
                    replay?.running
                      ? t('~{kept}s of {total}s', {
                          kept: replay.segments * replay.segmentSeconds,
                          total: replay.seconds
                        })
                      : `~${REPLAY_SECONDS}s`
                  ],
                  [t('Resolution'), replay?.running ? (replay.size || t('native')) : (replaySize || t('native'))],
                  [t('Running for'), replay?.running ? `${replay.elapsed}s` : '-'],
                  [t('Folder'), replay?.outputDir || 'Pictures\\DroidDock']
                ]}
              />
              <StatefulButton
                variant="primary"
                className="full"
                onAction={() => props.onReplaySave()}
                disabled={!replay?.running || props.replayBusy}
              >
                <Save size={13} />{' '}
                {props.replayBusy ? t('Building the clip…') : t('Save last {secs}s', { secs: REPLAY_SECONDS })}
              </StatefulButton>
              {replay?.lastError ? <p className="lv-note lv-danger">{replay.lastError}</p> : null}
              {props.replayClip ? (
                <>
                  <Kv
                    rows={[
                      [t('Clip'), `${props.replayClip.seconds.toFixed(1)}s, ${bytes(props.replayClip.bytes)}`],
                      [t('Segments'), String(props.replayClip.segments)]
                    ]}
                  />
                  <p className="lv-note mono">{props.replayClip.path}</p>
                  {props.replayClip.note ? <p className="lv-note">{props.replayClip.note}</p> : null}
                </>
              ) : null}
              <p className="lv-note">
                {t('The clip ends at the last finished segment. The part still recording is discarded.')} ffmpeg:{' '}
                <span className="mono">{replay?.ffmpeg || 'ffmpeg'}</span>
              </p>
            </section>
          ) : null}
        </div>

        <footer className="lv-quick-bar" aria-label={t('Inspectors')}>
          {QUICK_JUMPS.map((item) => {
            const Icon = item.icon;
            return (
              <button
                key={item.page}
                type="button"
                className="emu-btn ghost sm lv-quick"
                onClick={() => props.goTo(item.page)}
              >
                <Icon size={12} />
                <span>{t(item.label)}</span>
              </button>
            );
          })}
        </footer>
      </aside>
    </div>
  );
}
