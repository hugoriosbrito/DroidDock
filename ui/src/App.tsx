import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  Accessibility, Bug, Car, Download, FolderOpen, Gauge, Layers, Monitor, Moon, Network,
  Package, Palette, Pin, Play, RefreshCw, ScrollText, Server, Settings, Share2, Smartphone,
  SquareStack, Sun, Trash2, Video, Wifi, X, Zap
} from 'lucide-react';
import Shell from './components/shell';
import type { PaletteCommand, ShellStatus } from './components/shell';
import { DialogHost, ModalSurface, useDialogs } from './components/dialog';
import { WifiPairDialog } from './components/wifipair';
import { CaptureCard } from './components/capturecard';
import { McpDialog } from './components/mcpdialog';
import { TipHost } from './components/tip';
import { UpdateButton, UpdateSection } from './components/updates';
import {
  getThemeMode, IconButton, SegmentedControl, setThemeMode, Switch
} from './components/kit';
import type { ThemeMode } from './components/kit';
import { api } from './lib/api';
import { follow, useAppUpdate, useDevices, useKnownDevices } from './lib/backend';
import { sendLiveMirrorCommand } from './lib/mirrorSurface';
import { followSelection, identityOf, isExpectedBack, listedDevices } from './lib/sessions';
import type { Selection } from './lib/sessions';
import { useEmulators } from './lib/useEmulators';
import { useMirrorController } from './lib/useMirrorController';
import {
  AUTO_MAX_SIZE, DEFAULT_OPTIONS, PRESETS, REPLAY_SECONDS, REPLAY_SEGMENT_SECONDS, SHORTCUTS, windowAction
} from './lib/mirror';
import {
  clearLogcatLines, setLogcatPaused, useLogcatItems, useLogcatParsedLines, useLogcatRawLines
} from './lib/logcatStore';
import { navigateWithTransition } from './lib/motion';
import { useT, localeTag, useLocale } from './lib/i18n';
import { AppsView, IntentsView, LogcatView } from './views/workspace';
import { DevicesView } from './views/devices';
import { CatalogView } from './views/catalog';
import { LiveView } from './views/live';
import { ControlsView, FilesView, NetworkView, SnapshotsView } from './views/device';
import { PerformanceView } from './views/performance';
import { DesignView } from './views/design';
import { AccessibilityView } from './views/a11yview';
import { BugsView } from './views/bugs';
import { AndroidAutoView } from './views/androidauto';
import type { Capture,
  AppLog, Avd, BackgroundPreferences, Catalog, CatalogInstallStatus, DeviceInfo, EmulatorInfo, FloatCorner,
  FloatGeometry, McpStatus, MirrorOptions, NoticeTone, Page, ProxyStatus, ReplayClip, ReplayStatus, SdkStatus,
  ToastItem, ViewProps
} from './lib/types';

const CACHED_PAGES: readonly Page[] = ['live', 'design', 'accessibility', 'logcat', 'network'];

function ConnectedLogcatView(
  props: ViewProps & {
    paused: boolean;
    streaming: boolean;
    onTogglePause: () => void;
    onToggleStream: () => void;
    onClear: () => void;
    onAction: (text: string) => void;
  }
) {
  const rawLines = useLogcatRawLines();
  const parsedLines = useLogcatParsedLines();
  return <LogcatView {...props} rawLines={rawLines} parsedLines={parsedLines} />;
}

function ConnectedBugsView(props: ViewProps & { onAction: (text: string) => void }) {
  const lines = useLogcatItems();
  return <BugsView {...props} lines={lines} />;
}

function AppInner() {
  const t = useT();
  const [locale, setLocale] = useLocale();
  const dialogs = useDialogs();

  const [avds, setAvds] = useState<Avd[]>([]);
  const [disconnecting, setDisconnecting] = useState<ReadonlySet<string>>(new Set());
  const [sdk, setSdk] = useState<SdkStatus | null>(null);
  const [images, setImages] = useState<string[]>([]);
  const [busy, setBusy] = useState('');
  const [page, setPage] = useState<Page>('devices');
  const [visitedPages, setVisitedPages] = useState<ReadonlySet<Page>>(() => new Set<Page>(['devices']));
  const [selection, setSelection] = useState<Selection>({ serial: '', identity: '' });
  const serial = selection.serial;
  const [info, setInfo] = useState<DeviceInfo | null>(null);

  const [toasts, setToasts] = useState<ToastItem[]>([]);
  const toastSeqRef = useRef(1);

  const [options, setOptions] = useState<MirrorOptions>(DEFAULT_OPTIONS);
  const [recording, setRecording] = useState(false);
  const [capture, setCapture] = useState<Capture | null>(null);
  const [replay, setReplay] = useState<ReplayStatus | null>(null);
  const [replayClip, setReplayClip] = useState<ReplayClip | null>(null);
  const [replayBusy, setReplayBusy] = useState(false);
  const [floatNote, setFloatNote] = useState('');
  const mirrorRef = useRef<HTMLDivElement | null>(null);

  const [paused, setPaused] = useState(false);
  const [streaming, setStreaming] = useState(false);

  const [adbVersion, setAdbVersion] = useState('');
  const [adbPath, setAdbPath] = useState('');
  const [mcp, setMcp] = useState<McpStatus | null>(null);
  const [proxy, setProxy] = useState<ProxyStatus | null>(null);
  const [appLogs, setAppLogs] = useState<string[]>([]);

  const [settingsOpen, setSettingsOpen] = useState(false);
  const update = useAppUpdate();
  const [themeMode, setThemeModeState] = useState<ThemeMode>(() => getThemeMode());
  const [exporting, setExporting] = useState(false);
  const [wifiOpen, setWifiOpen] = useState(false);
  const [profilesOpen, setProfilesOpen] = useState(false);
  const [background, setBackground] = useState<BackgroundPreferences | null>(null);
  const [savedProfiles, setSavedProfiles] = useState<Record<string, MirrorOptions>>({});

  const [catalog, setCatalog] = useState<Catalog | null>(null);
  const [emulator, setEmulator] = useState<EmulatorInfo | null>(null);
  const [install, setInstall] = useState<CatalogInstallStatus | null>(null);

  const [actions, setActions] = useState<string[]>([]);

  const [mcpOpen, setMcpOpen] = useState(false);

  const pageRef = useRef(page);
  pageRef.current = page;
  const mirroringRef = useRef(false);

  const notify = useCallback((tone: NoticeTone, text: string) => {
    if (!text) return;
    setToasts((current) => {
      const last = current[current.length - 1];
      if (last && last.tone === tone && last.text === text) return current;
      const next: ToastItem = { id: toastSeqRef.current++, tone, text };
      return [...current, next].slice(-3);
    });
  }, []);

  const dismissToast = useCallback((id: number) => {
    setToasts((current) => current.filter((item) => item.id !== id));
  }, []);

  const clearToasts = useCallback(() => {
    setToasts([]);
  }, []);

  const navigateTo = useCallback((next: Page) => {
    const current = pageRef.current;
    if (current === next) return;
    if (CACHED_PAGES.includes(next)) {
      setVisitedPages((prev) => {
        if (prev.has(next)) return prev;
        const copy = new Set(prev);
        copy.add(next);
        return copy;
      });
    }
    navigateWithTransition({
      from: current,
      to: next,
      mirroring: mirroringRef.current,
      commit: () => setPage(next)
    });
  }, []);

  useEffect(() => {
    if (CACHED_PAGES.includes(page) && !visitedPages.has(page)) {
      setVisitedPages((prev) => {
        const copy = new Set(prev);
        copy.add(page);
        return copy;
      });
    }
  }, [page, visitedPages]);

  const pushAction = useCallback((text: string) => {
    const stamp = new Date().toLocaleTimeString(localeTag());
    setActions((previous) => [...previous, `${stamp} ${text}`].slice(-200));
  }, []);

  const guard = useCallback(
    async (label: string, call: () => Promise<unknown>): Promise<unknown> => {
      setBusy(label);
      try {
        return await call();
      } catch (issue) {
        notify('error', t('{label} failed. {error}', { label, error: String(issue) }));
        return null;
      } finally {
        setBusy('');
      }
    },
    [notify, t]
  );

  const { devices, refresh: refreshDevices } = useDevices((error) =>
    notify('error', t('Could not list devices. {error}', { error }))
  );
  const known = useKnownDevices();
  const listed = useMemo(() => listedDevices(devices, known, serial), [devices, known, serial]);
  const emulators = useEmulators(devices, notify);
  const setSerial = useCallback(
    (next: string) => {
      const device = devices.find((entry) => entry.serial === next);
      setSelection({ serial: next, identity: device ? identityOf(device) : next });
    },
    [devices]
  );

  const mirror = useMirrorController({
    serial,
    identity: selection.identity,
    devices,
    options,
    viewportRef: mirrorRef,
    onLivePage: () => pageRef.current === 'live',
    showLivePage: () => navigateTo('live'),
    notify,
    pushAction,
    select: setSerial
  });
  const mirroring = mirror.active !== null;
  mirroringRef.current = mirroring;

  useEffect(() => {
    setSelection((current) => {
      const next = followSelection(
        current,
        devices,
        (identity) =>
          mirror.sessions.some((session) => session.identity === identity) || isExpectedBack(known, identity)
      );
      return next.serial === current.serial && next.identity === current.identity ? current : next;
    });
  }, [devices, known, mirror.sessions]);

  const refreshAvds = useCallback(async () => {
    try {
      setAvds(await api.listAvds());
    } catch (issue) {
      notify('error', t('Could not list virtual devices. {error}', { error: String(issue) }));
    }
  }, [notify, t]);

  const loadImages = useCallback(async () => {
    try {
      setImages(await api.listSystemImages());
    } catch (issue) {
      notify('error', t('Could not list system images. {error}', { error: String(issue) }));
    }
  }, [notify, t]);

  const refreshCatalog = useCallback(async () => {
    try {
      const [list, emu] = await Promise.all([api.catalogList(), api.emulatorInfo()]);
      setCatalog(list);
      setEmulator(emu);
    } catch (issue) {
      notify('error', t('Could not load the image catalog. {error}', { error: String(issue) }));
    }
  }, [notify, t]);

  useEffect(() => {
    void api.backgroundPreferences().then(setBackground).catch(() => setBackground(null));
    void refreshAvds();
    void loadImages();
    void api.emulatorInfo().then(setEmulator).catch(() => {});
    void api.sdkStatus().then(setSdk).catch(() => setSdk(null));
    void api
      .adbServerVersion()
      .then((result) => {
        setAdbVersion(result.version);
        setAdbPath(result.path);
      })
      .catch(() => {
        setAdbVersion('');
        setAdbPath('');
      });
  }, [refreshAvds, loadImages]);

  useEffect(() => {
    void api.setTrayLabels(t('Open DroidDock'), t('Quit DroidDock')).catch(() => {});
  }, [locale, t]);

  useEffect(() => {
    if (page === 'catalog' && !catalog) {
      void refreshCatalog();
    }
  }, [page, catalog, refreshCatalog]);

  useEffect(() => {
    if (!serial) {
      setInfo(null);
      return;
    }
    if (info) {
      if (info.serial === serial) return;
      setInfo(null);
      return;
    }
    let alive = true;
    void api
      .deviceInfo(serial)
      .then((next) => {
        if (alive) setInfo(next);
      })
      .catch(() => {
        if (alive) setInfo(null);
      });
    return () => {
      alive = false;
    };
  }, [serial, devices, info]);

  useEffect(
    () =>
      follow<AppLog>('scrcpy-log', (entry) => {
        const message = typeof entry === 'string' ? entry : (entry?.message ?? '');
        if (!message) return;
        const level = typeof entry === 'string' ? 'info' : (entry.level ?? 'info');
        const stamp = typeof entry === 'string' ? '' : (entry.timestamp ?? '');
        setAppLogs((previous) => [...previous, `${stamp} [${level}] ${message}`.trim()].slice(-2000));
      }),
    []
  );

  useEffect(() => {
    const syncOnce = () => {
      void api.recordRunning().then(setRecording).catch(() => setRecording(false));
      void api.replayStatus().then(setReplay).catch(() => setReplay(null));
      void api.mcpStatus().then(setMcp).catch(() => setMcp(null));
      void api.proxyStatus().then(setProxy).catch(() => setProxy(null));
    };
    syncOnce();
    const poll = window.setInterval(syncOnce, 8000);
    return () => window.clearInterval(poll);
  }, []);

  useEffect(() => {
    if (!install?.running) return;
    const poll = window.setInterval(() => {
      void api
        .catalogInstallStatus()
        .then((next) => {
          setInstall(next);
          if (next.finished) {
            notify(
              next.ok ? 'success' : 'error',
              next.ok ? t('Image installed.') : t('The download failed. {line}', { line: next.lastLine })
            );
            void refreshCatalog();
          }
        })
        .catch(() => setInstall(null));
    }, 1500);
    return () => window.clearInterval(poll);
  }, [install?.running, notify, refreshCatalog, t]);

  const toggleMirror = mirror.toggle;
  const retryMirror = useCallback(() => mirror.restart(), [mirror.restart]);

  const setQuality = useCallback(
    (value: number) => {
      setOptions((current) => ({ ...current, maxSize: value }));
      const label = value === AUTO_MAX_SIZE ? 'auto' : value === 0 ? t('native') : `${value}px`;
      pushAction(t('quality {label}', { label }));
    },
    [pushAction, t]
  );

  const setOption = useCallback(
    (patch: Partial<MirrorOptions>) => {
      setOptions((current) => ({ ...current, ...patch }));
      const label = Object.keys(patch).join('/');
      pushAction(`mirror option ${label}`);
    },
    [pushAction]
  );

  const toggleFloating = useCallback(
    (floating: boolean) => {
      const next = { ...options, floating };
      setOptions(next);
      pushAction(`floating ${floating ? 'on' : 'off'}`);
      if (mirroring) void mirror.restart(next);
    },
    [mirror.restart, mirroring, options, pushAction]
  );

  const setFloatPreset = useCallback(
    async (corner: FloatCorner, scale: number, rect: FloatGeometry) => {
      setOptions((current) => ({
        ...current,
        floatCorner: corner,
        floatScale: scale,
        floatX: rect.x,
        floatY: rect.y,
        floatWidth: rect.width,
        floatHeight: rect.height
      }));
      pushAction(`floating ${corner} ${Math.round(scale * 100)}%`);
      if (!mirroring || !options.floating) return;
      try {
        const applied = await api.floatWindow({ ...rect, opacity: options.floatOpacity });
        setFloatNote(applied.moved ? '' : t('Win32 refused to move the floating window.'));
      } catch (error) {
        setFloatNote(String(error));
      }
    },
    [mirroring, options.floating, options.floatOpacity, pushAction, t]
  );

  const setFloatOpacity = useCallback(
    async (percent: number) => {
      setOptions((current) => ({ ...current, floatOpacity: percent }));
      pushAction(t('floating opacity {percent}%', { percent }));
      if (!mirroring || !options.floating) return;
      try {
        const applied = await api.floatWindow({
          x: options.floatX,
          y: options.floatY,
          width: options.floatWidth,
          height: options.floatHeight,
          opacity: percent
        });
        setFloatNote(applied.layered ? '' : t('The window refused WS_EX_LAYERED, so opacity stayed at 100%.'));
      } catch (error) {
        setFloatNote(String(error));
      }
    },
    [
      mirroring,
      options.floatHeight,
      options.floatWidth,
      options.floatX,
      options.floatY,
      options.floating,
      pushAction,
      t
    ]
  );

  const toggleReplay = useCallback(
    async (size: string) => {
      setReplayBusy(true);
      try {
        if (replay?.running) {
          const status = await api.stopReplay();
          setReplay(status);
          pushAction('replay stop');
          notify('info', t('Replay buffer disarmed.'));
        } else {
          if (!serial) throw new Error(t('Select a device before arming the buffer.'));
          const status = await api.startReplay(serial, REPLAY_SEGMENT_SECONDS, REPLAY_SECONDS, size);
          setReplay(status);
          pushAction(t('replay start {size}', { size: size || t('native') }));
          notify(
            'info',
            t('Buffer active with {secs}s segments, {size} ({ffmpeg}).', {
              secs: status.segmentSeconds,
              size: size || t('native resolution'),
              ffmpeg: status.ffmpeg
            })
          );
        }
      } catch (error) {
        notify('error', t('The replay buffer failed. {error}', { error: String(error) }));
      } finally {
        setReplayBusy(false);
        void api.replayStatus().then(setReplay).catch(() => {});
      }
    },
    [notify, pushAction, replay?.running, serial, t]
  );

  const saveReplay = useCallback(async () => {
    setReplayBusy(true);
    try {
      const clip = await api.saveReplay();
      setReplayClip(clip);
      pushAction(t('replay saved {secs}s', { secs: clip.seconds.toFixed(1) }));
      setCapture({ path: clip.path, kind: 'replay' });
    } catch (error) {
      notify('error', t('Could not save the replay. {error}', { error: String(error) }));
      throw error;
    } finally {
      setReplayBusy(false);
      void api.replayStatus().then(setReplay).catch(() => {});
    }
  }, [notify, pushAction, t]);

  const screenshot = useCallback(async () => {
    if (!serial) return;
    const path = await guard(t('Screenshot'), () => api.screenshot(serial));
    if (typeof path === 'string') {
      setCapture({ path, kind: 'screenshot' });
      pushAction('screenshot');
    } else {
      throw new Error('screenshot failed');
    }
  }, [guard, notify, pushAction, serial, t]);

  const toggleRecord = useCallback(async () => {
    if (!serial) return;
    if (recording) {
      const path = await guard(t('Stop recording'), () => api.stopRecord());
      if (path !== null) {
        setRecording(false);
        if (typeof path === 'string' && path) setCapture({ path, kind: 'recording' });
        pushAction('record stop');
      }
      return;
    }
    const started = await guard(t('Record'), () => api.startRecord(serial));
    if (typeof started === 'string') {
      setRecording(true);
      pushAction('record start');
    }
  }, [guard, pushAction, recording, serial, t]);

  const popOut = useCallback(async () => {
    if (!serial) return;
    await guard(t('Open Studio'), () => api.openStudio(serial, options));
    pushAction('studio pop out');
  }, [guard, options, pushAction, serial, t]);

  const deepLink = useCallback(
    async (url: string) => {
      if (!serial || !url) return;
      const out = await guard(t('Deep link'), () =>
        api.shell(serial, `am start -a android.intent.action.VIEW -d ${JSON.stringify(url)}`)
      );
      if (out !== null) pushAction(`deep link ${url}`);
    },
    [guard, pushAction, serial, t]
  );

  const androidKey = useCallback(
    async (key: string) => {
      if (!serial) return;
      if (mirror.active?.phase === 'live' && mirror.active.wsUrl && sendLiveMirrorCommand(key)) {
        pushAction(`key ${key}`);
        return;
      }
      const sent = await guard(t('Key {key}', { key }), () => api.sendKey(serial, key));
      if (sent !== null) pushAction(`key ${key}`);
    },
    [guard, mirror.active, pushAction, serial, t]
  );

  const captureBug = useCallback(async () => {
    if (!serial) return;
    const bundle = await guard(t('Capture bug'), () => api.bugCapture(serial, 15, actions));
    if (bundle && typeof bundle === 'object' && 'path' in bundle) {
      notify('success', t('Bug saved to {path}', { path: String((bundle as { path: string }).path) }));
    } else {
      throw new Error('bug capture failed');
    }
  }, [actions, guard, notify, serial, t]);

  const connectWifi = useCallback(async () => {
    if (!serial) return;
    const address = await dialogs.prompt(t('adb Wi-Fi address'), '192.168.0.10:5555');
    if (!address) {
      notify('warn', t('No address given, so nothing was connected.'));
      return;
    }
    const out = await guard(t('Connect Wi-Fi'), () => api.connectWifi(serial, address));
    if (typeof out === 'string') {
      notify('success', out || t('Connection requested to {address}', { address }));
      void refreshDevices();
    }
  }, [dialogs, guard, notify, refreshDevices, serial, t]);

  const toggleStream = useCallback(async () => {
    if (!serial) {
      notify('error', t('Select a device before opening logcat.'));
      return;
    }
    if (streaming) {
      const stopped = await guard(t('Stop logcat'), () => api.stopLogcat());
      if (stopped !== null) setStreaming(false);
      return;
    }
    const started = await guard(t('Start logcat'), () => api.startLogcat(serial));
    if (started !== null) setStreaming(true);
  }, [guard, notify, serial, streaming, t]);

  const togglePause = useCallback(() => {
    const next = !paused;
    setPaused(next);
    setLogcatPaused(next);
  }, [paused]);

  const startAvd = useCallback(
    (name: string, headless = true) => {
      navigateTo('devices');
      return emulators.start(name, headless);
    },
    [emulators.start, navigateTo]
  );

  const stopAvd = emulators.stop;

  const disconnectDevice = useCallback(
    async (target: string) => {
      if (!target) return;
      setDisconnecting((current) => new Set(current).add(target));
      try {
        await api.wifiDisconnect(target);
        notify('info', t('Device disconnected.'));
      } catch (issue) {
        notify('error', t('Could not disconnect. {error}', { error: String(issue) }));
      } finally {
        setDisconnecting((current) => {
          const next = new Set(current);
          next.delete(target);
          return next;
        });
      }
    },
    [notify, t]
  );

  const reconnectDevice = useCallback(
    async (id: string) => {
      try {
        await api.connectKnownDevice(id);
      } catch (issue) {
        notify('error', t('Could not reconnect. {error}', { error: String(issue) }));
      }
    },
    [notify, t]
  );

  const forgetDevice = useCallback(
    async (id: string) => {
      try {
        await api.forgetKnownDevice(id);
      } catch (issue) {
        notify('error', t('Could not forget the device. {error}', { error: String(issue) }));
      }
    },
    [notify, t]
  );

  const toggleKeepRunning = useCallback(
    async (keepRunning: boolean) => {
      try {
        await api.setBackgroundPreferences({ keepRunning });
        setBackground({ keepRunning });
      } catch (issue) {
        notify('error', t('Could not save the setting. {error}', { error: String(issue) }));
      }
    },
    [notify, t]
  );

  const stoppingTargets = useMemo<ReadonlySet<string>>(
    () => new Set([...emulators.stopping, ...disconnecting]),
    [emulators.stopping, disconnecting]
  );

  const deleteAvd = useCallback(
    async (name: string) => {
      const out = await guard(t('Delete {name}', { name }), () => api.deleteAvd(name));
      if (typeof out === 'string') {
        notify('info', out || t('AVD {name} deleted.', { name }));
        void refreshAvds();
      }
    },
    [guard, notify, refreshAvds, t]
  );

  const createAvd = useCallback(
    async (name: string, image: string, device?: string) => {
      const out = await guard(t('Create {name}', { name }), () => api.createAvd(name, image, device));
      if (typeof out === 'string') {
        notify('success', out || t('AVD {name} created.', { name }));
        void refreshAvds();
        void loadImages();
      }
    },
    [guard, loadImages, notify, refreshAvds, t]
  );

  const installImage = useCallback(
    async (image: string) => {
      const out = await guard(t('Install {image}', { image }), () => api.catalogInstall(image));
      if (typeof out === 'string') {
        notify('info', t('Download of {image} started', { image }));
        setInstall({ running: true, image, progress: 0, lastLine: out, finished: false, ok: false, log: [] });
      }
    },
    [guard, notify, t]
  );

  const saveProfile = useCallback(async () => {
    const name = await dialogs.prompt(t('Mirror profile name'));
    if (!name) {
      notify('warn', t('No name given, so the profile was not saved.'));
      return;
    }
    const done = await guard(t('Save profile'), () => api.saveProfile(name, options));
    if (done !== null) {
      notify('success', t('Profile {name} saved.', { name }));
    }
  }, [dialogs, guard, notify, options, t]);

  const openProfilePicker = useCallback(async () => {
    try {
      const all = await api.loadProfiles();
      setSavedProfiles(all ?? {});
      setProfilesOpen(true);
    } catch (issue) {
      notify('error', t('Could not load profiles. {error}', { error: String(issue) }));
    }
  }, [notify, t]);

  const applySavedProfile = useCallback(
    (name: string, profile: MirrorOptions) => {
      setOptions({ ...DEFAULT_OPTIONS, ...profile });
      setProfilesOpen(false);
      notify('success', t('Profile {name} applied.', { name }));
    },
    [notify, t]
  );

  const openMcp = useCallback(() => setMcpOpen(true), []);

  const toggleMcp = useCallback(async () => {
    const next = await guard(t('MCP server'), async () => {
      const current = mcp ?? (await api.mcpStatus());
      return current.running ? api.mcpStop() : api.mcpStart(current.port, current.token ?? undefined);
    });
    if (next) setMcp(next as McpStatus);
  }, [guard, mcp, t]);

  const exportAppLogs = useCallback(async () => {
    setExporting(true);
    try {
      const path = await api.exportAppLog(appLogs, 'droiddock-app');
      notify('success', t('Logs saved to {path}', { path }));
    } catch (issue) {
      notify('error', t('Could not export the logs. {error}', { error: String(issue) }));
    } finally {
      setExporting(false);
    }
  }, [appLogs, notify, t]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'F11') {
        event.preventDefault();
        void windowAction('toggle-fullscreen');
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);

  const commands = useMemo<PaletteCommand[]>(() => {
    const navGroup = t('Navigation');
    const devGroup = t('Device');
    const mirrorGroup = t('Mirror');
    const logcatGroup = t('Logcat');
    const devicesGroup = t('Devices');
    const serversGroup = t('Servers');
    const appGroup = t('App');

    const list: PaletteCommand[] = [
      { id: 'go-devices', group: navGroup, label: t('Devices'), icon: Smartphone, run: () => navigateTo('devices') },
      { id: 'go-catalog', group: navGroup, label: t('Catalog'), icon: Layers, run: () => navigateTo('catalog') },
      { id: 'go-live', group: navGroup, label: t('Live'), icon: Monitor, run: () => navigateTo('live') },
      { id: 'go-apps', group: navGroup, label: t('Apps'), icon: Package, run: () => navigateTo('apps') },
      { id: 'go-logcat', group: navGroup, label: t('Logcat'), icon: ScrollText, run: () => navigateTo('logcat') },
      { id: 'go-intents', group: navGroup, label: t('Intents'), icon: Share2, run: () => navigateTo('intents') },
      { id: 'tab-files', group: devGroup, label: t('Files & data'), icon: FolderOpen, run: () => navigateTo('files') },
      { id: 'tab-network', group: devGroup, label: t('Network'), icon: Server, run: () => navigateTo('network') },
      { id: 'tab-snapshots', group: devGroup, label: t('Snapshots'), icon: SquareStack, run: () => navigateTo('snapshots') },
      { id: 'tab-controls', group: devGroup, label: t('Controls'), icon: Zap, run: () => navigateTo('controls') },
      { id: 'tab-performance', group: devGroup, label: t('Performance'), icon: Gauge, run: () => navigateTo('performance') },
      { id: 'go-design', group: devGroup, label: t('Design'), icon: Palette, run: () => navigateTo('design') },
      { id: 'tab-a11y', group: devGroup, label: t('Accessibility'), icon: Accessibility, run: () => navigateTo('accessibility') },
      { id: 'tab-bugs', group: devGroup, label: t('Bugs'), icon: Bug, run: () => navigateTo('bugs') },
      { id: 'tab-auto', group: devGroup, label: t('Android Auto'), icon: Car, run: () => navigateTo('androidauto') },
      {
        id: 'mirror',
        group: mirrorGroup,
        label: mirroring ? t('Stop mirror') : t('Start mirror'),
        hint: serial,
        icon: Play,
        run: () => void toggleMirror()
      },
      { id: 'retry', group: mirrorGroup, label: t('Restart mirror'), icon: RefreshCw, run: () => void retryMirror() },
      { id: 'shot', group: mirrorGroup, label: t('Capture (screenshot)'), icon: Palette, run: () => void screenshot().catch(() => {}) },
      { id: 'rec', group: mirrorGroup, label: recording ? t('Stop recording') : t('Record'), icon: Play, run: () => void toggleRecord() },
      { id: 'bug', group: mirrorGroup, label: t('Bug (capture bundle)'), icon: Bug, run: () => void captureBug().catch(() => {}) },
      { id: 'pop', group: mirrorGroup, label: t('Pop Out (Studio window)'), icon: Monitor, run: () => void popOut() },
      {
        id: 'float',
        group: mirrorGroup,
        label: options.floating ? t('Dock mirror (leave floating)') : t('Floating window (side by side)'),
        icon: Pin,
        run: () => toggleFloating(!options.floating)
      },
      {
        id: 'replay',
        group: mirrorGroup,
        label: replay?.running ? t('Stop replay buffer') : t('Arm replay buffer'),
        icon: Video,
        run: () => void toggleReplay('')
      },
      {
        id: 'replay-save',
        group: mirrorGroup,
        label: t('Save replay (last {secs}s)', { secs: REPLAY_SECONDS }),
        icon: Video,
        run: () => void saveReplay().catch(() => {})
      },
      { id: 'wifi', group: devGroup, label: t('Pair over Wi-Fi (QR code)'), icon: Wifi, run: () => setWifiOpen(true) },
      { id: 'wifi-legacy', group: devGroup, label: t('Connect over Wi-Fi by address (needs USB)'), icon: Wifi, run: () => void connectWifi() },
      { id: 'logcat-on', group: logcatGroup, label: streaming ? t('Stop logcat') : t('Start logcat'), icon: ScrollText, run: () => void toggleStream() },
      { id: 'logcat-clear', group: logcatGroup, label: t('Clear logcat'), icon: X, run: () => clearLogcatLines() },
      { id: 'logcat-pause', group: logcatGroup, label: paused ? t('Resume logcat') : t('Pause logcat'), icon: ScrollText, run: togglePause },
      { id: 'avds', group: devicesGroup, label: t('Reload AVDs'), icon: RefreshCw, run: () => void refreshAvds() },
      { id: 'catalog', group: devicesGroup, label: t('Reload Catalog'), icon: RefreshCw, run: () => void refreshCatalog() },
      { id: 'mcp', group: serversGroup, label: t('MCP server settings'), icon: Server, run: openMcp },
      { id: 'mcp-toggle', group: serversGroup, label: mcp?.running ? t('Stop MCP server') : t('Start MCP server'), icon: Server, run: () => void toggleMcp() },
      { id: 'settings', group: appGroup, label: t('Settings'), icon: Settings, run: () => setSettingsOpen(true) },
      { id: 'export-logs', group: appGroup, label: t('Download app logs'), icon: Download, run: () => void exportAppLogs() },
      { id: 'profile-save', group: mirrorGroup, label: t('Save mirror profile'), icon: SquareStack, run: () => void saveProfile() },
      { id: 'profile-load', group: mirrorGroup, label: t('Load mirror profile'), icon: SquareStack, run: () => void openProfilePicker() }
    ];
    for (const [name, preset] of Object.entries(PRESETS)) {
      list.push({
        id: `preset-${name}`,
        group: t('Presets'),
        label: t(name),
        icon: Zap,
        run: () => {
          setOptions({ ...DEFAULT_OPTIONS, ...preset });
          notify('info', t('Preset {name} applied', { name: t(name) }));
        }
      });
    }
    for (const shortcut of SHORTCUTS) {
      list.push({
        id: `key-${shortcut.key}`,
        group: t('Android keys'),
        label: t(shortcut.label),
        hint: shortcut.key,
        icon: Play,
        run: () => void androidKey(shortcut.key)
      });
    }
    return list;
  }, [
    androidKey, captureBug, connectWifi, exportAppLogs, mcp?.running, mirroring, navigateTo, notify, openMcp,
    openProfilePicker, options.floating, paused, popOut, recording, refreshAvds, refreshCatalog,
    replay?.running, retryMirror, saveProfile, saveReplay, screenshot, serial, streaming, t, toggleFloating,
    toggleMcp, toggleMirror, togglePause, toggleRecord, toggleReplay, toggleStream
  ]);

  const status = useMemo<ShellStatus>(
    () => ({
      ready: Boolean(adbVersion),
      adbVersion,
      adbPath,
      mcp,
      proxy,
      recording,
      mirroring,
      deviceCount: listed.length,
      keepRunning: background?.keepRunning ?? false
    }),
    [adbVersion, adbPath, background?.keepRunning, listed.length, mcp, mirroring, proxy, recording]
  );

  const device = useMemo(() => devices.find((entry) => entry.serial === serial) ?? null, [devices, serial]);

  const base = useMemo(
    () => ({
      serial,
      device,
      info,
      mirroring,
      notify,
      goTo: navigateTo,
      refreshDevices: () => void refreshDevices()
    }),
    [device, info, mirroring, navigateTo, notify, refreshDevices, serial]
  );

  const renderCachedSection = (target: Page, active: boolean) => {
    const viewProps: ViewProps = { ...base, isActive: active };
    switch (target) {
      case 'live':
        return (
          <LiveView
            {...viewProps}
            mirrorRef={mirrorRef}
            devices={devices}
            identity={selection.identity}
            sessions={mirror.sessions}
            starting={mirror.starting}
            onSelectDevice={setSerial}
            onAddDevice={(target) => {
              setSerial(target);
              void mirror.start(target);
            }}
            onStopSession={(session) => void mirror.stop(session)}
            onPairWifi={() => setWifiOpen(true)}
            recording={recording}
            actions={actions}
            onToggleMirror={() => void toggleMirror()}
            onScreenshot={screenshot}
            onRecord={() => void toggleRecord()}
            onBug={captureBug}
            onPopOut={() => void popOut()}
            onRetryMirror={() => void retryMirror()}
            onDeepLink={(url) => void deepLink(url)}
            onKey={(key) => void androidKey(key)}
            onQuality={(value) => setQuality(value)}
            onOption={(patch) => {
              if (patch.floating !== undefined) {
                toggleFloating(patch.floating);
                return;
              }
              setOption(patch);
            }}
            onFloatPreset={(corner: FloatCorner, scale: number, rect: FloatGeometry) =>
              void setFloatPreset(corner, scale, rect)
            }
            onFloatOpacity={(percent) => void setFloatOpacity(percent)}
            replay={replay}
            replayClip={replayClip}
            replayBusy={replayBusy}
            floatNote={floatNote}
            onReplayToggle={(size) => void toggleReplay(size)}
            onReplaySave={saveReplay}
            options={options}
            launched={mirror.launched}
          />
        );
      case 'logcat':
        return (
          <ConnectedLogcatView
            {...viewProps}
            paused={paused}
            streaming={streaming}
            onTogglePause={togglePause}
            onToggleStream={() => void toggleStream()}
            onClear={() => clearLogcatLines()}
            onAction={pushAction}
          />
        );
      case 'network':
        return <NetworkView {...viewProps} onAction={pushAction} />;
      case 'design':
        return <DesignView {...viewProps} onAction={pushAction} />;
      case 'accessibility':
        return <AccessibilityView {...viewProps} onAction={pushAction} />;
      default:
        return null;
    }
  };

  function renderUncachedActivePage() {
    if (CACHED_PAGES.includes(page)) return null;
    const activeBase: ViewProps = { ...base, isActive: true };
    switch (page) {
      case 'devices':
        return (
          <DevicesView
            {...activeBase}
            devices={listed}
            identity={selection.identity}
            avds={avds}
            sdk={sdk}
            emuNames={emulators.names}
            startingAvds={emulators.starting}
            bootingSerials={emulators.booting}
            stoppingTargets={stoppingTargets}
            known={known}
            sessions={mirror.sessions}
            onReconnect={(id) => void reconnectDevice(id)}
            onForget={(id) => void forgetDevice(id)}
            images={images}
            busy={busy}
            onSelect={setSerial}
            onRefreshAvds={() => void refreshAvds()}
            onLoadImages={() => void loadImages()}
            onStartAvd={(name, headless) => void startAvd(name, headless)}
            onStopAvd={(target, avdName) => void stopAvd(target, avdName)}
            onDisconnectDevice={(target) => void disconnectDevice(target)}
            onStopMirror={() => void toggleMirror()}
            onDeleteAvd={(name) => void deleteAvd(name)}
            onBusy={setBusy}
            onCreateAvd={(name, image, dev) => void createAvd(name, image, dev)}
            onPairWifi={() => setWifiOpen(true)}
          />
        );
      case 'catalog':
        return (
          <CatalogView
            {...activeBase}
            catalog={catalog}
            emulator={emulator}
            install={install}
            avds={avds}
            onRefreshCatalog={() => void refreshCatalog()}
            onInstall={(image) => void installImage(image)}
            onCreateAvd={(name, image, dev) => void createAvd(name, image, dev)}
          />
        );
      case 'apps':
        return <AppsView {...activeBase} onAction={pushAction} />;
      case 'intents':
        return <IntentsView {...activeBase} onAction={pushAction} />;
      case 'files':
        return <FilesView {...activeBase} onAction={pushAction} />;
      case 'snapshots':
        return <SnapshotsView {...activeBase} onAction={pushAction} />;
      case 'controls':
        return <ControlsView {...activeBase} onAction={pushAction} />;
      case 'performance':
        return <PerformanceView {...activeBase} onAction={pushAction} />;
      case 'bugs':
        return <ConnectedBugsView {...activeBase} onAction={pushAction} />;
      case 'androidauto':
        return <AndroidAutoView {...activeBase} onAction={pushAction} />;
      default:
        return null;
    }
  }

  const profileEntries = Object.entries(savedProfiles);

  return (
    <Shell
      page={page}
      onNavigate={navigateTo}
      devices={listed}
      avds={avds}
      emuNames={emulators.names}
      serial={serial}
      phone={known.find((saved) => saved.id === selection.identity)}
      info={info}
      logcatOn={streaming}
      notice={toasts[toasts.length - 1] ?? null}
      onClearNotice={clearToasts}
      toasts={toasts}
      onDismissToast={dismissToast}
      tray={capture ? <CaptureCard capture={capture} notify={notify} onClose={() => setCapture(null)} /> : null}
      titlebar={<UpdateButton update={update} onOpen={() => setSettingsOpen(true)} />}
      status={status}
      commands={commands}
      onSelectSerial={setSerial}
      onStartAvd={(name, headless) => void startAvd(name, headless)}
      onStopAvd={(target) => void stopAvd(target)}
      onDisconnectDevice={(target) => void disconnectDevice(target)}
      onPairWifi={() => setWifiOpen(true)}
      onRefreshDevices={() => void refreshDevices()}
      onWindow={(action) => void windowAction(action)}
      onOpenMcp={openMcp}
      onOpenSettings={() => setSettingsOpen(true)}
    >
      {CACHED_PAGES.map((cachedPage) => {
        if (!visitedPages.has(cachedPage) && page !== cachedPage) return null;
        const active = page === cachedPage;
        const keepCanvasWarm = !active && cachedPage === 'live' && Boolean(mirror.active?.wsUrl);
        return (
          <div
            key={cachedPage}
            className={active ? 'spa-view' : 'spa-view inactive'}
            data-active={active ? 'true' : 'false'}
            inert={!active || undefined}
            aria-hidden={!active ? 'true' : undefined}
            style={keepCanvasWarm ? { contentVisibility: 'visible' } : undefined}
          >
            {renderCachedSection(cachedPage, active)}
          </div>
        );
      })}

      {renderUncachedActivePage()}

      <McpDialog open={mcpOpen} onClose={() => setMcpOpen(false)} status={mcp} onStatus={setMcp} notify={notify} />

      <ModalSurface
        open={settingsOpen}
        onClose={() => setSettingsOpen(false)}
        ariaLabel={t('Settings')}
        className="palette set-dialog"
      >
        <div
          style={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
            padding: '10px 10px 0'
          }}
        >
          <div className="palette-group" style={{ padding: 0 }}>
            {t('Settings')}
          </div>
          <IconButton size="sm" tip={t('Close (Esc)')} aria-label={t('Close')} onClick={() => setSettingsOpen(false)}>
            <X size={14} />
          </IconButton>
        </div>

        {update ? (
          <UpdateSection update={update} recording={recording} onError={(message) => notify('error', message)} />
        ) : null}

        <div className="set-sec">
          <span className="set-label">{t('Theme')}</span>
          <SegmentedControl<ThemeMode>
            value={themeMode}
            ariaLabel={t('Theme')}
            onChange={(next) => {
              setThemeMode(next);
              setThemeModeState(next);
            }}
            options={[
              { value: 'dark', label: t('Dark'), icon: <Moon size={12} /> },
              { value: 'light', label: t('Light'), icon: <Sun size={12} /> },
              { value: 'system', label: t('System'), icon: <Monitor size={12} /> }
            ]}
          />
        </div>

        <div className="set-sec">
          <span className="set-label">{t('Language')}</span>
          <SegmentedControl<'en' | 'pt'>
            value={locale}
            ariaLabel={t('Language')}
            onChange={(next) => setLocale(next)}
            options={[
              { value: 'en', label: 'English' },
              { value: 'pt', label: 'Português' }
            ]}
          />
        </div>

        {background ? (
          <div className="set-sec">
            <span className="set-label">{t('Background')}</span>
            <Switch
              label={t('Keep running when the window closes')}
              hint={t('DroidDock stays in the system tray, so paired phones keep their connection.')}
              on={background.keepRunning}
              onToggle={(next) => void toggleKeepRunning(next)}
            />
          </div>
        ) : null}

        <div className="set-sec">
          <span className="set-label">{t('Servers')}</span>
          <div className="set-rows">
            <div className="status-row">
              <span>
                <i className={mcp?.running ? 'status-dot on' : 'status-dot off'} aria-hidden="true" />
                MCP server
              </span>
              <b className="mono">
                <span className="status-val">{mcp?.running ? t('port {port}', { port: mcp.port }) : t('off')}</span>
              </b>
            </div>
            <div className="status-row">
              <span>
                <i className={proxy?.running ? 'status-dot on' : 'status-dot off'} aria-hidden="true" />
                Proxy
              </span>
              <b className="mono">
                <span className="status-val">{proxy?.running ? t('port {port}', { port: proxy.port }) : t('off')}</span>
              </b>
            </div>
          </div>
          <div className="vw-row-flex">
            <button
              type="button"
              className="emu-btn ghost"
              onClick={() => {
                setSettingsOpen(false);
                openMcp();
              }}
            >
              <Server size={13} /> {t('MCP configuration')}
            </button>
            <button
              type="button"
              className="emu-btn ghost"
              onClick={() => {
                setSettingsOpen(false);
                navigateTo('network');
              }}
            >
              <Network size={13} /> {t('Proxy on the Network page')}
            </button>
          </div>
        </div>

        <div className="set-sec">
          <span className="set-label">{t('Logs')}</span>
          <p className="vw-note">
            {t(
              'scrcpy output and the backend notices, {n} lines buffered. Files are written to Documents\\DroidDock.',
              { n: appLogs.length }
            )}
          </p>
          <div className="vw-row-flex">
            <button
              type="button"
              className="emu-btn"
              disabled={exporting || appLogs.length === 0}
              onClick={() => void exportAppLogs()}
            >
              <Download size={13} /> {exporting ? t('Saving…') : t('Download logs')}
            </button>
            <button
              type="button"
              className="emu-btn ghost"
              disabled={appLogs.length === 0}
              onClick={() => setAppLogs([])}
            >
              <Trash2 size={13} /> {t('Clear')}
            </button>
          </div>
          <pre className="mono vw-out vw-scroll set-log-preview">
            {appLogs.length === 0 ? t('Nothing logged yet.') : appLogs.slice(-40).join('\n')}
          </pre>
        </div>

        <div className="set-sec">
          <span className="set-label">{t('Diagnostics')}</span>
          <div className="set-rows">
            <div className="status-row">
              <span>{t('ADB')}</span>
              <b className="mono">
                <span className="status-val">{adbVersion || '-'}</span>
              </b>
            </div>
            <div className="status-row" data-tip={adbPath || undefined}>
              <span>{t('Binary folder')}</span>
              <b className="mono">
                <span className="status-val">{adbPath ? adbPath.replace(/[\\/][^\\/]+$/, '') : '-'}</span>
              </b>
            </div>
            <div className="status-row">
              <span>{t('Devices')}</span>
              <b className="mono">
                <span className="status-val">{listed.length}</span>
              </b>
            </div>
          </div>
        </div>
      </ModalSurface>

      <ModalSurface
        open={profilesOpen}
        onClose={() => setProfilesOpen(false)}
        ariaLabel={t('Load mirror profile')}
        className="palette"
      >
        <div
          style={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
            padding: '10px 12px 6px'
          }}
        >
          <div className="palette-group" style={{ padding: 0 }}>
            {t('Load mirror profile')}
          </div>
          <IconButton size="sm" tip={t('Close (Esc)')} aria-label={t('Close')} onClick={() => setProfilesOpen(false)}>
            <X size={14} />
          </IconButton>
        </div>

        {profileEntries.length === 0 ? (
          <div style={{ padding: '18px 16px 20px', display: 'grid', gap: 10, justifyItems: 'center' }}>
            <p className="palette-empty" style={{ padding: 0 }}>
              {t('No saved mirror profiles yet.')}
            </p>
            <button
              type="button"
              className="emu-btn primary"
              onClick={() => {
                setProfilesOpen(false);
                void saveProfile();
              }}
            >
              <SquareStack size={13} /> {t('Save mirror profile')}
            </button>
          </div>
        ) : (
          <div className="palette-list">
            {profileEntries.map(([name, profile]) => {
              const resLabel =
                profile.maxSize === AUTO_MAX_SIZE
                  ? 'auto'
                  : profile.maxSize > 0
                    ? `${profile.maxSize}px`
                    : 'native';
              const fpsLabel = profile.maxFps > 0 ? `${profile.maxFps}fps` : 'native fps';
              return (
                <button
                  key={name}
                  type="button"
                  className="palette-item"
                  onClick={() => applySavedProfile(name, profile)}
                >
                  <SquareStack size={14} />
                  <span>{name}</span>
                  <small>
                    {resLabel}, {fpsLabel}, {profile.bitrate || '8M'}
                  </small>
                </button>
              );
            })}
          </div>
        )}
      </ModalSurface>

      <WifiPairDialog open={wifiOpen} onClose={() => setWifiOpen(false)} onPaired={() => void refreshDevices()} />
    </Shell>
  );
}

export default function App() {
  return (
    <DialogHost>
      <TipHost />
      <AppInner />
    </DialogHost>
  );
}
