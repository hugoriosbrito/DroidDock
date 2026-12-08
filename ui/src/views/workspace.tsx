/* Workspace sections: Apps, Logcat, and Intents. Every number rendered here
   comes from a real adb / sdkmanager / emulator call - when a value cannot be
   read the view says so instead of inventing one. */
import { useCallback, useDeferredValue, useEffect, useMemo, useRef, useState } from 'react';
import type { CSSProperties, ReactNode } from 'react';
import {
  Bell, Camera, Check, Download, Eraser, ExternalLink, FileText, Globe, Info, ListRestart,
  Mail, MessageSquare, Package, Pause, Phone, Play, Plus, RefreshCw, Rocket, ScrollText,
  Search, Send, SlidersHorizontal, Square, Store, Terminal, Trash2, Wifi
} from 'lucide-react';
import {
  ConfirmAction, CopyButton, Empty, Field, Kv, Panel, Pill, Select, Stat, StatefulButton, Switch,
  Toolbar, text
} from '../components/kit';
import { LogStream } from '../components/logstream';
import { api } from '../lib/api';
import { matchesLevel, matchesText, parseLogcat } from '../lib/logcat';
import type { LogLine } from '../lib/logcat';
import '../styles/workspace.css';
import { dialNumber, incomingCall, isEmulatorSerial, placeCall, sendSms } from '../lib/devstate';
import { localeTag, t, useT } from '../lib/i18n';
import type { PkgDetail, PkgInfo, ViewProps } from '../lib/types';

/* ----------------------------------------------------- shared package cache */

const pkgCache = new Map<string, PkgInfo[]>();
const pkgInFlight = new Map<string, Promise<PkgInfo[]>>();

export function getCachedPackages(serial: string): PkgInfo[] | undefined {
  return serial ? pkgCache.get(serial) : undefined;
}

export function invalidatePackageCache(serial?: string): void {
  if (serial) {
    pkgCache.delete(serial);
    pkgInFlight.delete(serial);
  } else {
    pkgCache.clear();
    pkgInFlight.clear();
  }
}

export async function fetchPackagesCached(serial: string, force = false): Promise<PkgInfo[]> {
  if (!serial) return [];
  if (!force) {
    const cached = pkgCache.get(serial);
    if (cached) return cached;
    const inflight = pkgInFlight.get(serial);
    if (inflight) return inflight;
  }
  const req = api
    .pkgList(serial)
    .then((list) => {
      pkgCache.set(serial, list);
      pkgInFlight.delete(serial);
      return list;
    })
    .catch((err) => {
      pkgInFlight.delete(serial);
      throw err;
    });
  pkgInFlight.set(serial, req);
  return req;
}

/* ------------------------------------------------------------------ apps */

export type AppsProps = ViewProps & { onAction: (text: string) => void };

export function AppsView(props: AppsProps) {
  const t = useT();
  const serial = props.serial;
  const [packages, setPackages] = useState<PkgInfo[]>(() => getCachedPackages(serial) ?? []);
  const [query, setQuery] = useState('');
  const deferredQuery = useDeferredValue(query);
  const [systemToo, setSystemToo] = useState(false);
  const [selected, setSelected] = useState('');
  const [detail, setDetail] = useState<PkgDetail | null>(null);
  const [busy, setBusy] = useState('');
  const [loading, setLoading] = useState(false);

  const serialRef = useRef(serial);
  serialRef.current = serial;
  const systemTooRef = useRef(systemToo);
  systemTooRef.current = systemToo;

  const load = useCallback(
    async (force = false) => {
      if (!serial) {
        setPackages([]);
        setSelected('');
        setLoading(false);
        return;
      }
      const cached = !force ? getCachedPackages(serial) : undefined;
      if (cached) {
        setPackages(cached);
        setSelected((current) =>
          cached.some((item) => item.package === current)
            ? current
            : cached.find((item) => systemTooRef.current || !item.system)?.package ?? ''
        );
        setLoading(false);
        return;
      }
      setLoading(true);
      try {
        const list = await fetchPackagesCached(serial, force);
        if (serialRef.current !== serial) return;
        setPackages(list);
        setSelected((current) =>
          list.some((item) => item.package === current)
            ? current
            : list.find((item) => systemTooRef.current || !item.system)?.package ?? ''
        );
      } catch (error) {
        if (serialRef.current === serial) {
          props.notify('error', t('Failed to list packages: {error}', { error: String(error) }));
        }
      } finally {
        if (serialRef.current === serial) setLoading(false);
      }
    },
    [serial, props.notify]
  );

  useEffect(() => {
    void load(false);
  }, [load]);

  useEffect(() => {
    setDetail(null);
    if (!serial || !selected) return;
    let alive = true;
    void api
      .pkgDetail(serial, selected)
      .then((value) => {
        if (alive) setDetail(value);
      })
      .catch((error) => {
        if (alive) {
          setDetail(null);
          props.notify('error', t('Detail for {pkg}: {error}', { pkg: selected, error: String(error) }));
        }
      });
    return () => {
      alive = false;
    };
  }, [serial, selected, props.notify]);

  const rows = useMemo(() => {
    const needle = deferredQuery.trim().toLowerCase();
    return packages.filter(
      (item) => (systemToo || !item.system) && (!needle || `${item.package} ${item.label}`.toLowerCase().includes(needle))
    );
  }, [packages, deferredQuery, systemToo]);

  const act = async (label: string, run: () => Promise<string>, pkg: string, mutatesPackages = false) => {
    setBusy(label);
    try {
      const out = await run();
      props.notify('info', out || t('{label} done', { label }));
      props.onAction(`${new Date().toLocaleTimeString(localeTag())} ${label} ${pkg}`);
      if (label === t('Uninstall')) setDetail(null);
      if (mutatesPackages || label === t('Uninstall') || label === t('Install APK')) {
        invalidatePackageCache(serial);
        await load(true);
      }
    } catch (error) {
      props.notify('error', t('{label}: {error}', { label, error: String(error) }));
      throw error;
    } finally {
      setBusy('');
    }
  };

  return (
    <div className="vw-apps">
      <div className="vw-grid two">
        <Panel
          title={t('Packages')}
          icon={<Package size={15} />}
          actions={
            <>
              <StatefulButton
                variant="ghost"
                disabled={!!busy}
                onAction={() =>
                  act(
                    t('Install APK'),
                    async () => {
                      const path = await api.pickApk();
                      if (!path) return t('Install cancelled');
                      return api.installApk(serial, path);
                    },
                    selected
                  )
                }
              >
                <Download size={13} /> {t('Install APK')}
              </StatefulButton>
              <button
                type="button"
                className="emu-btn ghost icon-only"
                aria-label={t('Reload')}
                data-tip={t('Reload')}
                onClick={() => {
                  invalidatePackageCache(serial);
                  void load(true);
                }}
              >
                <RefreshCw size={13} />
              </button>
              <span className="vw-toolbar-sep" aria-hidden="true" />
              <span className="vw-inline-count">
                <b>{rows.length}</b> {t('shown')}
              </span>
            </>
          }
        >
          <Toolbar>
            <Field label={t('Filter')} className="vw-search">
              <span className="vw-input-icon">
                <Search size={13} aria-hidden="true" />
                <input
                  aria-label={t('Filter packages')}
                  placeholder={t('Filter packages…')}
                  value={query}
                  onChange={(event) => setQuery(event.target.value)}
                />
              </span>
            </Field>
            <Switch label={t('Show system')} on={systemToo} onToggle={setSystemToo} />
          </Toolbar>
          <div className="vw-scroll">
            {rows.length === 0 ? (
              <div className="dd-inset-frame">
                {loading ? (
                  <div className="vw-skel" aria-busy="true" aria-label={t('Loading packages…')}>
                    {Array.from({ length: 8 }, (_, index) => (
                      <span key={index} className="vw-skel-row" />
                    ))}
                  </div>
                ) : (
                  <Empty
                    text={!serial ? t('No device selected.') : t('No package matches the filter.')}
                  />
                )}
              </div>
            ) : (
              <ul className="vw-list compact">
                {rows.map((item) => (
                  <li
                    key={item.package}
                    className={item.package === selected ? 'vw-row active' : 'vw-row'}
                    style={{ contentVisibility: 'auto', containIntrinsicBlockSize: 'auto 2.5rem' } as CSSProperties}
                  >
                    <span className="vw-row-icon" aria-hidden="true">
                      <Package size={14} />
                    </span>
                    <button type="button" className="vw-row-main as-button" onClick={() => setSelected(item.package)}>
                      <b>{item.package}</b>
                      <small>{item.path || item.label || t('apk not reported by pm')}</small>
                    </button>
                    {item.system ? <Pill tone="muted" className="vw-row-pill">{t('system')}</Pill> : null}
                    <button
                      type="button"
                      className="emu-btn ghost icon-only vw-row-action"
                      aria-label={t('Launch {pkg}', { pkg: item.package })}
                      data-tip={t('Launch {pkg}', { pkg: item.package })}
                      onClick={() => void act(t('Launch'), () => api.pkgLaunch(serial, item.package), item.package)}
                    >
                      <Play size={12} />
                    </button>
                  </li>
                ))}
              </ul>
            )}
          </div>
        </Panel>

        <Panel title={t('Detail')} icon={<FileText size={15} />} actions={
              <span className="vw-detail-pkg mono" data-tip={selected ?? undefined}>
                {text(selected, '-')}
              </span>
            }>
          {!detail ? (
            <div className="dd-inset-frame">
              <Empty text={t('Select a package to see permissions, build and activities.')} />
            </div>
          ) : (
            <>
              <Toolbar>
                <StatefulButton
                  variant="primary"
                  disabled={!!busy}
                  onAction={() => act(t('Launch'), () => api.pkgLaunch(serial, detail.package), detail.package)}
                >
                  <Rocket size={13} /> {t('Launch')}
                </StatefulButton>
                <button
                  type="button"
                  className="emu-btn"
                  disabled={!!busy}
                  onClick={() => void act(t('Stop'), () => api.pkgAction(serial, detail.package, 'stop'), detail.package)}
                >
                  <Square size={13} /> {t('Stop')}
                </button>
                <button
                  type="button"
                  className="emu-btn"
                  disabled={!!busy}
                  onClick={() => void act(t('Clear data'), () => api.pkgAction(serial, detail.package, 'clear'), detail.package)}
                >
                  <Eraser size={13} /> {t('Clear data')}
                </button>
                <ConfirmAction
                  icon={<Trash2 size={13} />}
                  label={t('Uninstall')}
                  confirmLabel={t('Confirm?')}
                  tip={t('Uninstall {pkg}?', { pkg: detail.package })}
                  disabled={!!busy}
                  onConfirm={() => act(t('Uninstall'), () => api.pkgAction(serial, detail.package, 'uninstall'), detail.package, true)}
                />
              </Toolbar>

              <div className="vw-scroll">
                <h3 className="vw-subhead">{t('Build & install')}</h3>
                <Kv
                  rows={[
                    [t('Version'), `${text(detail.versionName, '-')} (${text(detail.versionCode, '-')})`],
                    [t('Min SDK'), text(detail.minSdk, '-')],
                    [t('Target SDK'), text(detail.targetSdk, '-')],
                    [t('Signing'), text(detail.signer, '-')],
                    [t('System app'), detail.system ? t('yes') : t('no')],
                    ['APK', text(detail.path, '-')]
                  ]}
                />
                <h3 className="vw-subhead">{t('Install info')}</h3>
                <Kv
                  rows={[
                    [t('First install'), text(detail.firstInstall, '-')],
                    [t('Last update'), text(detail.lastUpdate, '-')]
                  ]}
                />
                <h3 className="vw-subhead">{t('Permissions ({n})', { n: detail.permissions.length })}</h3>
                {detail.permissions.length === 0 ? (
                  <Empty text={t('No permissions declared.')} />
                ) : (
                  <div className="vw-chips capped">
                    {detail.permissions.slice(0, 300).map((item) => (
                      <span key={item} className="vw-chip mono">
                        {item}
                      </span>
                    ))}
                    {detail.permissions.length > 300 ? (
                      <span className="vw-note">{t('+{n} permissions not listed', { n: detail.permissions.length - 300 })}</span>
                    ) : null}
                  </div>
                )}
                <h3 className="vw-subhead">{t('Activities ({n})', { n: detail.activities.length })}</h3>
                {detail.activities.length === 0 ? (
                  <Empty text={t('No launcher activity declared.')} />
                ) : (
                  <ul className="vw-list">
                    {detail.activities.map((item) => (
                      <li key={item} className="vw-row">
                        <span className="mono vw-row-flex vw-activity">{item}</span>
                      </li>
                    ))}
                  </ul>
                )}
                {detail.services.length > 0 || detail.receivers.length > 0 ? (
                  <>
                    <h3 className="vw-subhead">{t('Services & receivers')}</h3>
                    <p className="vw-note vw-meta-gap">
                      <span>{t('{n} services', { n: detail.services.length })}</span>
                      <span>{t('{n} receivers', { n: detail.receivers.length })}</span>
                    </p>
                  </>
                ) : null}
                {detail.note ? <p className="vw-note">{detail.note}</p> : null}
              </div>
            </>
          )}
        </Panel>
      </div>
    </div>
  );
}

/* ---------------------------------------------------------------- logcat */

const LOGCAT_PRESETS: { name: string; level: string; query: string; hint: string }[] = [
  { name: 'All', level: 'V', query: '', hint: 'no filter' },
  { name: 'Errors & crashes', level: 'E', query: '', hint: 'E and F' },
  { name: 'Warnings+', level: 'W', query: '', hint: 'W, E and F' },
  { name: 'Network', level: 'V', query: 'okhttp|HttpURLConnection|NetworkSecurityConfig|Volley', hint: 'HTTP traffic' },
  { name: 'ActivityManager', level: 'V', query: 'ActivityManager|ActivityTaskManager', hint: 'activity lifecycle' },
  { name: 'WebView', level: 'V', query: 'chromium|WebView|Cronet', hint: 'web rendering' },
  { name: 'Sensors & input', level: 'V', query: 'SensorService|InputReader|InputDispatcher', hint: 'sensors and touch' }
];

export type LogcatProps = ViewProps & {
  rawLines?: string[];
  parsedLines?: LogLine[];
  paused: boolean;
  streaming: boolean;
  onTogglePause: () => void;
  onToggleStream: () => void;
  onClear: () => void;
  onAction: (text: string) => void;
};

export function LogcatView(props: LogcatProps) {
  const t = useT();
  const serial = props.serial;
  const isActive = props.isActive !== false;

  const [query, setQuery] = useState('');
  const [level, setLevel] = useState('V');
  const [clock, setClock] = useState<'time' | 'clock'>('time');
  const [preset, setPreset] = useState('All');
  const [packages, setPackages] = useState<PkgInfo[]>(() => getCachedPackages(serial) ?? []);
  const [pinned, setPinned] = useState('');
  const [pid, setPid] = useState('');
  const [follow, setFollow] = useState(true);
  const [exported, setExported] = useState('');
  const [busy, setBusy] = useState('');

  useEffect(() => {
    if (!serial) {
      setPackages([]);
      return;
    }
    const cached = getCachedPackages(serial);
    if (cached) {
      setPackages(cached);
      return;
    }
    let alive = true;
    void fetchPackagesCached(serial)
      .then((list) => {
        if (alive) setPackages(list);
      })
      .catch(() => {
        if (alive) setPackages([]);
      });
    return () => {
      alive = false;
    };
  }, [serial]);

  /* "Select package" follows the process id, pausing when Logcat tab is hidden. */
  useEffect(() => {
    setPid('');
    if (!serial || !pinned || !follow || !isActive) return;
    let cancelled = false;
    let timer = 0;
    const loop = async () => {
      try {
        const out = await api.shell(serial, `pidof -s ${pinned}`);
        if (!cancelled) setPid(out.trim().split(/\s+/)[0] || '');
      } catch {
        if (!cancelled) setPid('');
      }
      if (!cancelled) {
        timer = window.setTimeout(() => void loop(), 3000);
      }
    };
    void loop();
    return () => {
      cancelled = true;
      if (timer) window.clearTimeout(timer);
    };
  }, [serial, pinned, follow, isActive]);

  const lines = useMemo(
    () => props.parsedLines ?? parseLogcat(props.rawLines ?? []),
    [props.parsedLines, props.rawLines]
  );

  const scoped = useMemo(() => {
    if (!pinned) return lines;
    if (!pid) return lines;
    return lines.filter((line) => line.pid === pid);
  }, [lines, pinned, pid]);

  const counts = useMemo(() => {
    const out: Record<string, number> = { V: 0, D: 0, I: 0, W: 0, E: 0, F: 0, '?': 0 };
    for (const line of scoped) out[line.level] = (out[line.level] ?? 0) + 1;
    return out;
  }, [scoped]);

  const choosePreset = (name: string) => {
    const found = LOGCAT_PRESETS.find((item) => item.name === name);
    setPreset(name);
    if (!found) return;
    setLevel(found.level);
    setQuery(found.query);
  };

  const doExport = async () => {
    setBusy('Export');
    try {
      const name = `logcat-${new Date().toISOString().replace(/[:.]/g, '-')}.txt`;
      const filtered = scoped.filter((line) => matchesLevel(line, level) && matchesText(line, query));
      const path = await api.exportLogcat(filtered.map((line) => line.raw), name);
      setExported(path);
      props.onAction(t('Export logcat ({n} lines)', { n: filtered.length }));
      props.notify('info', t('Logcat exported: {path}', { path }));
    } catch (error) {
      props.notify('error', t('Export failed, {error}', { error: String(error) }));
    } finally {
      setBusy('');
    }
  };

  return (
    <div className="vw-logcat">
      <Panel
        title={t('Logcat')}
        icon={<ScrollText size={15} />}
        actions={
          <>
            <span className="vw-inline-counts" aria-label={t('Lines per level')}>
              <span className="vw-inline-count"><b>{counts.V ?? 0}</b> V</span>
              <span className="vw-inline-count"><b>{counts.D ?? 0}</b> D</span>
              <span className="vw-inline-count"><b>{counts.I ?? 0}</b> I</span>
              <span className="vw-inline-count warn"><b>{counts.W ?? 0}</b> W</span>
              <span className="vw-inline-count danger"><b>{counts.E ?? 0}</b> E</span>
              <span className="vw-inline-count danger"><b>{counts.F ?? 0}</b> F</span>
            </span>
            <span className={props.streaming ? 'vw-status live' : 'vw-status'}>
              {props.streaming ? t('streaming') : t('stopped')}
              {props.paused ? ` (${t('paused')})` : ''}
            </span>
          </>
        }
      >
        <Toolbar ariaLabel={t('Logcat controls')}>
          <button
            type="button"
            className="emu-btn primary"
            onClick={props.onToggleStream}
          >
            {props.streaming ? <Square size={13} /> : <Play size={13} />} {props.streaming ? t('Stop stream') : t('Start stream')}
          </button>
          <button type="button" className="emu-btn ghost" onClick={props.onTogglePause}>
            <Pause size={13} /> {props.paused ? t('Resume') : t('Pause')}
          </button>
          <button type="button" className="emu-btn ghost" onClick={props.onClear}>
            <Eraser size={13} /> {t('Clear')}
          </button>
          <StatefulButton variant="ghost" disabled={!!busy || scoped.length === 0} onAction={() => doExport()}>
            <Download size={13} /> {t('Export')}
          </StatefulButton>
          <span className="vw-toolbar-sep" aria-hidden="true" />
          <Field label={t('Presets')}>
            <Select
              ariaLabel={t('Presets')}
              placeholder={t('Custom')}
              value={preset}
              onChange={(value) => choosePreset(value)}
              options={LOGCAT_PRESETS.map((item) => ({ value: item.name, label: `${t(item.name)} / ${t(item.hint)}` }))}
            />
          </Field>
          <Field label={t('Select package')}>
            <Select
              ariaLabel={t('Select package')}
              value={pinned}
              onChange={(value) => setPinned(value)}
              options={[
                { value: '', label: t('All processes') },
                ...packages.map((item) => ({ value: item.package, label: item.label || item.package }))
              ]}
            />
          </Field>
          <Switch
            label={t('Follow PID')}
            hint={pinned ? (pid ? `pidof ${pid}` : t('pid unavailable')) : t('select a package')}
            on={follow}
            disabled={!pinned}
            onToggle={setFollow}
          />
          <Field label={t('Text')}>
            <input placeholder={t('Filter lines…')} value={query} onChange={(event) => { setQuery(event.target.value); setPreset('Custom'); }} />
          </Field>
          <Field label={t('Level')}>
            <Select
              ariaLabel={t('Level')}
              value={level}
              onChange={(value) => { setLevel(value); setPreset('Custom'); }}
              options={[
                { value: 'V', label: 'Verbose (V+)' },
                { value: 'D', label: 'Debug (D+)' },
                { value: 'I', label: 'Info (I+)' },
                { value: 'W', label: 'Warning (W+)' },
                { value: 'E', label: 'Error (E+)' },
                { value: 'F', label: 'Fatal (F)' }
              ]}
            />
          </Field>
          <button type="button" className="emu-btn ghost" onClick={() => setClock(clock === 'time' ? 'clock' : 'time')}>
            {clock === 'time' ? t('TIME column') : t('CLOCK column')}
          </button>
        </Toolbar>
        {pid === '' && pinned && follow ? (
          <p className="vw-note">
            {t('No running process for {pkg}', { pkg: pinned })} {t('Waiting for a pid.')}
          </p>
        ) : null}
        {exported ? (
          <p className="vw-note mono">
            {t('Saved to')} <span className="vw-out-inline">{exported}</span>
          </p>
        ) : null}
        <LogStream
          lines={scoped}
          query={query}
          level={level}
          clock={clock}
          streaming={props.streaming}
          emptyAction={
            <button type="button" className="emu-btn primary" onClick={props.onToggleStream}>
              <Play size={13} /> {t('Start stream')}
            </button>
          }
        />
      </Panel>
    </div>
  );
}

/* --------------------------------------------------------------- intents */

type IntentExtra = { key: string; value: string; type: string };

type IntentPreset = {
  id: string;
  label: string;
  desc: string;
  icon: ReactNode;
  hint: string;
  action: string;
  data?: string;
  mime?: string;
  component?: string;
  extras?: IntentExtra[];
  flags?: string[];
  special?: 'call';
};

export const INTENT_TYPES = ['string', 'int', 'bool', 'long', 'float', 'uri'];

export const INTENT_FLAGS: { value: string; label: string }[] = [
  { value: '0x10000000', label: 'FLAG_ACTIVITY_NEW_TASK' },
  { value: '0x04000000', label: 'FLAG_ACTIVITY_CLEAR_TOP' },
  { value: '0x00008000', label: 'FLAG_ACTIVITY_CLEAR_TASK' },
  { value: '0x20000000', label: 'FLAG_ACTIVITY_SINGLE_TOP' },
  { value: '0x00000001', label: 'FLAG_GRANT_READ_URI_PERMISSION' },
  { value: '0x00000002', label: 'FLAG_GRANT_WRITE_URI_PERMISSION' }
];

export const INTENT_PRESETS: IntentPreset[] = [
  { id: 'view', label: 'Open URL', desc: 'Opens the browser on a link.', icon: <ExternalLink size={15} />, hint: 'am start -a VIEW', action: 'android.intent.action.VIEW', data: 'https://example.com' },
  { id: 'dial', label: 'Dial', desc: 'Dials a number in Phone.', icon: <Phone size={15} />, hint: 'am start -a DIAL', action: 'android.intent.action.DIAL', data: 'tel:+15551234567' },
  {
    id: 'sms',
    label: 'Send SMS',
    desc: 'Composes an SMS to the number.',
    icon: <MessageSquare size={15} />,
    hint: 'am start -a SENDTO + sms_body',
    action: 'android.intent.action.SENDTO',
    data: 'smsto:+15551234567',
    extras: [{ key: 'sms_body', value: 'DroidDock: SMS test', type: 'string' }]
  },
  { id: 'call', label: 'Incoming call', desc: 'Simulates an incoming call.', icon: <Bell size={15} />, hint: 'emulator telecom (gsm call), not am start', action: '', special: 'call' },
  { id: 'mail', label: 'Send e-mail', desc: 'Composes an e-mail in the default app.', icon: <Mail size={15} />, hint: 'am start -a SENDTO mailto:', action: 'android.intent.action.SENDTO', data: 'mailto:dev@example.com' },
  { id: 'wifi', label: 'Wi-Fi settings', desc: 'Opens Wi-Fi settings.', icon: <Wifi size={15} />, hint: 'am start -a WIFI_SETTINGS', action: 'android.settings.WIFI_SETTINGS' },
  { id: 'search', label: 'Web search', desc: 'Searches a term on the web.', icon: <Search size={15} />, hint: 'am start -a WEB_SEARCH --es query', action: 'android.intent.action.WEB_SEARCH', extras: [{ key: 'query', value: 'DroidDock', type: 'string' }] },
  { id: 'market', label: 'Play Store', desc: 'Opens an app page in the store.', icon: <Store size={15} />, hint: 'am start -a VIEW market://', action: 'android.intent.action.VIEW', data: 'market://details?id=com.android.settings' },
  { id: 'camera', label: 'Camera', desc: 'Opens the camera to capture a photo.', icon: <Camera size={15} />, hint: 'am start -a IMAGE_CAPTURE', action: 'android.media.action.IMAGE_CAPTURE' },
  { id: 'settings', label: 'Settings', desc: 'Opens system settings.', icon: <SlidersHorizontal size={15} />, hint: 'am start -a SETTINGS', action: 'android.settings.SETTINGS' },
  { id: 'browser', label: 'Browser', desc: 'Opens a page in the browser.', icon: <Globe size={15} />, hint: 'am start -a VIEW https://', action: 'android.intent.action.VIEW', data: 'https://developer.android.com' }
];

export type IntentsProps = ViewProps & { onAction: (text: string) => void };

export function IntentsView(props: IntentsProps) {
  const t = useT();
  const [action, setAction] = useState('android.intent.action.VIEW');
  const [data, setData] = useState('');
  const [mime, setMime] = useState('');
  const [component, setComponent] = useState('');
  const [extras, setExtras] = useState<IntentExtra[]>([]);
  const [flags, setFlags] = useState<string[]>([]);
  const [number, setNumber] = useState('+15551234567');
  const [message, setMessage] = useState(() => t('DroidDock: SMS test'));
  const [filter, setFilter] = useState('');
  const [lastPreset, setLastPreset] = useState('view');
  const [history, setHistory] = useState<{ at: string; label: string; action: string }[]>([]);
  const [busy, setBusy] = useState('');
  const [output, setOutput] = useState('');
  const [isEmu, setIsEmu] = useState<boolean | null>(null);

  useEffect(() => {
    if (!props.serial) {
      setIsEmu(null);
      return;
    }
    setIsEmu(isEmulatorSerial(props.serial));
    let alive = true;
    void api.deviceKind(props.serial).then((kind) => {
      if (alive) setIsEmu(kind.isEmulator);
    }).catch(() => { /* keep prefix */ });
    return () => {
      alive = false;
    };
  }, [props.serial]);

  const record = (label: string, actionLabel: string) => {
    setHistory((prev) =>
      [{ at: new Date().toLocaleTimeString(localeTag()), label, action: actionLabel }, ...prev].slice(0, 40)
    );
  };

  const recall = (index: number) => {
    const entry = history[index];
    if (!entry) return;
    setAction(entry.action.startsWith('am start -a ') ? entry.action.slice(12) : entry.action);
  };

  const run = async (label: string, call: () => Promise<string>, actionLabel = label) => {
    setBusy(label);
    try {
      const out = await call();
      setOutput(out);
      record(label, actionLabel);
      props.onAction(t('{label} (Intents)', { label }));
      props.notify('info', t('{label} sent', { label }));
    } catch (error) {
      setOutput(String(error));
      props.notify('error', t('{label}: {error}', { label, error: String(error) }));
    } finally {
      setBusy('');
    }
  };

  const localizedExtras = (preset: IntentPreset): IntentExtra[] | undefined =>
    preset.extras?.map((item) => ({
      ...item,
      value: item.key === 'sms_body' ? t(item.value) : item.value
    }));

  const applyPreset = (preset: IntentPreset) => {
    if (preset.special === 'call') return;
    setAction(preset.action);
    setData(preset.data ?? '');
    setMime(preset.mime ?? '');
    setComponent(preset.component ?? '');
    const nextExtras = localizedExtras(preset);
    setExtras(nextExtras ?? []);
    setFlags(preset.flags ? [...preset.flags] : []);
  };

  const firePreset = (preset: IntentPreset) => {
    applyPreset(preset);
    if (preset.special === 'call') {
      if (isEmu === false) {
        void run('DIAL', () => dialNumber(props.serial, number));
      } else {
        void run(t('incoming call'), () => incomingCall(props.serial, number));
      }
      return;
    }
    record('am start', `am start -a ${preset.action}`);
    void run(
      `am start -a ${preset.action}`,
      () =>
        api.intentSend(props.serial, preset.action, {
          data: preset.data,
          mime: preset.mime,
          component: preset.component,
          extras: localizedExtras(preset),
          flags: preset.flags
        })
    );
  };

  const sendCustom = () =>
    run(
      `am start -a ${action}`,
      () =>
        api.intentSend(props.serial, action, {
          data: data || undefined,
          mime: mime || undefined,
          component: component || undefined,
          extras: extras.filter((item) => item.key.trim()).map((item) => ({ key: item.key, value: item.value, type: item.type })),
          flags
        })
    );

  const verify = () =>
    run('dumpsys activity', async () => {
      const raw = await api.shell(props.serial, 'dumpsys activity activities');
      const interesting = raw
        .split('\n')
        .filter((line) => /mResumedActivity|ResumedActivity|Run #|realActivity/.test(line))
        .slice(0, 12);
      return interesting.length > 0 ? interesting.join('\n') : raw.split('\n').slice(0, 20).join('\n');
    });

  const toggleFlag = (value: string) =>
    setFlags((prev) => (prev.includes(value) ? prev.filter((item) => item !== value) : [...prev, value]));

  /* Keep the cards from clipping their last row inside a height-capped panel. */
  const visiblePresets = useMemo(() => {
    const needle = filter.trim().toLowerCase();
    if (!needle) return INTENT_PRESETS;
    return INTENT_PRESETS.filter((item) => `${t(item.label)} ${t(item.desc)} ${item.action}`.toLowerCase().includes(needle));
  }, [filter, t]);

  return (
    <div className="vw-intents">
      <div className="vw-grid two fill">
        <Panel
          title={t('Presets')}
          icon={<Send size={15} />}
          actions={
            <span className="vw-input-icon vw-input-icon-sm">
              <Search size={12} aria-hidden="true" />
              <input
                aria-label={t('Filter presets')}
                placeholder={t('Filter')}
                value={filter}
                onChange={(event) => setFilter(event.target.value)}
              />
            </span>
          }
        >
          <div className="vw-scroll vw-presets-scroll">
            {visiblePresets.length === 0 ? (
              <Empty text={t('No preset matches the filter.')} />
            ) : (
              <ul className="vw-presets">
                {visiblePresets.map((item) => (
                  <li key={item.id}>
                    <button
                      type="button"
                      className={item.id === lastPreset ? 'vw-preset on' : 'vw-preset'}
                      data-tip={t(item.hint)}
                      disabled={!!busy || !props.serial}
                      onClick={() => {
                        setLastPreset(item.id);
                        firePreset(item);
                      }}
                    >
                      <span className="vw-preset-icon" aria-hidden="true">{item.icon}</span>
                      <span className="vw-preset-text">
                        <b>{t(item.label)}</b>
                        <small className="mono">{item.action ? item.action.replace('android.', '') : t('emulator call')}</small>
                      </span>
                      <Send size={13} className="vw-preset-go" aria-hidden="true" />
                    </button>
                  </li>
                ))}
              </ul>
            )}
          </div>
        </Panel>

        <Panel title={t('Custom intent')} icon={<Terminal size={15} />}>
          <div className="vw-scroll">
            <Field label={t('Action')} className={action.trim() ? undefined : 'has-error'}>
              <input value={action} onChange={(event) => setAction(event.target.value)} placeholder="android.intent.action.VIEW" />
            </Field>
            <div className="vw-grid two tight">
              <Field label={t('Data URI')}>
                <input value={data} onChange={(event) => setData(event.target.value)} placeholder={t('tel:+1555... or https://...')} />
              </Field>
              <Field label={t('MIME type')}>
                <input value={mime} onChange={(event) => setMime(event.target.value)} placeholder="image/png" />
              </Field>
            </div>
            <Field
              label={t('Component (-n)')}
              className={component.trim() && !component.includes('/') ? 'has-error' : undefined}
            >
              <input value={component} onChange={(event) => setComponent(event.target.value)} placeholder="com.pkg/.Activity" />
            </Field>
            {component.trim() && !component.includes('/') ? (
              <p className="vw-note danger">{t('Component needs a package and an activity, separated by a slash.')}</p>
            ) : null}

            <h3 className="vw-subhead">{t('Extras')}</h3>
            {extras.length === 0 ? <p className="vw-note">{t('No extras yet.')}</p> : null}
            {extras.map((item, index) => (
              <Toolbar key={`extra-${index}`} className="vw-extra-row" ariaLabel={t('Extra {n}', { n: index + 1 })}>
                <Field label={t('key')} className="vw-extra-key">
                  <input
                    value={item.key}
                    placeholder="key"
                    onChange={(event) => setExtras((prev) => prev.map((row, i) => (i === index ? { ...row, key: event.target.value } : row)))}
                  />
                </Field>
                <Field label={t('value')} className="vw-extra-value">
                  <input
                    value={item.value}
                    placeholder="value"
                    onChange={(event) => setExtras((prev) => prev.map((row, i) => (i === index ? { ...row, value: event.target.value } : row)))}
                  />
                </Field>
                <Field label={t('type')} className="vw-extra-type">
                  <Select
                    ariaLabel={t('type')}
                    value={item.type}
                    onChange={(value) => setExtras((prev) => prev.map((row, i) => (i === index ? { ...row, type: value } : row)))}
                    options={INTENT_TYPES.map((type) => ({ value: type, label: type }))}
                  />
                </Field>
                <button
                  type="button"
                  className="emu-btn ghost danger icon-only vw-extra-remove"
                  aria-label={t('Remove extra')}
                  data-tip={t('Remove extra')}
                  onClick={() => setExtras((prev) => prev.filter((_, i) => i !== index))}
                >
                  <Trash2 size={13} />
                </button>
              </Toolbar>
            ))}
            <button type="button" className="emu-btn" onClick={() => setExtras((prev) => [...prev, { key: '', value: '', type: 'string' }])}>
              <Plus size={13} /> {t('Add extra')}
            </button>

            <h3 className="vw-subhead">{t('Flags (-f)')}</h3>
            <div className="vw-chips flags">
              {INTENT_FLAGS.map((item) => (
                <button
                  key={item.value}
                  type="button"
                  className={flags.includes(item.value) ? 'vw-chip mono on' : 'vw-chip mono'}
                  aria-pressed={flags.includes(item.value)}
                  onClick={() => toggleFlag(item.value)}
                >
                  {flags.includes(item.value) ? <Check size={11} aria-hidden="true" /> : null}
                  {item.label}
                </button>
              ))}
            </div>
          </div>

          <Toolbar>
            <StatefulButton
              variant="primary"
              disabled={!!busy || !action.trim() || !props.serial}
              onAction={() => sendCustom()}
            >
              <Send size={13} /> {t('Send intent')}
            </StatefulButton>
            <button type="button" className="emu-btn ghost" disabled={!!busy || !props.serial} onClick={() => void verify()}>
              <Info size={13} /> {t('Verify (dumpsys activity)')}
            </button>
          </Toolbar>
        </Panel>
      </div>

      <div className="vw-intents-tools">
        <Panel title={t('Phone')} icon={<Phone size={15} />} className="vd-shrink">
          <Toolbar ariaLabel={t('Phone controls')}>
            <Field label={t('Number')} className="vw-grow-field">
              <input value={number} onChange={(event) => setNumber(event.target.value)} inputMode="tel" />
            </Field>
            <Field label={t('SMS message')} className="vw-grow-field">
              <input value={message} onChange={(event) => setMessage(event.target.value)} />
            </Field>
            <button type="button" className="emu-btn" disabled={!!busy || !props.serial} onClick={() => void run('sendSMS', () => sendSms(props.serial, number, message))}>
              <MessageSquare size={13} /> {t('Send SMS')}
            </button>
            {isEmu === false || isEmu === null ? (
              <>
                <button type="button" className="emu-btn" disabled={!!busy || !props.serial} onClick={() => void run('DIAL', () => dialNumber(props.serial, number))}>
                  <Phone size={13} /> {t('Dial')}
                </button>
                <button type="button" className="emu-btn ghost" disabled={!!busy || !props.serial} onClick={() => void run('CALL', () => placeCall(props.serial, number))}>
                  <Phone size={13} /> {t('Call (real)')}
                </button>
              </>
            ) : (
              <button type="button" className="emu-btn" disabled={!!busy || !props.serial} onClick={() => void run(t('incoming call'), () => incomingCall(props.serial, number))}>
                <Bell size={13} /> {t('Incoming call')}
              </button>
            )}
          </Toolbar>
        </Panel>

        <Panel
          title={t('History')}
          icon={<ListRestart size={15} />}
          className="vd-shrink"
          actions={
            history.length > 0 ? (
              <ConfirmAction size="sm" icon={<Trash2 size={12} />} confirmLabel={t('Confirm?')} tip={t('Clear history')} onConfirm={() => setHistory([])} />
            ) : null
          }
        >
          {history.length === 0 ? (
            <p className="vw-note">{t('No intents sent yet.')}</p>
          ) : (
            <ul className="vw-list compact vw-history">
              {history.map((entry, index) => (
                <li key={`${entry.at}-${index}`}>
                  <button type="button" className="vw-history-row" data-tip={t('Fill the form with this action')} onClick={() => recall(index)}>
                    <span className="mono vw-history-time">{entry.at}</span>
                    <span className="vw-history-label">{entry.label}</span>
                  </button>
                </li>
              ))}
            </ul>
          )}
        </Panel>

        <Panel
          title={t('adb output')}
          icon={<ScrollText size={15} />}
          className="vd-shrink"
          actions={busy ? <Pill tone="warn">{busy}</Pill> : output ? <CopyButton size="sm" value={output} tip={t('Copy output')} /> : null}
        >
          {output ? (
            <pre className="mono vw-out capped" role="log">
              {output}
            </pre>
          ) : (
            <p className="vw-note">{t('No output yet.')}</p>
          )}
        </Panel>
      </div>
    </div>
  );
}
