/* Device tabs: Files & data, Network, Snapshots, and Controls. Every value shown
   here is read from the device through adb/emu at the moment the view renders;
   when a reading is impossible the view says so instead of filling the gap. */

import { Fragment, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { CSSProperties } from 'react';
import {
  Activity, ArrowLeft, Battery, Bell, Check, Crosshair, Download, Eraser,
  File, FileText, Folder, FolderOpen, Gauge, HardDrive, ListRestart, MapPin, MessageSquare,
  Monitor, Pencil, Phone, Play, Plus, RadioTower, RefreshCw, RotateCw, Save, ScrollText,
  Signal, SlidersHorizontal, Square, SquareStack, Terminal, Trash2, TriangleAlert, Upload,
  Wifi, Zap
} from 'lucide-react';
import { useDialogs } from '../components/dialog';
import {
  Bar, ConfirmAction, CopyButton, Empty, Field, Kv, Panel, Pill, Range, Select,
  StatefulButton, Toolbar, bytes, text
} from '../components/kit';
import { api } from '../lib/api';
import '../styles/device.css';
import {
  HARDWARE_BUTTONS, LOCATION_PRESETS, NETWORK_TYPES, dialNumber, geoFix, incomingCall,
  isEmulatorSerial, keyevent, placeCall, resetBattery, rotateDevice, sendSms, setAirplaneMode,
  setBatteryHealth, setBatteryLevel, setBatterySaver, setBluetooth, setCellular as applyCellular,
  setCharging, setDarkTheme, setDemoMode, setFontScale, setLocale, setMobileData,
  setNetworkType, setOverheat, setShowTouches, setSignal, setStatusBarDemo, setTimezone,
  setWifi, takePicture
} from '../lib/devstate';
import { localeTag, t, useT } from '../lib/i18n';
import type {
  BatteryState, CellularState, ConnectivityState, DisplayState, FsEntry, FsStorage,
  ProxyCaResult, ProxyRequest, ProxyRequestSummary, ProxyStatus, SensorState, ViewProps
} from '../lib/types';

/* ------------------------------------------------------------- utilities */

type Busy = string;

function basename(path: string): string {
  const parts = path.split(/[\\/]/);
  return parts[parts.length - 1] || path;
}

function httpClass(status: number | null | undefined): 'ok' | 'redirect' | 'warn' | 'danger' | '' {
  if (!status) return '';
  if (status < 200) return '';
  if (status < 300) return 'ok';
  if (status < 400) return 'redirect';
  if (status < 500) return 'warn';
  return 'danger';
}

/** Path part of a URL for readable table cells (host is shown separately). */
function urlPath(url: string): string {
  const match = url.match(/^[a-z]+:\/\/[^/]+(\/.*)?$/i);
  return match ? match[1] || '/' : url;
}

function parentOf(path: string): string {
  const trimmed = path.replace(/\/+$/, '');
  const parts = trimmed.split('/');
  parts.pop();
  return parts.join('/') || '/';
}

/** Pure-CSS middle truncation keeping 100% of the full string in the DOM. */
function MiddleTruncate(props: { value: string; tailChars?: number }) {
  const tail = props.tailChars ?? 10;
  if (props.value.length <= tail + 14) {
    return (
      <span style={{ overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap', minWidth: 0 }}>
        {props.value}
      </span>
    );
  }
  const cut = props.value.length - tail;
  return (
    <span style={{ display: 'inline-flex', minWidth: 0, maxWidth: '100%' }}>
      <span style={{ overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap', minWidth: 0 }}>
        {props.value.slice(0, cut)}
      </span>
      <span style={{ flexShrink: 0, whiteSpace: 'nowrap' }}>{props.value.slice(cut)}</span>
    </span>
  );
}

/* ---------------------------------------------------------- Files & data */

export type FilesProps = ViewProps & { onAction: (text: string) => void };

export function FilesView(props: FilesProps) {
  const t = useT();
  const dialogs = useDialogs();
  const [cwd, setCwd] = useState('/sdcard');
  const [pathInput, setPathInput] = useState('/sdcard');
  const [entries, setEntries] = useState<FsEntry[]>([]);
  const [storage, setStorage] = useState<FsStorage | null>(null);
  const [local, setLocal] = useState('');
  const [remoteName, setRemoteName] = useState('');
  const [pathEditing, setPathEditing] = useState(false);
  const [busy, setBusy] = useState<Busy>('');
  const [output, setOutput] = useState('');
  const [error, setError] = useState('');
  const [lastPulled, setLastPulled] = useState('');

  const serial = props.serial;

  /** Backend answers `...Arquivo local: <path>\nSHA-256...`; keep the path so
   *  the UI can reveal it instead of leaving the user guessing where it went. */
  const extractLocalPath = (out: string): string => {
    const match = out.match(/(?:Arquivo local|Local file):\s*(.+)/i);
    return (match?.[1] ?? '').split('\n')[0].trim();
  };

  const load = useCallback(
    async (path: string) => {
      if (!serial) return;
      setError('');
      try {
        const list = await api.fsList(serial, path);
        setEntries(list);
        setCwd(path);
        setPathInput(path);
      } catch (issue) {
        setError(String(issue));
        setEntries([]);
      }
      try {
        setStorage(await api.fsStorage(serial));
      } catch {
        setStorage(null);
      }
    },
    [serial]
  );

  useEffect(() => {
    void load('/sdcard');
  }, [load]);

  const run = async (label: string, call: () => Promise<string>) => {
    setBusy(label);
    setError('');
    try {
      const out = await call();
      setOutput(out);
      const pulled = extractLocalPath(out);
      if (pulled) {
        setLastPulled(pulled);
        props.notify('info', t('File saved to {path}', { path: pulled }));
      }
      props.onAction(`${label} (Files & data)`);
      await load(cwd);
    } catch (issue) {
      setError(String(issue));
    } finally {
      setBusy('');
    }
  };

  const pullAs = async (remotePath: string) => {
    const base = remotePath.split('/').filter(Boolean).pop() || 'file';
    const chosen = await api.pickSavePath(base).catch((issue) => {
      setError(String(issue));
      return null;
    });
    if (!chosen) return;
    await run('pull', () => api.fsPull(serial, remotePath, chosen));
  };

  const dirs = entries.filter((item) => item.dir).length;
  const files = entries.length - dirs;
  const used = storage ? storage.usedBytes : 0;
  const total = storage ? storage.totalBytes : 0;

  const crumbs = useMemo(() => {
    const clean = cwd.replace(/\/+$/, '');
    const parts = clean.split('/').filter(Boolean);
    const list: { label: string; path: string }[] = [{ label: '/', path: '/' }];
    let prefix = '';
    for (const part of parts) {
      prefix += `/${part}`;
      list.push({ label: part, path: prefix });
    }
    return list;
  }, [cwd]);

  return (
    <div className="vd-files">
      {storage ? (
        <div className="vd-storage">
          <span>
            <b>{bytes(used)}</b> / {bytes(total)}
          </span>
          <Bar percent={total > 0 ? (used / total) * 100 : 0} tone={total > 0 && used / total > 0.9 ? 'warn' : 'ok'} />
          <span>
            {bytes(storage.sdcardFreeBytes)} {t('free')}
          </span>
          <span className={total > 0 && used / total > 0.9 ? 'vw-status warn' : 'vw-status'}>
            {total > 0 ? `${Math.round((used / total) * 100)}%` : '-'}
          </span>
          <span>
            <b>{dirs}</b> {t('folders')}
          </span>
          <span>
            <b>{files}</b> {t('files')}
          </span>
          {storage.note ? <span className="vd-storage-note">{storage.note}</span> : null}
        </div>
      ) : null}

      <Panel
        title={t('Files & data')}
        icon={<HardDrive size={15} />}
        className="vd-panel vd-grow"
        actions={
          <>
            <button
              type="button"
              className="emu-btn ghost"
              disabled={!serial}
              onClick={async () => {
                const folderName = await dialogs.prompt(t('New folder in'), cwd);
                if (folderName?.trim()) void run('mkdir', () => api.fsMkdir(serial, `${cwd.replace(/\/+$/, '')}/${folderName.trim()}`));
              }}
            >
              <Plus size={13} /> {t('New folder')}
            </button>
            <button type="button" className="emu-btn ghost" onClick={() => void load(cwd)}>
              <RefreshCw size={13} /> {t('Reload')}
            </button>
          </>
        }
      >
        <Toolbar>
          <button
            type="button"
            className="emu-btn ghost vd-icon"
            aria-label={t('Up')}
            data-tip={t('Up')}
            disabled={cwd === '/'}
            onClick={() => void load(parentOf(cwd))}
          >
            <ArrowLeft size={13} />
          </button>
          {pathEditing ? (
            <input
              className="vd-path-input mono"
              autoFocus
              value={pathInput}
              onChange={(event) => setPathInput(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === 'Enter') {
                  setPathEditing(false);
                  void load(pathInput);
                }
                if (event.key === 'Escape') {
                  setPathInput(cwd);
                  setPathEditing(false);
                }
              }}
              onBlur={() => {
                setPathInput(cwd);
                setPathEditing(false);
              }}
            />
          ) : (
            <nav
              className="vd-crumbs"
              aria-label={t('Path')}
              data-tip={t('Click the bar to type a path')}
              onClick={(event) => {
                if (event.target === event.currentTarget) {
                  setPathInput(cwd);
                  setPathEditing(true);
                }
              }}
            >
              {crumbs.map((crumb, index) => {
                const current = index === crumbs.length - 1;
                return (
                  <Fragment key={crumb.path}>
                    {index > 1 ? <span className="vd-crumb-sep" aria-hidden="true">/</span> : null}
                    <button
                      type="button"
                      className={current ? 'vd-crumb on' : 'vd-crumb'}
                      aria-current={current ? 'page' : undefined}
                      data-tip={crumb.path}
                      onClick={() => void load(crumb.path)}
                    >
                      {crumb.label}
                    </button>
                  </Fragment>
                );
              })}
              <button
                type="button"
                className="emu-btn ghost vd-icon vd-crumb-edit"
                aria-label={t('Edit path')}
                data-tip={t('Type a path')}
                onClick={() => {
                  setPathInput(cwd);
                  setPathEditing(true);
                }}
              >
                <Pencil size={11} />
              </button>
            </nav>
          )}
        </Toolbar>

        {error ? <p className="vw-error">{error}</p> : null}

        {entries.length === 0 ? (
          <div className="dd-inset-frame">
            <Empty text={t('No entries read. Check the path or the device.')} />
          </div>
        ) : (
          <div className="vw-scroll">
            <table className="nice-table">
              <thead>
                <tr>
                  <th scope="col">{t('Name')}</th>
                  <th scope="col">{t('Type')}</th>
                  <th scope="col">{t('Size')}</th>
                  <th scope="col">{t('Mode')}</th>
                  <th scope="col">{t('Modified')}</th>
                  <th scope="col">{t('Actions')}</th>
                </tr>
              </thead>
              <tbody>
                {entries.map((item) => (
                  <tr
                    key={item.path}
                    style={{ contentVisibility: 'auto', containIntrinsicBlockSize: 'auto 2.5rem' } as CSSProperties}
                  >
                    <td style={{ maxWidth: 320 }}>
                      {item.dir ? (
                        <button
                          type="button"
                          className="vd-name"
                          data-tip={item.path}
                          style={{ maxWidth: '100%' }}
                          onClick={() => void load(item.path)}
                        >
                          <Folder size={13} aria-hidden="true" />
                          <MiddleTruncate value={item.name} />
                        </button>
                      ) : (
                        <span className="vd-file" data-tip={item.path} style={{ maxWidth: '100%' }}>
                          <File size={13} aria-hidden="true" />
                          <MiddleTruncate value={item.name} />
                        </span>
                      )}
                      {item.link ? <span className="mono"> → {item.link}</span> : null}
                    </td>
                    <td>{item.dir ? t('folder') : t('file')}</td>
                    <td className="mono vw-tabular">{item.dir ? '-' : bytes(item.size)}</td>
                    <td className="mono">{item.mode}</td>
                    <td className="mono vw-tabular">{item.modified}</td>
                    <td>
                      <Toolbar>
                        {!item.dir ? (
                          <>
                            <button
                              type="button"
                              className="emu-btn ghost"
                              disabled={!!busy}
                              onClick={() => void run('pull', () => api.fsPull(serial, item.path, ''))}
                            >
                              <Download size={12} /> {t('Pull')}
                            </button>
                            <button
                              type="button"
                              className="emu-btn ghost"
                              disabled={!!busy}
                              data-tip={t('Choose where on this PC to save')}
                              onClick={() => void pullAs(item.path)}
                            >
                              <Save size={12} /> {t('Save as…')}
                            </button>
                          </>
                        ) : null}
                        <span aria-label={t('Delete')}>
                          <ConfirmAction
                            size="sm"
                            icon={<Trash2 size={12} />}
                            confirmLabel={t('Confirm?')}
                            tip={t('Delete {name}', { name: item.name })}
                            disabled={!!busy}
                            onConfirm={() => run('delete', () => api.fsDelete(serial, item.path))}
                          />
                        </span>
                      </Toolbar>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </Panel>

      <div className="vw-grid two vd-shrink">
        <Panel title={t('Push')} icon={<Upload size={15} />}>
          <Field label={t('Local file')}>
            <div className="vd-push-src">
              <input value={local} onChange={(event) => setLocal(event.target.value)} placeholder="C:\path\file.bin" />
              <button
                type="button"
                className="emu-btn ghost"
                onClick={() =>
                  void api
                    .pickFile()
                    .then((path) => { if (path) setLocal(path); })
                    .catch((issue) => setError(String(issue)))
                }
              >
                <File size={13} /> {t('Browse…')}
              </button>
            </div>
          </Field>
          <Toolbar>
            <Field label={t('Name on device')} className="vw-grow-field">
              <input value={remoteName} onChange={(event) => setRemoteName(event.target.value)} placeholder={local ? basename(local) : t('same as local file name')} />
            </Field>
            <StatefulButton
              variant="primary"
              disabled={!!busy || !local.trim()}
              onAction={() =>
                run('push', () =>
                  api.fsPush(serial, local, remoteName.trim() ? `${cwd.replace(/\/+$/, '')}/${remoteName.trim()}` : `${cwd.replace(/\/+$/, '')}/`)
                )
              }
            >
              <Upload size={13} /> {t('Send')}
            </StatefulButton>
          </Toolbar>
          {lastPulled ? (
            <Toolbar>
              <span className="mono vw-row-flex" data-tip={lastPulled} style={{ minWidth: 0, maxWidth: '100%' }}>
                <MiddleTruncate value={t('Last file: {path}', { path: lastPulled })} tailChars={18} />
              </span>
              <button
                type="button"
                className="emu-btn ghost"
                onClick={() => void api.revealInFolder(lastPulled).catch((issue) => setError(String(issue)))}
              >
                <FolderOpen size={13} /> {t('Show in folder')}
              </button>
            </Toolbar>
          ) : null}
        </Panel>

        <Panel title={t('adb output')} icon={<ScrollText size={15} />}>
          {output ? (
            <pre className="mono vw-out capped">{output}</pre>
          ) : (
            <p className="vw-note">{t('No push or pull yet.')}</p>
          )}
        </Panel>
      </div>
    </div>
  );
}

/* --------------------------------------------------------------- Network */

export type NetworkProps = ViewProps & { onAction: (text: string) => void };

type NetSortKey = 'id' | 'method' | 'status' | 'url' | 'scheme' | 'duration';

export function NetworkView(props: NetworkProps) {
  const t = useT();
  const isActive = props.isActive !== false;
  const serial = props.serial;

  const [status, setStatus] = useState<ProxyStatus | null>(null);
  const [requests, setRequests] = useState<ProxyRequestSummary[]>([]);
  const [selected, setSelected] = useState<number | null>(null);
  const [detail, setDetail] = useState<ProxyRequest | null>(null);
  const [port, setPort] = useState(8888);
  const [query, setQuery] = useState('');
  const [sortKey, setSortKey] = useState<NetSortKey>('id');
  const [sortDir, setSortDir] = useState<'asc' | 'desc'>('desc');
  const [busy, setBusy] = useState<Busy>('');
  const [har, setHar] = useState('');
  const [ca, setCa] = useState<ProxyCaResult | null>(null);
  const [profile, setProfile] = useState('none');
  const [curl, setCurl] = useState('');
  const [error, setError] = useState('');

  const lastIdRef = useRef(0);
  const lastCapturedRef = useRef(0);
  const inFlightRef = useRef(false);

  const resetCaptureStore = useCallback(() => {
    lastIdRef.current = 0;
    lastCapturedRef.current = 0;
    setRequests([]);
    setSelected(null);
    setDetail(null);
    setCurl('');
  }, []);

  const refresh = useCallback(async () => {
    if (inFlightRef.current) return;
    inFlightRef.current = true;
    try {
      const next = await api.proxyStatus();
      setStatus(next);
      if (next.captured === 0) {
        if (lastCapturedRef.current !== 0 || lastIdRef.current !== 0) {
          resetCaptureStore();
        }
      } else {
        if (next.captured < lastCapturedRef.current) {
          lastIdRef.current = 0;
          setRequests([]);
        }
        lastCapturedRef.current = next.captured;
        if (next.running || lastIdRef.current === 0) {
          if (typeof api.proxyRequestsSummary === 'function') {
            try {
              const delta = await api.proxyRequestsSummary(lastIdRef.current, 300);
              if (delta.length > 0) {
                let maxId = lastIdRef.current;
                for (const item of delta) {
                  if (item.id > maxId) maxId = item.id;
                }
                lastIdRef.current = maxId;
                setRequests((current) => {
                  const merged = new Map<number, ProxyRequestSummary>();
                  for (const item of current) merged.set(item.id, item);
                  for (const item of delta) merged.set(item.id, item);
                  return Array.from(merged.values())
                    .sort((a, b) => b.id - a.id)
                    .slice(0, 500);
                });
              }
            } catch {
              const fallback = await api.proxyRequests(300);
              setRequests(fallback);
            }
          } else {
            const fallback = await api.proxyRequests(300);
            setRequests(fallback);
          }
        }
      }
      setError('');
    } catch (issue) {
      setError(String(issue));
    } finally {
      inFlightRef.current = false;
    }
  }, [resetCaptureStore]);

  /* Guarded setTimeout loop that pauses automatically when `props.isActive === false`. */
  useEffect(() => {
    if (!isActive) return;
    let cancelled = false;
    let timer = 0;
    const loop = async () => {
      await refresh();
      if (!cancelled) {
        timer = window.setTimeout(() => void loop(), 2500);
      }
    };
    void loop();
    return () => {
      cancelled = true;
      if (timer) window.clearTimeout(timer);
    };
  }, [isActive, refresh]);

  /* Fetch full headers/bodies + cURL on demand ONLY for the selected row! */
  useEffect(() => {
    setCurl('');
    if (selected === null) {
      setDetail(null);
      return;
    }
    let alive = true;
    const loadDetail = async () => {
      try {
        const fetched =
          typeof api.proxyRequestDetail === 'function'
            ? await api.proxyRequestDetail(selected)
            : (await api.proxyRequests(300)).find((item) => item.id === selected) ?? null;
        if (!alive) return;
        setDetail(fetched);
        if (fetched) {
          const curlCmd = await api.proxyCurl(fetched.id).catch(() => '');
          if (alive) setCurl(curlCmd);
        }
      } catch (issue) {
        if (alive) setError(String(issue));
      }
    };
    void loadDetail();
    return () => {
      alive = false;
    };
  }, [selected]);

  const act = async (label: string, call: () => Promise<unknown>) => {
    setBusy(label);
    setError('');
    try {
      await call();
      if (label === 'proxy clear') resetCaptureStore();
      props.onAction(`${label} (Network)`);
      await refresh();
    } catch (issue) {
      setError(String(issue));
    } finally {
      setBusy('');
    }
  };

  const collator = useMemo(
    () => new Intl.Collator(localeTag(), { numeric: true, sensitivity: 'base' }),
    [t]
  );

  const toggleSort = (col: NetSortKey) => {
    if (sortKey === col) {
      setSortDir((prev) => (prev === 'asc' ? 'desc' : 'asc'));
    } else {
      setSortKey(col);
      setSortDir(col === 'id' || col === 'duration' ? 'desc' : 'asc');
    }
  };

  const rows = useMemo(() => {
    const needle = query.trim().toLowerCase();
    const filtered = needle
      ? requests.filter((item) => `${item.method} ${item.url} ${item.host} ${item.status}`.toLowerCase().includes(needle))
      : requests;
    const mul = sortDir === 'asc' ? 1 : -1;
    return [...filtered].sort((a, b) => {
      let cmp = 0;
      switch (sortKey) {
        case 'id':
          cmp = a.id - b.id;
          break;
        case 'method':
          cmp = collator.compare(a.method, b.method);
          break;
        case 'status':
          cmp = (a.status || 0) - (b.status || 0);
          break;
        case 'url':
          cmp = collator.compare(a.url, b.url);
          break;
        case 'scheme':
          cmp = collator.compare(a.https ? 'https' : 'http', b.https ? 'https' : 'http');
          break;
        case 'duration':
          cmp = (a.durationMs || 0) - (b.durationMs || 0);
          break;
      }
      return cmp !== 0 ? cmp * mul : (b.id - a.id);
    });
  }, [requests, query, sortKey, sortDir, collator]);

  const sortArrow = (col: NetSortKey) => (sortKey === col ? (sortDir === 'asc' ? ' ↑' : ' ↓') : '');
  const ariaSort = (col: NetSortKey): 'ascending' | 'descending' | 'none' =>
    sortKey === col ? (sortDir === 'asc' ? 'ascending' : 'descending') : 'none';

  return (
    <div className="vd-network">
      <Panel
        title={t('Network inspector')}
        icon={<RadioTower size={15} />}
        className="vd-shrink"
        actions={
          <>
            <StatefulButton
              size="sm"
              disabled={!!busy || !serial}
              onAction={() => act(t('Installing CA…'), async () => setCa(await api.proxyInstallCa(serial)))}
            >
              <Check size={13} /> {t('Install CA on device')}
            </StatefulButton>
            <span className="vw-toolbar-sep" aria-hidden="true" />
            <span className={status?.running ? 'vw-status live' : 'vw-status'}>
              {status?.running ? t('proxy running') : t('proxy stopped')}
            </span>
            {busy ? <span className="vw-status warn">{busy}</span> : null}
          </>
        }
      >
        <div className="vd-net-bar" role="toolbar" aria-label={t('Proxy controls')}>
          <div className="vd-net-group">
            <Field label={t('Port')} className="vd-net-port">
              <input
                value={port}
                disabled={!!status?.running}
                onChange={(event) => setPort(Number(event.target.value) || 8888)}
                inputMode="numeric"
              />
            </Field>
            {status?.running ? (
              <button
                type="button"
                className="emu-btn danger"
                disabled={!!busy}
                onClick={() => void act('proxy stop', () => api.proxyStop())}
              >
                <Square size={13} /> {t('Stop')}
              </button>
            ) : (
              <button
                type="button"
                className="emu-btn primary"
                disabled={!!busy}
                onClick={() => void act('proxy start', () => api.proxyStart(port))}
              >
                <Play size={13} /> {t('Start')}
              </button>
            )}
          </div>

          <span className="vd-net-sep" aria-hidden="true" />

          <div className="vd-net-group vd-net-device" aria-label={t('Device and throttling')}>
            <Field label={t('Device proxy')} className="vd-net-select">
              <Select
                ariaLabel={t('Device proxy')}
                value=""
                disabled={!serial}
                onChange={(value) => {
                  if (!value) return;
                  void act('device proxy', () => api.shell(serial, `settings put global http_proxy ${value}`));
                }}
                options={[
                  { value: '', label: t('choose…') },
                  { value: `10.0.2.2:${status?.port ?? port}`, label: t('emulator → {addr}', { addr: `10.0.2.2:${status?.port ?? port}` }) },
                  { value: `127.0.0.1:${status?.port ?? port}`, label: `127.0.0.1:${status?.port ?? port}` },
                  { value: ':0', label: t('remove proxy') }
                ]}
              />
            </Field>
            <Field label={t('Throttling')} className="vd-net-select">
              <Select
                ariaLabel={t('Throttling')}
                value={profile}
                onChange={(value) => setProfile(value)}
                options={[
                  { value: 'none', label: 'none' },
                  { value: 'gsm', label: 'gsm' },
                  { value: 'edge', label: 'edge' },
                  { value: 'hsdpa', label: 'hsdpa' },
                  { value: 'lte', label: 'lte' },
                  { value: 'full', label: 'full' }
                ]}
              />
            </Field>
            <button
              type="button"
              className="emu-btn"
              disabled={!!busy || !serial}
              onClick={() => void act(`throttle ${profile}`, () => api.netThrottle(serial, profile))}
            >
              <Gauge size={13} /> {t('Apply profile')}
            </button>
          </div>
        </div>

        {error ? <p className="vw-error">{error}</p> : null}
        {har ? (
          <p className="vw-note mono">
            {t('HAR')} <span className="vw-out-inline">{har}</span>
          </p>
        ) : null}
        {ca ? (
          <div className={ca.ok ? 'vw-ca-note' : 'vw-ca-note error'}>
            <span>
              <b>{ca.detail}</b>
              <span className="mono vw-out-inline">{ca.caPath}</span>
              <span className="mono vw-out-inline">SHA-256 {ca.fingerprint}</span>
              {ca.action ? <span>{ca.action}</span> : null}
            </span>
            <CopyButton size="sm" value={`${ca.detail}\n${ca.caPath}\nSHA-256 ${ca.fingerprint}${ca.action ? `\n${ca.action}` : ''}`} tip={t('Copy CA details')} />
          </div>
        ) : null}
        {status?.caPath ? (
          <div className="vd-net-ca-bar">
            <span className="vd-net-ca-label">{t('Local CA')}</span>
            <span className="mono vd-net-ca-path" data-tip={status.caPath}>{status.caPath}</span>
            {status.caInstalledSerial ? (
              <span className="vd-net-ca-badge">{t('installed on')} {status.caInstalledSerial}</span>
            ) : null}
            <CopyButton size="sm" value={status.caPath} tip={t('Copy path')} />
          </div>
        ) : null}
      </Panel>

      <div className="vw-grid two vd-fill vd-grow">
        <Panel
          title={t('Requests')}
          icon={<ListRestart size={15} />}
          className="vd-panel"
          actions={
            <>
              <button
                type="button"
                className="emu-btn ghost sm"
                disabled={!!busy || requests.length === 0}
                onClick={() => void act('proxy clear', () => api.proxyClear())}
              >
                <Eraser size={12} /> {t('Clear')}
              </button>
              <StatefulButton
                variant="ghost"
                size="sm"
                disabled={!!busy || requests.length === 0}
                onAction={() =>
                  act('export HAR', async () => {
                    const path = await api.proxyExportHar('');
                    setHar(path);
                    return path;
                  })
                }
              >
                <Download size={12} /> {t('Export HAR')}
              </StatefulButton>
              <span className="vw-toolbar-sep" aria-hidden="true" />
              <span className="vw-inline-counts">
                <span className="vw-inline-count"><b>{rows.length}</b> {t('captured')}</span>
                <span className="vw-inline-count"><b>{requests.filter((item) => item.https).length}</b> {t('TLS')}</span>
                {requests.some((item) => item.tlsError) ? (
                  <span className="vw-inline-count danger"><b>{requests.filter((item) => item.tlsError).length}</b> {t('TLS errors')}</span>
                ) : null}
              </span>
            </>
          }
        >
          <div className="vd-net-filter">
            <input
              aria-label={t('Filter')}
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              placeholder={t('url, method or status')}
            />
          </div>
          {rows.length === 0 ? (
            <div className="dd-inset-frame">
              <Empty
                text={
                  status?.running
                    ? t('No requests captured yet. Point the device proxy at this host.')
                    : t('Start the proxy to begin capturing.')
                }
              />
            </div>
          ) : (
            <div className="vw-table-wrap">
              <table className="nice-table vw-table">
                <thead>
                  <tr>
                    <th scope="col" aria-sort={ariaSort('method')}>
                      <button type="button" className="vw-sort" onClick={() => toggleSort('method')}>
                        {t('Method')}{sortArrow('method')}
                      </button>
                    </th>
                    <th scope="col" aria-sort={ariaSort('status')}>
                      <button type="button" className="vw-sort" onClick={() => toggleSort('status')}>
                        {t('Status')}{sortArrow('status')}
                      </button>
                    </th>
                    <th scope="col" aria-sort={ariaSort('url')}>
                      <button type="button" className="vw-sort" onClick={() => toggleSort('url')}>
                        {t('URL')}{sortArrow('url')}
                      </button>
                    </th>
                    <th scope="col" aria-sort={ariaSort('scheme')}>
                      <button type="button" className="vw-sort" onClick={() => toggleSort('scheme')}>
                        {t('Scheme')}{sortArrow('scheme')}
                      </button>
                    </th>
                    <th scope="col" aria-sort={ariaSort('duration')}>
                      <button type="button" className="vw-sort" onClick={() => toggleSort('duration')}>
                        {t('Time')}{sortArrow('duration')}
                      </button>
                    </th>
                  </tr>
                </thead>
                <tbody>
                  {rows.map((item, index) => {
                    const isSelected = item.id === selected;
                    const statusClass = httpClass(item.status);
                    return (
                      <tr
                        key={item.id}
                        aria-selected={isSelected}
                        className={isSelected ? 'active' : undefined}
                        style={{
                          cursor: 'pointer',
                          contentVisibility: 'auto',
                          containIntrinsicBlockSize: 'auto 2.5rem'
                        } as CSSProperties}
                        onClick={() => setSelected(item.id)}
                        onKeyDown={(event) => {
                          if (event.key === 'Enter' || event.key === ' ') {
                            event.preventDefault();
                            setSelected(item.id);
                          } else if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
                            const next = event.key === 'ArrowDown' ? index + 1 : index - 1;
                            if (next < 0 || next >= rows.length) return;
                            event.preventDefault();
                            setSelected(rows[next].id);
                            const cell = event.currentTarget.parentElement?.children[next] as HTMLElement | undefined;
                            cell?.focus();
                          }
                        }}
                        ref={(node) => {
                          if (node) {
                            node.tabIndex = isSelected || (selected === null && index === 0) ? 0 : -1;
                          }
                        }}
                      >
                        <td>
                          <span className={`vw-method ${item.method.toLowerCase()}`}>{item.method}</span>
                        </td>
                        <td>
                          <span className={`vw-http ${statusClass}`}>{item.status || '-'}</span>
                        </td>
                        <td className="vw-url-cell">
                          <b className="vw-url-host" data-tip={item.url}>
                            {item.host}
                          </b>
                          <small className="mono vw-url-path" data-tip={item.url}>
                            {urlPath(item.url)}
                          </small>
                        </td>
                        <td>
                          <span className="vw-scheme">
                            {item.https ? <span className="vw-scheme-tls">TLS</span> : <span className="vw-scheme-http">http</span>}
                            {item.tlsError ? <span className="vw-scheme-error">{t('TLS error')}</span> : null}
                          </span>
                        </td>
                        <td className="mono vw-tabular vw-num">
                          {item.durationMs} ms
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          )}
        </Panel>

        <Panel
          title={t('Detail')}
          icon={<FileText size={15} />}
          className="vd-panel"
          actions={
            <>
              {detail && curl ? (
                <CopyButton
                  size="sm"
                  value={curl}
                  label={t('Copy as cURL')}
                  copiedLabel={t('Copied!')}
                  tip={t('Copy as cURL')}
                />
              ) : (
                <button type="button" className="emu-btn ghost" disabled>
                  {t('Copy as cURL')}
                </button>
              )}
              <Pill tone="accent">{detail ? `#${detail.id}` : '-'}</Pill>
            </>
          }
        >
          <div className="vd-body vw-scroll">
            {!detail ? (
              <Empty text={t('Select a request')} />
            ) : (
              <>
                <Kv
                  rows={[
                    [t('Method'), detail.method],
                    [t('URL'), <span className="mono">{detail.url}</span>],
                    [t('Status'), `${detail.status} ${detail.statusText}`],
                    [t('Host'), detail.host],
                    [t('Scheme'), detail.scheme],
                    [t('Duration'), `${detail.durationMs} ms`],
                    [t('Bytes'), `${bytes(detail.requestBytes)} → ${bytes(detail.responseBytes)}`],
                    [t('Started'), detail.startedAt]
                  ]}
                />
                {detail.tlsError ? <p className="vw-error">TLS: {detail.tlsError}</p> : null}
                <h3 className="vw-subhead">{t('Request headers')}</h3>
                <table className="nice-table">
                  <tbody>
                    {detail.requestHeaders.map(([key, value], index) => (
                      <tr key={`rq-${key}-${index}`}>
                        <td className="mono">{key}</td>
                        <td className="mono">{value}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
                <h3 className="vw-subhead">{t('Response headers')}</h3>
                <table className="nice-table">
                  <tbody>
                    {detail.responseHeaders.map(([key, value], index) => (
                      <tr key={`rs-${key}-${index}`}>
                        <td className="mono">{key}</td>
                        <td className="mono">{value}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
                <h3 className="vw-subhead">{t('Request body')}</h3>
                {detail.requestBody ? <pre className="mono vw-out">{detail.requestBody}</pre> : <Empty text={t('No request body.')} />}
                <h3 className="vw-subhead">{t('Response body')}</h3>
                {detail.responseBody ? <pre className="mono vw-out">{detail.responseBody}</pre> : <Empty text={t('No response body.')} />}
                {curl ? (
                  <>
                    <h3 className="vw-subhead">cURL</h3>
                    <pre className="mono vw-out">{curl}</pre>
                  </>
                ) : null}
              </>
            )}
          </div>
        </Panel>
      </div>
    </div>
  );
}

/* ------------------------------------------------------------- Snapshots */

export type SnapshotsProps = ViewProps & { onAction: (text: string) => void };

export function SnapshotsView(props: SnapshotsProps) {
  const t = useT();
  const [names, setNames] = useState<string[]>([]);
  const [name, setName] = useState('');
  const [busy, setBusy] = useState<Busy>('');
  const [output, setOutput] = useState('');
  const [error, setError] = useState('');
  const [loading, setLoading] = useState(false);

  const serial = props.serial;
  const emulator = isEmulatorSerial(serial);

  const load = useCallback(async () => {
    if (!serial) return;
    setLoading(true);
    try {
      setNames(await api.snapshotList(serial));
      setError('');
    } catch (issue) {
      setError(String(issue));
      setNames([]);
    } finally {
      setLoading(false);
    }
  }, [serial]);

  useEffect(() => {
    void load();
  }, [load]);

  const run = async (label: string, call: () => Promise<string>) => {
    setBusy(label);
    setError('');
    try {
      const out = await call();
      setOutput(out);
      props.onAction(`${label} (Snapshots)`);
      await load();
    } catch (issue) {
      setError(String(issue));
      throw issue;
    } finally {
      setBusy('');
    }
  };

  return (
    <div className="vd-snapshots">
      <Panel
        title={t('Snapshots')}
        icon={<SquareStack size={15} />}
        className="vd-panel vd-grow"
        actions={
          <span className="vw-inline-count">
            <b>{names.length}</b> {t('saved')}
          </span>
        }
      >
        <div className="vd-form-row">
          <input
            aria-label={t('Snapshot name')}
            value={name}
            onChange={(event) => setName(event.target.value)}
            placeholder={t('Snapshot name (e.g. before-the-test)')}
            onKeyDown={(event) => {
              if (event.key === 'Enter' && !busy && name.trim()) {
                void run('snapshot save', () => api.snapshotSave(serial, name.trim()));
              }
            }}
          />
          <StatefulButton
            variant="primary"
            disabled={!!busy || !name.trim()}
            onAction={() => run('snapshot save', () => api.snapshotSave(serial, name.trim()))}
          >
            <Plus size={13} /> {t('Save')}
          </StatefulButton>
          <button type="button" className="emu-btn ghost" onClick={() => void load()}>
            <RefreshCw size={13} /> {t('Reload')}
          </button>
        </div>

        {error ? <p className="vw-error">{error}</p> : null}

        {loading && names.length === 0 ? (
          <div className="vw-skel" aria-busy="true" aria-label={t('Loading snapshots')}>
            {Array.from({ length: 4 }, (_, index) => (
              <span key={index} className="vw-skel-row" />
            ))}
          </div>
        ) : names.length === 0 ? (
          <div className="dd-inset-frame">
            <Empty
              text={
                emulator
                  ? t('This emulator has no snapshots yet.')
                  : t('Physical devices have no emulator console. Use a screenshot instead.')
              }
            />
          </div>
        ) : (
          <div className="vw-scroll">
            <ul className="vw-list">
              {names.map((item) => (
                <li key={item} className="vw-row">
                  <span className="mono vw-row-flex vw-ellipsis" data-tip={item}>{item}</span>
                  <StatefulButton
                    variant="ghost"
                    size="sm"
                    disabled={!!busy}
                    onAction={() => run('snapshot load', () => api.snapshotLoad(serial, item))}
                  >
                    <Play size={12} /> {t('Load')}
                  </StatefulButton>
                  <ConfirmAction
                    size="sm"
                    icon={<Trash2 size={12} />}
                    label={t('Delete')}
                    confirmLabel={t('Confirm?')}
                    disabled={!!busy}
                    onConfirm={() => run('snapshot delete', () => api.snapshotDelete(serial, item))}
                  />
                </li>
              ))}
            </ul>
          </div>
        )}
      </Panel>

      <Panel title={t('Emulator output')} icon={<Terminal size={15} />} className="vd-shrink">
        {output ? (
          <pre className="mono vw-out capped">{output}</pre>
        ) : (
          <p className="vw-note">{busy ? t('Working…') : t('No console output yet.')}</p>
        )}
      </Panel>
    </div>
  );
}

/* --------------------------------------------------------------- Controls */

export type ControlsProps = ViewProps & { onAction: (text: string) => void };

type OutputLine = { label: string; text: string };
type SavedLocation = { name: string; lat: number; lon: number };

const SAVED_KEY = 'droiddock.saved-locations';

function describe(error: unknown): string {
  if (error instanceof Error) return error.message;
  return String(error);
}

function readSavedLocations(): SavedLocation[] {
  try {
    const raw = window.localStorage.getItem(SAVED_KEY);
    if (!raw) return [];
    const parsed: unknown = JSON.parse(raw);
    return Array.isArray(parsed) ? (parsed as SavedLocation[]) : [];
  } catch {
    return [];
  }
}

function writeSavedLocations(list: SavedLocation[]): void {
  try {
    window.localStorage.setItem(SAVED_KEY, JSON.stringify(list));
  } catch {
    /* storage full or disabled */
  }
}

function CtlSwitch(props: { on: boolean; label: string; tip: string; disabled?: boolean; onToggle: (next: boolean) => void }) {
  return (
    <button
      type="button"
      className="toggle-row"
      disabled={props.disabled}
      aria-pressed={props.on}
      onClick={() => props.onToggle(!props.on)}
    >
      <span>
        <b data-tip={`$ ${props.tip}`}>{props.label}</b>
      </span>
      <span className={props.on ? 'switch on' : 'switch'} aria-hidden="true">
        <i />
      </span>
    </button>
  );
}

export function ControlsView(props: ControlsProps) {
  const t = useT();
  const { serial, notify, onAction } = props;
  const [busy, setBusy] = useState<Busy>('');
  const [battery, setBattery] = useState<BatteryState | null>(null);
  const [connectivity, setConnectivity] = useState<ConnectivityState | null>(null);
  const [cellular, setCellular] = useState<CellularState | null>(null);
  const [sensors, setSensors] = useState<SensorState | null>(null);
  const [display, setDisplay] = useState<DisplayState | null>(null);
  const [failed, setFailed] = useState<Record<string, string>>({});
  const [output, setOutput] = useState<OutputLine[]>([]);

  const [level, setLevel] = useState(50);
  const [scale, setScale] = useState(1);
  const [locale, setLocaleValue] = useState('pt-BR');
  const [timezone, setTimezoneValue] = useState('America/Sao_Paulo');
  const [health, setHealth] = useState(2);
  const [signalLevel, setSignalLevel] = useState(31);
  const [preset, setPreset] = useState(LOCATION_PRESETS[0].name);
  const [lat, setLat] = useState(String(LOCATION_PRESETS[0].lat));
  const [lon, setLon] = useState(String(LOCATION_PRESETS[0].lon));
  const [altitude, setAltitude] = useState('0');
  const [speed, setSpeed] = useState('0');
  const [saved, setSaved] = useState<SavedLocation[]>(readSavedLocations);
  const [callNumber, setCallNumber] = useState('+15551234567');
  const [smsBody, setSmsBody] = useState(() => t('Test message from DroidDock'));
  const [voice, setVoice] = useState('home');
  const [dataState, setDataState] = useState('home');
  const [network, setNetwork] = useState<string>(NETWORK_TYPES[1]);
  const [isEmu, setIsEmu] = useState<boolean | null>(null);
  const outputRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!serial) {
      setIsEmu(null);
      return;
    }
    setIsEmu(isEmulatorSerial(serial));
    let alive = true;
    void api.deviceKind(serial).then((kind) => {
      if (alive) setIsEmu(kind.isEmulator);
    }).catch(() => { /* keep prefix guess */ });
    return () => {
      alive = false;
    };
  }, [serial]);

  const refresh = useCallback(async () => {
    if (!serial) {
      setBattery(null);
      setConnectivity(null);
      setCellular(null);
      setSensors(null);
      setDisplay(null);
      setFailed({});
      return;
    }
    const results = await Promise.allSettled([
      api.batteryState(serial),
      api.connectivityState(serial),
      api.cellularState(serial),
      api.sensorState(serial),
      api.displayState(serial)
    ]);
    const problems: Record<string, string> = {};
    if (results[0].status === 'fulfilled') setBattery(results[0].value); else problems.Battery = describe(results[0].reason);
    if (results[1].status === 'fulfilled') setConnectivity(results[1].value); else problems.Connectivity = describe(results[1].reason);
    if (results[2].status === 'fulfilled') setCellular(results[2].value); else problems.Cellular = describe(results[2].reason);
    if (results[3].status === 'fulfilled') setSensors(results[3].value); else problems.Sensors = describe(results[3].reason);
    if (results[4].status === 'fulfilled') setDisplay(results[4].value); else problems.Display = describe(results[4].reason);
    setFailed(problems);
    if (results[4].status === 'fulfilled') {
      setScale(results[4].value.fontScale);
      setLocaleValue(results[4].value.locale);
      setTimezoneValue(results[4].value.timezone);
    }
    if (results[0].status === 'fulfilled') setLevel(results[0].value.level);
    if (results[2].status === 'fulfilled') setNetwork(results[2].value.network || NETWORK_TYPES[1]);
  }, [serial]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const run = useCallback(
    async (label: string, action: () => Promise<string>) => {
      if (!serial) {
        notify('error', t('No device selected.'));
        return;
      }
      setBusy(label);
      try {
        const out = await action();
        setOutput((current) => [{ label, text: out.trim() || 'ok' }, ...current].slice(0, 12));
        onAction(`$ ${label}\n${out.trim()}`.trim());
      } catch (error) {
        const message = describe(error);
        setOutput((current) => [{ label, text: message }, ...current].slice(0, 12));
        notify('error', `${label}: ${message}`);
      } finally {
        setBusy('');
        void refresh();
      }
    },
    [serial, notify, onAction, refresh]
  );

  if (!serial) {
    return (
      <div className="vw-grid vd-fit">
        <Panel title={t('Controls')} icon={<SlidersHorizontal size={15} />} className="vd-grow">
          <div className="dd-inset-frame">
            <Empty text={t('Select a device on the Devices tab to control sensors, battery, display and network.')} />
          </div>
        </Panel>
      </div>
    );
  }

  const healthOptions = [
    { code: 1, label: 'Unknown' },
    { code: 2, label: 'Good' },
    { code: 3, label: 'Overheat' },
    { code: 4, label: 'Dead' },
    { code: 5, label: 'Over voltage' },
    { code: 6, label: 'Unspecified failure' },
    { code: 7, label: 'Cold' }
  ];

  return (
    <div className="vd-page-scroll">
      <Toolbar>
        <button type="button" className="emu-btn" disabled={!!busy} onClick={() => void refresh()}>
          <RefreshCw size={13} /> {t('Refresh')}
        </button>
        <button
          type="button"
          className="emu-btn ghost"
          onClick={() => outputRef.current?.scrollIntoView({ behavior: 'smooth', block: 'end' })}
        >
          <Terminal size={13} /> {t('Command output')}{output.length > 0 ? ` (${output.length})` : ''}
        </button>
        <span className="vw-toolbar-sep" aria-hidden="true" />
        <span className={isEmu ? 'vw-status live' : 'vw-status'}>
          {isEmu === null ? serial : isEmu ? t('Emulator') : t('Physical device')}
        </span>
        <span className="vw-note mono vw-tabular">
          {display ? `${display.width}×${display.height} @${display.density} dpi` : t('no reading')}
        </span>
        {busy ? <span className="vw-status warn">{busy}</span> : null}
      </Toolbar>
      {isEmu === false ? (
        <p className="vw-note">
          {t('Emulator-only features are disabled on a physical device.')}
        </p>
      ) : null}

      {Object.keys(failed).length > 0 ? (
        <div className="vw-error">
          <TriangleAlert size={14} />
          <div>
            <b>{t('Readings unavailable on this device')}</b>
            <ul>
              {Object.entries(failed).map(([group, reason]) => (
                <li key={group}>
                  <b>{t(group)}</b> {reason}
                </li>
              ))}
            </ul>
          </div>
        </div>
      ) : null}

      <div className="vd-controls-grid">
        <Panel title={t('Connectivity')} icon={<Wifi size={15} />}>
          <CtlSwitch
            on={!!connectivity?.airplaneMode}
            label={t('Airplane mode')}
            tip="settings global airplane_mode_on + broadcast"
            disabled={!!busy}
            onToggle={(next) => void run(`airplane mode ${next ? 'on' : 'off'}`, () => setAirplaneMode(serial, next))}
          />
          <CtlSwitch
            on={!!connectivity?.wifi}
            label={t('Wi-Fi')}
            tip="svc wifi enable|disable"
            disabled={!!busy}
            onToggle={(next) => void run(`wifi ${next ? 'enable' : 'disable'}`, () => setWifi(serial, next))}
          />
          <CtlSwitch
            on={!!connectivity?.mobileData}
            label={t('Mobile data')}
            tip="svc data enable|disable"
            disabled={!!busy}
            onToggle={(next) => void run(`data ${next ? 'enable' : 'disable'}`, () => setMobileData(serial, next))}
          />
          <CtlSwitch
            on={!!connectivity?.bluetooth}
            label={t('Bluetooth')}
            tip="svc bluetooth enable|disable"
            disabled={!!busy}
            onToggle={(next) => void run(`bluetooth ${next ? 'enable' : 'disable'}`, () => setBluetooth(serial, next))}
          />
          <Kv
            rows={[
              ['Wi-Fi SSID', text(connectivity?.wifiSsid, t('not connected'))],
              [t('Data state'), text(cellular?.dataState, '-')],
              [t('Operator'), text(cellular?.operator, '-')]
            ]}
          />
        </Panel>

        <Panel title={t('Battery')} icon={<Battery size={15} />}>
          <Kv
            rows={[
              [t('Level'), text(battery ? `${battery.level}%` : '-')],
              [t('Status'), text(battery?.status, '-')],
              [t('Charging'), text(battery ? (battery.charging ? t('yes') : t('no')) : '-')],
              [t('Health'), text(battery?.health, '-')],
              [t('Temperature'), text(battery ? `${battery.temperature} °C` : '-')],
              [t('Battery saver'), text(battery ? (battery.saver ? t('on') : t('off')) : '-')],
              [t('Overheated'), text(battery ? (battery.overheated ? t('yes') : t('no')) : '-')],
              [t('Present'), text(battery ? (battery.present ? t('yes') : t('no')) : '-')]
            ]}
          />
          <div className="vw-field">
            <span className="vw-label-pair">{t('Level')}<b className="mono">{level}%</b></span>
            <Range min={0} max={100} value={level} onChange={setLevel} />
          </div>
          <div className="vw-chips">
            <button type="button" className="emu-btn" disabled={!!busy} onClick={() => void run(`battery level ${level}`, () => setBatteryLevel(serial, level))}>
              <Check size={13} /> {t('Apply level')}
            </button>
            <button type="button" className="emu-btn ghost" disabled={!!busy} onClick={() => void run('battery reset', () => resetBattery(serial))}>
              <RotateCw size={13} /> {t('Reset battery')}
            </button>
          </div>
          <CtlSwitch
            on={!!battery?.charging}
            label={t('Charging')}
            tip="dumpsys battery set ac <0|1>"
            disabled={!!busy}
            onToggle={(next) => void run(`battery charging ${next}`, () => setCharging(serial, next))}
          />
          <CtlSwitch
            on={!!battery?.saver}
            label={t('Battery saver')}
            tip="settings global low_power"
            disabled={!!busy}
            onToggle={(next) => void run(`battery saver ${next}`, () => setBatterySaver(serial, next))}
          />
          <CtlSwitch
            on={!!battery?.overheated}
            label={t('Overheat')}
            tip="dumpsys battery set overheat <0|1>"
            disabled={!!busy}
            onToggle={(next) => void run(`battery overheat ${next}`, () => setOverheat(serial, next))}
          />
          <Field label={t('Health')}>
            <Select
              ariaLabel={t('Health')}
              value={String(health)}
              onChange={(value) => setHealth(Number(value))}
              options={healthOptions.map((option) => ({ value: String(option.code), label: option.label }))}
            />
          </Field>
          <button type="button" className="emu-btn ghost" disabled={!!busy} onClick={() => void run(`battery health ${health}`, () => setBatteryHealth(serial, health))}>
            <Check size={13} /> {t('Apply health')}
          </button>
        </Panel>

        <Panel title={t('Display')} icon={<Monitor size={15} />}>
          <Kv
            rows={[
              [t('Resolution'), text(display ? `${display.width}×${display.height}` : '-')],
              [t('Density'), text(display ? `${display.density} dpi` : '-')],
              [t('Rotation'), text(display ? `${display.rotation}°` : '-')],
              [t('Refresh rate'), text(display ? `${display.refreshRate} Hz` : '-')],
              [t('Locale'), text(display?.locale, '-')],
              [t('Timezone'), text(display?.timezone, '-')]
            ]}
          />
          <CtlSwitch
            on={!!display?.darkTheme}
            label={t('Dark theme')}
            tip="cmd uimode night yes|no"
            disabled={!!busy}
            onToggle={(next) => void run(`dark theme ${next}`, () => setDarkTheme(serial, next))}
          />
          <CtlSwitch
            on={!!display?.showTouches}
            label={t('Show tap feedback')}
            tip="system show_touches"
            disabled={!!busy}
            onToggle={(next) => void run(`show touches ${next}`, () => setShowTouches(serial, next))}
          />
          <CtlSwitch
            on={!!display?.demoMode}
            label={t('Demo mode')}
            tip="settings global sysui_demo_allowed"
            disabled={!!busy}
            onToggle={(next) => void run(`demo mode ${next}`, () => setDemoMode(serial, next))}
          />
          <CtlSwitch
            on={!!display?.statusBarDemo}
            label={t('Status bar demo')}
            tip="activity service com.android.systemui/.DemoMode"
            disabled={!!busy}
            onToggle={(next) => void run(`status bar demo ${next}`, () => setStatusBarDemo(serial, next))}
          />
          <Field label={`${t('Font scale')}: ${scale.toFixed(2)}`}>
            <Range min={0.5} max={2} step={0.05} value={scale} onChange={setScale} />
          </Field>
          <button type="button" className="emu-btn ghost" disabled={!!busy} onClick={() => void run(`font scale ${scale}`, () => setFontScale(serial, scale))}>
            <Check size={13} /> {t('Apply font scale')}
          </button>
          <div className="vw-grid tight">
            <Field label={t('Locale')}>
              <input value={locale} onChange={(event) => setLocaleValue(event.target.value)} placeholder="en-US" />
            </Field>
            <button type="button" className="emu-btn ghost" disabled={!!busy} onClick={() => void run(`locale ${locale}`, () => setLocale(serial, locale))}>
              {t('Apply locale')}
            </button>
            <Field label={t('Timezone')}>
              <input value={timezone} onChange={(event) => setTimezoneValue(event.target.value)} placeholder="America/Sao_Paulo" />
            </Field>
            <button type="button" className="emu-btn ghost" disabled={!!busy} onClick={() => void run(`timezone ${timezone}`, () => setTimezone(serial, timezone))}>
              {t('Apply timezone')}
            </button>
          </div>
        </Panel>

        <Panel
          title={t('Sensors')}
          icon={<Activity size={15} />}
          actions={<Pill tone="muted">{sensors ? t('{n} sensors', { n: sensors.sensors.length }) : t('no reading')}</Pill>}
        >
          {sensors && sensors.sensors.length > 0 ? (
            <div className="vw-scroll vd-cap">
              <table className="nice-table">
                <thead>
                  <tr>
                    <th scope="col">{t('Sensor')}</th>
                    <th scope="col">{t('Vendor')}</th>
                    <th scope="col">{t('Value')}</th>
                  </tr>
                </thead>
                <tbody>
                  {sensors.sensors.slice(0, 60).map((sensor, index) => (
                    <tr key={`${sensor.name}-${index}`}>
                      <td className="mono">{sensor.name}</td>
                      <td>{sensor.vendor}</td>
                      <td className="mono">{sensor.value}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          ) : (
            <Empty text={sensors?.note ?? t('The device did not expose the sensor list.')} />
          )}
        </Panel>

        <Panel title={t('Cellular')} icon={<Signal size={15} />}>
          {isEmu === false ? (
            <p className="vw-note">{t('Cellular simulation (network speed, gsm voice/data/signal) is emulator-console only and disabled on this physical device. Readings above are real.')}</p>
          ) : null}
          <Kv
            rows={[
              [t('Network'), text(cellular?.network, '-')],
              [t('Voice state'), text(cellular?.voiceState, '-')],
              [t('Data state'), text(cellular?.dataState, '-')],
              [t('Signal'), text(cellular?.signal, '-')],
              [t('Operator'), text(cellular?.operator, '-')]
            ]}
          />
          <Field label={t('Network type')}>
            <Select
              ariaLabel={t('Network type')}
              value={network}
              onChange={(value) => setNetwork(value)}
              options={NETWORK_TYPES.map((type) => ({ value: type, label: type }))}
            />
          </Field>
          <button
            type="button"
            className="emu-btn"
            disabled={!!busy || isEmu === false}
            data-tip={isEmu === false ? t('Emulator only') : 'network speed'}
            onClick={() => void run(`network speed ${network}`, () => setNetworkType(serial, network))}
          >
            <RadioTower size={13} /> {t('Apply network type')}
          </button>
          <div className="vw-grid tight">
            <Field label={t('Voice state')}>
              <Select
                ariaLabel={t('Voice state')}
                value={voice}
                onChange={(value) => setVoice(value)}
                options={['home', 'roaming', 'searching', 'denied', 'unregistered', 'off'].map((state) => ({ value: state, label: state }))}
              />
            </Field>
            <Field label={t('Data state')}>
              <Select
                ariaLabel={t('Data state')}
                value={dataState}
                onChange={(value) => setDataState(value)}
                options={['home', 'roaming', 'searching', 'denied', 'unregistered', 'off'].map((state) => ({ value: state, label: state }))}
              />
            </Field>
          </div>
          <div className="vw-chips">
            <button type="button" className="emu-btn ghost" disabled={!!busy || isEmu === false} onClick={() => void run(`gsm voice ${voice}`, () => applyCellular(serial, 'voice', voice))}>
              {t('Apply voice')}
            </button>
            <button type="button" className="emu-btn ghost" disabled={!!busy || isEmu === false} onClick={() => void run(`gsm data ${dataState}`, () => applyCellular(serial, 'data', dataState))}>
              {t('Apply data')}
            </button>
          </div>
          <Field label={`${t('Signal level')}: ${signalLevel}/31`}>
            <Range min={0} max={31} value={signalLevel} onChange={setSignalLevel} />
          </Field>
          <button type="button" className="emu-btn ghost" disabled={!!busy || isEmu === false} onClick={() => void run(`gsm signal ${signalLevel}`, () => setSignal(serial, signalLevel))}>
            {t('Apply signal')}
          </button>
        </Panel>

        <Panel title={t('Location')} icon={<MapPin size={15} />}>
          {isEmu === false ? (
            <p className="vw-note">{t('geo fix is emulator-console only. On a physical phone, mock location needs a mock-location app; the button below stays disabled.')}</p>
          ) : null}
          <div className="vw-chips">
            {LOCATION_PRESETS.map((entry) => (
              <button
                key={entry.name}
                type="button"
                className={preset === entry.name ? 'vw-chip on' : 'vw-chip'}
                onClick={() => {
                  setPreset(entry.name);
                  setLat(String(entry.lat));
                  setLon(String(entry.lon));
                }}
              >
                {entry.name}
              </button>
            ))}
          </div>
          <div className="vw-grid tight">
            <Field label={t('Latitude')}>
              <input value={lat} onChange={(event) => setLat(event.target.value)} />
            </Field>
            <Field label={t('Longitude')}>
              <input value={lon} onChange={(event) => setLon(event.target.value)} />
            </Field>
            <Field label={t('Altitude')}>
              <input value={altitude} onChange={(event) => setAltitude(event.target.value)} />
            </Field>
            <Field label={t('Speed')}>
              <input value={speed} onChange={(event) => setSpeed(event.target.value)} />
            </Field>
          </div>
          <div className="vw-chips">
            <button
              type="button"
              className="emu-btn"
              disabled={!!busy || isEmu === false}
              data-tip={isEmu === false ? t('Emulator only') : 'geo fix'}
              onClick={() => {
                const parse = (raw: string): number | undefined => {
                  if (raw.trim() === '') return undefined;
                  const value = Number(raw);
                  return Number.isFinite(value) ? value : undefined;
                };
                const latNum = parse(lat);
                const lonNum = parse(lon);
                if (latNum === undefined || lonNum === undefined) {
                  notify('error', t('Latitude and longitude must be valid numbers.'));
                  return;
                }
                void run(`geo fix ${lat} ${lon}`, () => geoFix(serial, latNum, lonNum, parse(altitude), parse(speed)));
              }}
            >
              <Crosshair size={13} /> {t('Apply location')}
            </button>
            <button
              type="button"
              className="emu-btn ghost"
              onClick={() => {
                const locName = preset || t('Point {n}', { n: saved.length + 1 });
                const next = [...saved.filter((entry) => entry.name !== locName), { name: locName, lat: Number(lat), lon: Number(lon) }];
                setSaved(next);
                writeSavedLocations(next);
                notify('info', t('Location "{name}" saved at {lat}, {lon}.', { name: locName, lat, lon }));
              }}
            >
              <Plus size={13} /> {t('Save location')}
            </button>
            {saved.map((entry) => (
              <button
                key={entry.name}
                type="button"
                className="vw-chip"
                onClick={() => {
                  setLat(String(entry.lat));
                  setLon(String(entry.lon));
                  setPreset(entry.name);
                }}
              >
                <MapPin size={11} /> {entry.name}
              </button>
            ))}
          </div>
          <small className="vw-note">{t('Saved locations live in app storage.')}</small>
        </Panel>

        <Panel
        title={t('Hardware buttons')}
        icon={<Zap size={15} />}
        actions={
          <button type="button" className="emu-btn ghost sm" onClick={() => props.goTo('intents')}>
            {t('Open Intents')}
          </button>
        }
      >
          <div className="vw-chips">
            {HARDWARE_BUTTONS.filter((button) => {
              if (isEmu === false && button.id === 'call') return false;
              return true;
            }).map((button) => (
              <button
                key={button.id}
                type="button"
                className="emu-btn ghost"
                data-tip={t(button.hint)}
                disabled={!!busy}
                onClick={() => {
                  if (button.id === 'rotate') {
                    const quarter = ((display?.rotation ?? 0) / 90 + 1) % 4;
                    void run(`user_rotation ${quarter}`, () => rotateDevice(serial, quarter));
                    return;
                  }
                  if (button.id === 'call') {
                    void run(`gsm call ${callNumber}`, () => incomingCall(serial, callNumber));
                    return;
                  }
                  if (button.id === 'sms') {
                    void run(`SENDTO ${callNumber}`, () => sendSms(serial, callNumber, smsBody));
                    return;
                  }
                  if (button.id === 'camera') {
                    void run('IMAGE_CAPTURE', () => takePicture(serial));
                    return;
                  }
                  void run(button.hint, () => keyevent(serial, button.id));
                }}
              >
                {t(button.label)}
              </button>
            ))}
          </div>
          <div className="vw-grid tight vd-phone-fields">
            <Field label={t('Number (call / SMS)')}>
              <input value={callNumber} onChange={(event) => setCallNumber(event.target.value)} inputMode="tel" />
            </Field>
            <Field label={t('SMS text')}>
              <input value={smsBody} onChange={(event) => setSmsBody(event.target.value)} />
            </Field>
          </div>
          <div className="vd-apply-row">
            {isEmu === false || isEmu === null ? (
              <>
                <button type="button" className="emu-btn" disabled={!!busy} onClick={() => void run(`DIAL ${callNumber}`, () => dialNumber(serial, callNumber))}>
                  <Phone size={13} /> {t('Dial')}
                </button>
                <button type="button" className="emu-btn" disabled={!!busy} onClick={() => void run(`CALL ${callNumber}`, () => placeCall(serial, callNumber))}>
                  <Phone size={13} /> {t('Call (real)')}
                </button>
                <button type="button" className="emu-btn ghost" disabled={!!busy} onClick={() => void run(`SENDTO ${callNumber}`, () => sendSms(serial, callNumber, smsBody))}>
                  <MessageSquare size={13} /> {t('Send SMS')}
                </button>
              </>
            ) : (
              <button type="button" className="emu-btn ghost" disabled={!!busy} onClick={() => void run(`gsm call ${callNumber}`, () => incomingCall(serial, callNumber))}>
                <Bell size={13} /> {t('Incoming call')}
              </button>
            )}
          </div>
          <small className="vw-note">
            {isEmu === false
              ? t('Physical phone: Dial opens the dialer, Call starts a real ACTION_CALL, SMS opens the messaging app with the text ready (sending stays manual).')
              : t('Emulator: incoming-call simulation via gsm call; SMS via SENDTO works on both.')}
          </small>
        </Panel>
      </div>

      <div ref={outputRef}>
        <Panel
          title={t('Command output')}
          icon={<Terminal size={15} />}
          className="vd-controls-output"
          actions={
            output.length > 0 ? (
              <button type="button" className="emu-btn ghost sm" onClick={() => setOutput([])}>
                <Eraser size={12} /> {t('Clear')}
              </button>
            ) : null
          }
        >
          {output.length > 0 ? (
            <div className="vw-scroll out" role="log" aria-live="polite">
              {output.map((line, index) => (
                <div key={`${line.label}-${index}`} className="vd-out-line">
                  <b className="mono">{line.label}</b>
                  <pre className="mono vw-out">{line.text}</pre>
                </div>
              ))}
            </div>
          ) : (
            <p className="vw-note">{busy ? t('Running…') : t('No command run yet.')}</p>
          )}
        </Panel>
      </div>
    </div>
  );
}
