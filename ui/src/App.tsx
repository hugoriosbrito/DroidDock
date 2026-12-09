/* The main window's application controller.
   Coordinates device/AVD discovery (`devices-changed` events + cached AVD names),
   the 60 FPS WebCodecs / Emulator-gRPC `<canvas>` mirror pipeline (with seamless
   Win32 HWND fallback), external `logcatStore` isolation, cached `.spa-view`
   workspaces, scoped View Transitions, 3-slot toast notifications, and Top-Layer
   `ModalSurface` dialogs. */

import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import {
  Accessibility, Bug, Car, Check, Download, FolderOpen, Gauge, Layers, Link2, Monitor, Moon, Network,
  Package, Palette, Pin, Play, RefreshCw, ScrollText, Server, Settings, Share2, Smartphone, Sparkles,
  SquareStack, Sun, Trash2, Unlink, Video, Wifi, X, Zap
} from 'lucide-react';
import Shell from './components/shell';
import type { PaletteCommand, ShellStatus } from './components/shell';
import { DialogHost, ModalSurface, useDialogs } from './components/dialog';
import { WifiPairDialog } from './components/wifipair';
import { TipHost } from './components/tip';
import {
  CopyButton, Field, getThemeMode, IconButton, SegmentedControl, setThemeMode
} from './components/kit';
import type { ThemeMode } from './components/kit';
import { sendLiveMirrorCommand } from './components/stage';
import { api } from './lib/api';
import {
  AUTO_MAX_SIZE, canUseCanvasMirror, DEFAULT_OPTIONS, PRESETS, readBounds, REPLAY_SECONDS,
  REPLAY_SEGMENT_SECONDS, resolveOptions, SHORTCUTS, windowAction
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
import type {
  AppLog, Avd, Catalog, CatalogInstallStatus, DetectedAgent, Device, DeviceInfo, EmulatorInfo, FloatCorner,
  FloatGeometry, LaunchedSession, McpStatus, McpTool, MirrorOptions, MirrorStreamInfo,
  MirrorTelemetry, NoticeTone, Page, ProxyStatus, ReplayClip, ReplayStatus, SdkStatus,
  ToastItem, ViewProps
} from './lib/types';

const CACHED_PAGES: readonly Page[] = ['live', 'design', 'accessibility', 'logcat', 'network'];

function sameDevices(a: Device[], b: Device[]): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i += 1) {
    if (
      a[i].serial !== b[i].serial ||
      a[i].state !== b[i].state ||
      a[i].model !== b[i].model ||
      a[i].transport !== b[i].transport
    ) {
      return false;
    }
  }
  return true;
}

/** Isolated logcat leaf wrappers so `AppInner`, `Shell`, and `LiveView` never
    re-render when `logcat-batch` events arrive at high frequency. */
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

  /* ------------------------------------------------------------ discovery */
  const [devices, setDevices] = useState<Device[]>([]);
  const [avds, setAvds] = useState<Avd[]>([]);
  const [emuNames, setEmuNames] = useState<Record<string, string>>({});
  const emuFetchedRef = useRef<Set<string>>(new Set());
  const readyEmusRef = useRef<Set<string>>(new Set());
  const [bootingSerials, setBootingSerials] = useState<ReadonlySet<string>>(new Set());
  const [startingAvds, setStartingAvds] = useState<ReadonlySet<string>>(new Set());
  const [stoppingTargets, setStoppingTargets] = useState<ReadonlySet<string>>(new Set());
  const stoppingInFlightRef = useRef<Set<string>>(new Set());
  const stoppingMirrorRef = useRef(false);
  const [sdk, setSdk] = useState<SdkStatus | null>(null);
  const [images, setImages] = useState<string[]>([]);
  const [busy, setBusy] = useState('');
  const [page, setPage] = useState<Page>('devices');
  const [visitedPages, setVisitedPages] = useState<ReadonlySet<Page>>(() => new Set<Page>(['devices']));
  const [serial, setSerial] = useState('');
  const [info, setInfo] = useState<DeviceInfo | null>(null);

  /* --------------------------------------------------------------- toasts */
  const [toasts, setToasts] = useState<ToastItem[]>([]);
  const toastSeqRef = useRef(1);

  /* --------------------------------------------------------------- mirror */
  const [options, setOptions] = useState<MirrorOptions>(DEFAULT_OPTIONS);
  const [mirroring, setMirroring] = useState(false);
  const [canvasStream, setCanvasStream] = useState<MirrorStreamInfo | null>(null);
  const [launched, setLaunched] = useState<LaunchedSession | null>(null);
  const [recording, setRecording] = useState(false);
  const [recordPath, setRecordPath] = useState('');
  const [replay, setReplay] = useState<ReplayStatus | null>(null);
  const [replayClip, setReplayClip] = useState<ReplayClip | null>(null);
  const [replayBusy, setReplayBusy] = useState(false);
  const [floatNote, setFloatNote] = useState('');
  const mirrorRef = useRef<HTMLDivElement | null>(null);

  /* --------------------------------------------------------------- logcat */
  const [paused, setPaused] = useState(false);
  const [streaming, setStreaming] = useState(false);

  /* --------------------------------------------------------------- status */
  const [adbVersion, setAdbVersion] = useState('');
  const [adbPath, setAdbPath] = useState('');
  const [mcp, setMcp] = useState<McpStatus | null>(null);
  const [proxy, setProxy] = useState<ProxyStatus | null>(null);
  const [appLogs, setAppLogs] = useState<string[]>([]);

  /* --------------------------------------------------- modals & settings */
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [themeMode, setThemeModeState] = useState<ThemeMode>(() => getThemeMode());
  const [exporting, setExporting] = useState(false);
  const [wifiOpen, setWifiOpen] = useState(false);
  const [profilesOpen, setProfilesOpen] = useState(false);
  const [savedProfiles, setSavedProfiles] = useState<Record<string, MirrorOptions>>({});

  /* -------------------------------------------------------------- catalog */
  const [catalog, setCatalog] = useState<Catalog | null>(null);
  const [emulator, setEmulator] = useState<EmulatorInfo | null>(null);
  const [install, setInstall] = useState<CatalogInstallStatus | null>(null);

  /* --------------------------------------------------------- bug timeline */
  const [actions, setActions] = useState<string[]>([]);

  /* ------------------------------------------------------------ mcp modal */
  const [mcpOpen, setMcpOpen] = useState(false);
  const [mcpSnippet, setMcpSnippet] = useState('');
  const [mcpTools, setMcpTools] = useState<McpTool[]>([]);
  const [mcpAgents, setMcpAgents] = useState<DetectedAgent[]>([]);
  const [mcpAgentBusy, setMcpAgentBusy] = useState('');
  const [mcpPort, setMcpPort] = useState(8765);
  const [mcpToken, setMcpToken] = useState('');
  const [mcpToolQuery, setMcpToolQuery] = useState('');

  const pageRef = useRef(page);
  pageRef.current = page;
  const mirroringRef = useRef(mirroring);
  mirroringRef.current = mirroring;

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
        notify('error', `${label}: ${String(issue)}`);
        return null;
      } finally {
        setBusy('');
      }
    },
    [notify]
  );

  /* Only park the native HWND when using the fallback Win32 embedded surface. */
  useEffect(() => {
    if (page === 'live' || !mirroring || canvasStream?.wsUrl) return;
    void api.setMirrorBounds({ x: 0, y: 0, width: 2, height: 2, visible: false, rounded: false });
  }, [page, mirroring, canvasStream?.wsUrl]);

  /* ------------------------------------------------------------ discovery */

  const applyDeviceList = useCallback((list: Device[]) => {
    setDevices((prev) => (sameDevices(prev, list) ? prev : list));
    setSerial((current) => {
      if (current && list.some((device) => device.serial === current)) return current;
      const online = list.find((device) => device.state === 'device');
      return online ? online.serial : list.length > 0 ? list[0].serial : '';
    });
  }, []);

  const devicesError = useRef('');
  const refreshDevices = useCallback(async () => {
    try {
      const list = await api.listDevices();
      applyDeviceList(list);
      devicesError.current = '';
    } catch (issue) {
      const message = `adb devices: ${String(issue)}`;
      if (devicesError.current !== message) {
        devicesError.current = message;
        notify('error', message);
      }
    }
  }, [applyDeviceList, notify]);

  const refreshAvds = useCallback(async () => {
    try {
      setAvds(await api.listAvds());
    } catch (issue) {
      notify('error', `AVDs: ${String(issue)}`);
    }
  }, [notify]);

  const loadImages = useCallback(async () => {
    try {
      setImages(await api.listSystemImages());
    } catch (issue) {
      notify('error', t('System images: {error}', { error: String(issue) }));
    }
  }, [notify, t]);

  const refreshCatalog = useCallback(async () => {
    try {
      const [list, emu] = await Promise.all([api.catalogList(), api.emulatorInfo()]);
      setCatalog(list);
      setEmulator(emu);
    } catch (issue) {
      notify('error', `Catalog: ${String(issue)}`);
    }
  }, [notify]);

  useEffect(() => {
    void refreshDevices();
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
  }, [refreshDevices, refreshAvds, loadImages]);

  /* Defer expensive remote `sdkmanager --list` catalog query until user opens Catalog. */
  useEffect(() => {
    if (page === 'catalog' && !catalog) {
      void refreshCatalog();
    }
  }, [page, catalog, refreshCatalog]);

  /* Fallback poll widened to 15s because `devices-changed` pushes updates live. */
  useEffect(() => {
    const timer = window.setInterval(() => {
      void refreshDevices();
    }, 15000);
    return () => window.clearInterval(timer);
  }, [refreshDevices]);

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

  /* Resolve `emu avd name` ONCE per running emulator serial (cached in `emuFetchedRef`)
     instead of spawning `adb emu avd name` on every discovery tick! */
  useEffect(() => {
    const activeEmuSerials = new Set(
      devices
        .filter((device) => device.serial.startsWith('emulator-'))
        .map((device) => device.serial)
    );

    /* Prune disconnected emulators so recycled `emulator-5554` ports re-resolve. */
    let prunedAny = false;
    for (const cached of Array.from(emuFetchedRef.current)) {
      if (!activeEmuSerials.has(cached)) {
        emuFetchedRef.current.delete(cached);
        prunedAny = true;
      }
    }
    if (prunedAny) {
      setEmuNames((current) => {
        const next: Record<string, string> = {};
        for (const [k, v] of Object.entries(current)) {
          if (activeEmuSerials.has(k)) next[k] = v;
        }
        return next;
      });
    }

    const unfetched = devices
      .filter(
        (device) =>
          device.serial.startsWith('emulator-') &&
          device.state === 'device' &&
          !emuFetchedRef.current.has(device.serial)
      )
      .map((device) => device.serial);

    if (unfetched.length === 0) return;

    let alive = true;
    void Promise.all(
      unfetched.map(async (target) => {
        try {
          return [target, await api.avdName(target)] as const;
        } catch {
          return [target, ''] as const;
        }
      })
    ).then((entries) => {
      if (!alive) return;
      setEmuNames((current) => {
        let changed = false;
        const next = { ...current };
        for (const [key, value] of entries) {
          const clean = value.trim();
          if (clean) {
            emuFetchedRef.current.add(key);
            if (next[key] !== clean) {
              next[key] = clean;
              changed = true;
            }
          }
        }
        return changed ? next : current;
      });
    });

    return () => {
      alive = false;
    };
  }, [devices]);

  useEffect(() => {
    const activeEmuSerials = new Set(
      devices
        .filter((device) => device.serial.startsWith('emulator-'))
        .map((device) => device.serial)
    );
    for (const ready of Array.from(readyEmusRef.current)) {
      if (!activeEmuSerials.has(ready)) {
        readyEmusRef.current.delete(ready);
      }
    }

    const pending = devices
      .filter(
        (device) =>
          device.serial.startsWith('emulator-') &&
          !readyEmusRef.current.has(device.serial) &&
          !stoppingTargets.has(device.serial)
      );

    if (pending.length === 0) {
      setBootingSerials((current) => (current.size === 0 ? current : new Set()));
      return;
    }

    /* Mark any newly discovered emulator as booting until Android confirms `sys.boot_completed=1`. */
    setBootingSerials((current) => {
      const next = new Set(pending.map((d) => d.serial));
      if (next.size === current.size && [...next].every((s) => current.has(s))) return current;
      return next;
    });

    let alive = true;
    let timer = 0;

    const checkBoot = async () => {
      if (!alive) return;
      const stillBooting: string[] = [];
      const justFinished: string[] = [];

      await Promise.all(
        pending.map(async (device) => {
          if (device.state !== 'device') {
            stillBooting.push(device.serial);
            return;
          }
          try {
            const booted = await api.emulatorBootCompleted(device.serial);
            if (booted) {
              readyEmusRef.current.add(device.serial);
              justFinished.push(device.serial);
            } else {
              stillBooting.push(device.serial);
            }
          } catch {
            stillBooting.push(device.serial);
          }
        })
      );

      if (!alive) return;
      setBootingSerials((current) => {
        const next = new Set(stillBooting);
        if (next.size === current.size && [...next].every((s) => current.has(s))) return current;
        return next;
      });

      if (justFinished.length > 0) {
        for (const s of justFinished) {
          const resolvedName = emuNames[s] || '';
          if (resolvedName) {
            setStartingAvds((current) => {
              if (!current.has(resolvedName)) return current;
              const next = new Set(current);
              next.delete(resolvedName);
              return next;
            });
            notify('success', t('{name} is ready.', { name: resolvedName }));
          }
        }
        void refreshDevices();
      }

      if (alive && stillBooting.length > 0) {
        timer = window.setTimeout(() => void checkBoot(), 1200);
      }
    };

    void checkBoot();
    return () => {
      alive = false;
      if (timer) window.clearTimeout(timer);
    };
  }, [devices, emuNames, notify, refreshDevices, stoppingTargets, t]);

  /* Clear stopping markers once `stop_avd` finished and the emulator is gone from `adb devices`. */
  useEffect(() => {
    if (stoppingTargets.size === 0) return;
    const activeSerials = new Set(devices.map((d) => d.serial));
    const activeNames = new Set(Object.values(emuNames).filter(Boolean));
    setStoppingTargets((current) => {
      let changed = false;
      const next = new Set<string>();
      for (const item of current) {
        if (stoppingInFlightRef.current.has(item)) {
          next.add(item);
          continue;
        }
        const stillPresent = item.startsWith('emulator-')
          ? activeSerials.has(item)
          : activeNames.has(item);
        if (stillPresent) next.add(item);
        else changed = true;
      }
      return changed ? next : current;
    });
  }, [devices, emuNames, stoppingTargets.size]);

  useEffect(() => {
    if (startingAvds.size === 0) return;
    const readyNames = new Set(
      Object.entries(emuNames)
        .filter(([emuSerial]) => readyEmusRef.current.has(emuSerial) && !bootingSerials.has(emuSerial))
        .map(([, name]) => name)
    );
    if (readyNames.size === 0) return;
    setStartingAvds((current) => {
      const next = new Set([...current].filter((name) => !readyNames.has(name)));
      if (next.size === current.size) return current;
      for (const name of current) {
        if (!next.has(name)) {
          notify('success', t('{name} is ready.', { name }));
        }
      }
      return next;
    });
  }, [emuNames, bootingSerials, startingAvds.size, notify, t]);

  /* --------------------------------------------------------------- events */

  useEffect(() => {
    const stops: (() => void)[] = [];
    let disposed = false;
    const keep = (unlisten: () => void) => {
      if (disposed) unlisten();
      else stops.push(unlisten);
    };

    void listen<Device[]>('devices-changed', (event) => {
      if (Array.isArray(event.payload)) {
        applyDeviceList(event.payload);
      }
    })
      .then(keep)
      .catch(() => {});

    void listen<MirrorTelemetry>('mirror-telemetry', (event) => {
      const payload = event.payload;
      if (!payload) return;
      if (payload.owner && payload.owner !== 'main') return;
      if (stoppingMirrorRef.current && payload.running) return;
      setMirroring(Boolean(payload.running));
      if (!payload.running) {
        setCanvasStream(null);
      }
    })
      .then(keep)
      .catch(() => {});

    void listen<unknown>('mirror-stopped', (event) => {
      const owner = typeof event.payload === 'string' ? event.payload : '';
      if (owner && owner !== 'main') return;
      setMirroring(false);
      setCanvasStream(null);
    })
      .then(keep)
      .catch(() => {});

    void listen<{ name?: string; message?: string }>('emulator-start-failed', (event) => {
      const payload = event.payload;
      if (!payload) return;
      if (payload.name) {
        setStartingAvds((current) => {
          if (!current.has(payload.name!)) return current;
          const next = new Set(current);
          next.delete(payload.name!);
          return next;
        });
      }
      notify('error', payload.message || t('Could not start the emulator.'));
    })
      .then(keep)
      .catch(() => {});

    void listen<AppLog>('scrcpy-log', (event) => {
      const entry = event.payload;
      const message = typeof entry === 'string' ? entry : entry?.message ?? '';
      if (!message) return;
      const level = typeof entry === 'string' ? 'info' : entry.level ?? 'info';
      const stamp = typeof entry === 'string' ? '' : entry.timestamp ?? '';
      setAppLogs((previous) => [...previous, `${stamp} [${level}] ${message}`.trim()].slice(-2000));
    })
      .then(keep)
      .catch(() => {});

    return () => {
      disposed = true;
      for (const stop of stops) stop();
    };
  }, [applyDeviceList, notify]);

  /* Calm background sync for recording, replay, MCP, and Proxy status. */
  useEffect(() => {
    const syncOnce = () => {
      void api.mirrorRunning().then((running) => {
        if (stoppingMirrorRef.current && running) return;
        setMirroring(running);
        if (!running) setCanvasStream(null);
      }).catch(() => {});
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
    if (!mirroring) setLaunched(null);
  }, [mirroring]);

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
              next.ok ? t('Image installed.') : t('Failed: {line}', { line: next.lastLine })
            );
            void refreshCatalog();
          }
        })
        .catch(() => setInstall(null));
    }, 1500);
    return () => window.clearInterval(poll);
  }, [install?.running, notify, refreshCatalog, t]);

  /* --------------------------------------------------------------- mirror */

  const starting = useRef(false);

  const beginMirror = useCallback(
    async (override?: MirrorOptions) => {
      if (!serial) {
        notify('error', t('Select a device before starting the mirror.'));
        return;
      }
      const chosen = override ?? options;
      const frame = mirrorRef.current?.getBoundingClientRect() ?? null;
      const effectiveViewport =
        frame && frame.width > 8 && frame.height > 8 ? frame : { width: 420, height: 900 };
      const launch = resolveOptions(chosen, effectiveViewport);

      /* Primary 60 FPS WebCodecs / Emulator-gRPC OffscreenCanvas pipeline. */
      if (canUseCanvasMirror(chosen, serial)) {
        const dpr = window.devicePixelRatio || 1;
        const maxWidth = Math.max(320, Math.round(effectiveViewport.width * dpr * 1.05));
        const maxHeight = Math.max(320, Math.round(effectiveViewport.height * dpr * 1.05));
        try {
          setBusy(
            bootingSerials.has(serial)
              ? t('Waiting for the emulator to finish starting…')
              : t('Start mirror')
          );
          const stream = await api.startCanvasMirror(serial, launch, maxWidth, maxHeight);
          setCanvasStream(stream);
          setMirroring(true);
          pushAction(`mirror start ${serial} (${stream.mode})`);
          setLaunched({
            requested: chosen.maxSize,
            applied: launch.maxSize,
            renderDriver: chosen.renderDriver,
            renderFit: chosen.renderFit
          });
          setFloatNote('');
          if (pageRef.current !== 'live') navigateTo('live');
          return;
        } catch (canvasErr) {
          console.warn('start_canvas_mirror failed, falling back to start_mirror:', canvasErr);
          setCanvasStream(null);
        } finally {
          setBusy('');
        }
      }

      /* Fallback Win32 HWND / Detached Floating PiP window. */
      if (chosen.maxSize === AUTO_MAX_SIZE && (!frame || frame.width < 8)) {
        notify('error', t('Open the Live page so the automatic mirror can measure the screen.'));
        return;
      }
      const bounds = readBounds(mirrorRef.current, pageRef.current === 'live');
      const done = await guard(t('Start mirror'), () => api.startMirror(serial, launch, bounds));
      if (done !== null) {
        setCanvasStream(null);
        setMirroring(true);
        pushAction(`mirror start ${serial}${chosen.floating ? ` (${t('floating')})` : ''}`);
        setLaunched({
          requested: chosen.maxSize,
          applied: launch.maxSize,
          renderDriver: chosen.renderDriver,
          renderFit: chosen.renderFit
        });
        setFloatNote('');
      }
    },
    [bootingSerials, guard, navigateTo, notify, options, pushAction, serial, t]
  );

  const toggleMirror = useCallback(async () => {
    if (starting.current) return;
    if (mirroring) {
      stoppingMirrorRef.current = true;
      setMirroring(false);
      setCanvasStream(null);
      try {
        const stopped = await guard(t('Stop mirror'), () => api.stopMirror());
        if (stopped !== null) {
          pushAction('mirror stop');
        }
      } finally {
        window.setTimeout(() => {
          stoppingMirrorRef.current = false;
        }, 600);
      }
      return;
    }
    starting.current = true;
    try {
      await beginMirror();
    } finally {
      starting.current = false;
    }
  }, [beginMirror, guard, mirroring, pushAction, t]);

  const retryMirror = useCallback(async () => {
    if (starting.current) return;
    if (options.floating && options.maxSize === AUTO_MAX_SIZE && !mirrorRef.current) {
      notify('error', t('Open the Live page so the automatic mirror can measure the screen.'));
      return;
    }
    starting.current = true;
    try {
      const stopped = await guard(t('Restart mirror'), () => api.stopMirror());
      if (stopped !== null) {
        setMirroring(false);
        setCanvasStream(null);
        pushAction('mirror stop');
      }
      await beginMirror();
    } finally {
      starting.current = false;
    }
  }, [beginMirror, guard, notify, options.floating, options.maxSize, pushAction, t]);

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

  const applyWithRestart = useCallback(
    async (next: MirrorOptions, why: string) => {
      if (starting.current) return;
      pushAction(why);
      if (!mirroring) return;
      starting.current = true;
      try {
        await guard(t('Restart mirror'), () => api.stopMirror());
        setMirroring(false);
        setCanvasStream(null);
        await beginMirror(next);
      } finally {
        starting.current = false;
      }
    },
    [beginMirror, guard, mirroring, pushAction, t]
  );

  const toggleFloating = useCallback(
    (floating: boolean) => {
      const next = { ...options, floating };
      setOptions(next);
      void applyWithRestart(next, `floating ${floating ? 'on' : 'off'}`);
    },
    [applyWithRestart, options]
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
        setFloatNote(applied.layered ? '' : t('The window refused WS_EX_LAYERED: opacity stayed at 100%.'));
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

  /* -------------------------------------------------------------- replay -- */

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
            t('Buffer active: {secs}s segments, {size} ({ffmpeg}).', {
              secs: status.segmentSeconds,
              size: size || t('native resolution'),
              ffmpeg: status.ffmpeg
            })
          );
        }
      } catch (error) {
        notify('error', t('Replay: {error}', { error: String(error) }));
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
      notify(
        'success',
        t('{secs}s replay saved to {path}', { secs: clip.seconds.toFixed(1), path: clip.path })
      );
    } catch (error) {
      notify('error', t('Save replay: {error}', { error: String(error) }));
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
      notify('success', t('Screenshot saved to {path}', { path }));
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
        if (typeof path === 'string' && path) setRecordPath(path);
        pushAction('record stop');
      }
      return;
    }
    const started = await guard(t('Record'), () => api.startRecord(serial));
    if (typeof started === 'string') {
      setRecording(true);
      setRecordPath('');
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
      /* `<1ms` direct WebSocket hardware key path when canvas stream is live. */
      if (mirroring && canvasStream?.wsUrl && sendLiveMirrorCommand(key)) {
        pushAction(`key ${key}`);
        return;
      }
      const sent = await guard(t('Key {key}', { key }), () => api.sendKey(serial, key));
      if (sent !== null) pushAction(`key ${key}`);
    },
    [canvasStream?.wsUrl, guard, mirroring, pushAction, serial, t]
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
      notify('warn', t('Wi-Fi connection cancelled: no address given.'));
      return;
    }
    const out = await guard(t('Connect Wi-Fi'), () => api.connectWifi(serial, address));
    if (typeof out === 'string') {
      notify('success', out || t('Connection requested to {address}', { address }));
      void refreshDevices();
    }
  }, [dialogs, guard, notify, refreshDevices, serial, t]);

  /* -------------------------------------------------------------- logcat */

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

  /* -------------------------------------------------------- sdk / avds */

  const startAvd = useCallback(
    async (name: string, headless = true) => {
      /* Respond immediately on click so the row enters its booting state at 0 ms. */
      setStartingAvds((current) => new Set(current).add(name));
      navigateTo('devices');
      try {
        await api.startAvd(name, headless, 'host');
        notify('info', t('Starting {name}… This may take a few seconds.', { name }));
        window.setTimeout(() => {
          setStartingAvds((current) => {
            if (!current.has(name)) return current;
            const next = new Set(current);
            next.delete(name);
            return next;
          });
        }, 120_000);
        window.setTimeout(() => void refreshDevices(), 2000);
        window.setTimeout(() => void refreshDevices(), 5000);
      } catch (issue) {
        setStartingAvds((current) => {
          if (!current.has(name)) return current;
          const next = new Set(current);
          next.delete(name);
          return next;
        });
        notify('error', String(issue));
      }
    },
    [navigateTo, notify, refreshDevices, t]
  );

  const stopAvd = useCallback(
    async (target: string, avdName?: string) => {
      const resolvedName =
        avdName ||
        emuNames[target] ||
        (!target.startsWith('emulator-') ? target : '');

      stoppingInFlightRef.current.add(target);
      if (resolvedName) stoppingInFlightRef.current.add(resolvedName);
      setStoppingTargets((current) => {
        const next = new Set(current);
        next.add(target);
        if (resolvedName) next.add(resolvedName);
        return next;
      });
      setBootingSerials((current) => {
        if (!current.has(target)) return current;
        const next = new Set(current);
        next.delete(target);
        return next;
      });
      if (resolvedName) {
        setStartingAvds((current) => {
          if (!current.has(resolvedName)) return current;
          const next = new Set(current);
          next.delete(resolvedName);
          return next;
        });
      }

      try {
        await api.stopAvd(target, resolvedName || undefined);
        stoppingInFlightRef.current.delete(target);
        if (resolvedName) stoppingInFlightRef.current.delete(resolvedName);
        notify('info', t('Emulator {name} stopped.', { name: resolvedName || target }));
        /* If it was cancelled before ADB ever registered it, clear the badge cleanly now. */
        if (!target.startsWith('emulator-')) {
          setStoppingTargets((current) => {
            const next = new Set(current);
            next.delete(target);
            if (resolvedName) next.delete(resolvedName);
            return next;
          });
        }
        window.setTimeout(() => void refreshDevices(), 500);
        window.setTimeout(() => void refreshDevices(), 1500);
        window.setTimeout(() => void refreshDevices(), 3000);
        window.setTimeout(() => {
          setStoppingTargets((current) => {
            if (!current.has(target) && !(resolvedName && current.has(resolvedName))) return current;
            const next = new Set(current);
            next.delete(target);
            if (resolvedName) next.delete(resolvedName);
            return next;
          });
        }, 6000);
      } catch (issue) {
        stoppingInFlightRef.current.delete(target);
        if (resolvedName) stoppingInFlightRef.current.delete(resolvedName);
        setStoppingTargets((current) => {
          const next = new Set(current);
          next.delete(target);
          if (resolvedName) next.delete(resolvedName);
          return next;
        });
        notify('error', `${t('Stop emulator')}: ${String(issue)}`);
      }
    },
    [emuNames, notify, refreshDevices, t]
  );

  const disconnectDevice = useCallback(
    async (target: string) => {
      if (!target) return;
      stoppingInFlightRef.current.add(target);
      setStoppingTargets((current) => new Set(current).add(target));
      if (target === serial && mirroring) {
        stoppingMirrorRef.current = true;
        setMirroring(false);
        setCanvasStream(null);
        window.setTimeout(() => {
          stoppingMirrorRef.current = false;
        }, 600);
      }
      try {
        await api.wifiDisconnect(target);
        notify('info', t('Device disconnected.'));
        void refreshDevices();
        window.setTimeout(() => void refreshDevices(), 600);
      } catch (issue) {
        notify('error', `${t('Disconnect')}: ${String(issue)}`);
      } finally {
        stoppingInFlightRef.current.delete(target);
        window.setTimeout(() => {
          setStoppingTargets((current) => {
            if (!current.has(target)) return current;
            const next = new Set(current);
            next.delete(target);
            return next;
          });
        }, 400);
      }
    },
    [mirroring, notify, refreshDevices, serial, t]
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
        notify('info', t('Download started: {image}', { image }));
        setInstall({ running: true, image, progress: 0, lastLine: out, finished: false, ok: false, log: [] });
      }
    },
    [guard, notify, t]
  );

  /* ------------------------------------------------------------- profiles */

  const saveProfile = useCallback(async () => {
    const name = await dialogs.prompt(t('Mirror profile name'));
    if (!name) {
      notify('warn', t('Profile not saved: no name given.'));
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
      notify('error', t('Profiles: {error}', { error: String(issue) }));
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

  /* ------------------------------------------------------------- mcp pane */

  const openMcp = useCallback(async () => {
    setMcpOpen(true);
    try {
      const [snippet, tools, detected] = await Promise.all([
        api.mcpConfigSnippet(),
        api.mcpListTools(),
        api.mcpDetectAgents().catch(() => [] as DetectedAgent[])
      ]);
      setMcpSnippet(snippet);
      setMcpTools(tools);
      setMcpAgents(detected);
    } catch (issue) {
      setMcpSnippet('');
      setMcpTools([]);
      notify('error', `MCP: ${String(issue)}`);
    }
  }, [notify]);

  const connectMcpAgent = useCallback(
    async (agent: DetectedAgent, installSkill = true) => {
      setMcpAgentBusy(agent.id);
      try {
        const effectivePort = mcp?.running ? mcp.port : mcpPort;
        const effectiveToken = mcpToken.trim() || undefined;
        const res = await api.mcpConnectAgent(agent.id, effectivePort, effectiveToken, installSkill);
        setMcpAgents((prev) => prev.map((item) => (item.id === res.agent.id ? res.agent : item)));
        notify('success', res.message);
      } catch (issue) {
        notify('error', `${agent.name}: ${String(issue)}`);
      } finally {
        setMcpAgentBusy('');
      }
    },
    [mcp, mcpPort, mcpToken, notify]
  );

  const disconnectMcpAgent = useCallback(
    async (agent: DetectedAgent) => {
      setMcpAgentBusy(agent.id);
      try {
        const res = await api.mcpDisconnectAgent(agent.id, true);
        setMcpAgents((prev) => prev.map((item) => (item.id === res.agent.id ? res.agent : item)));
        notify('info', res.message);
      } catch (issue) {
        notify('error', `${agent.name}: ${String(issue)}`);
      } finally {
        setMcpAgentBusy('');
      }
    },
    [notify]
  );

  const installMcpAgentSkill = useCallback(
    async (agent: DetectedAgent) => {
      setMcpAgentBusy(`skill:${agent.id}`);
      try {
        const res = await api.mcpInstallAgentSkill(agent.id);
        setMcpAgents((prev) => prev.map((item) => (item.id === res.agent.id ? res.agent : item)));
        notify('success', res.message);
      } catch (issue) {
        notify('error', `${agent.name}: ${String(issue)}`);
      } finally {
        setMcpAgentBusy('');
      }
    },
    [notify]
  );

  const connectAllMcpAgents = useCallback(async () => {
    const targets = mcpAgents.filter((a) => a.detected && (!a.mcpConnected || !a.skillInstalled));
    if (targets.length === 0) return;
    setMcpAgentBusy('__all__');
    try {
      const effectivePort = mcp?.running ? mcp.port : mcpPort;
      const effectiveToken = mcpToken.trim() || undefined;
      let okCount = 0;
      for (const agent of targets) {
        try {
          await api.mcpConnectAgent(agent.id, effectivePort, effectiveToken, true);
          okCount += 1;
        } catch (issue) {
          notify('error', `${agent.name}: ${String(issue)}`);
        }
      }
      const refreshed = await api.mcpDetectAgents().catch(() => mcpAgents);
      setMcpAgents(refreshed);
      if (okCount > 0) {
        notify('success', t('{n} agents configured (MCP + skill).', { n: okCount }));
      }
    } finally {
      setMcpAgentBusy('');
    }
  }, [mcp, mcpAgents, mcpPort, mcpToken, notify, t]);

  const toggleMcp = useCallback(async () => {
    const next = mcp?.running
      ? await guard(t('Stop MCP'), () => api.mcpStop())
      : await guard(t('Start MCP'), () => api.mcpStart(mcpPort, mcpToken.trim() || undefined));
    if (next) {
      setMcp(next as McpStatus);
      setMcpSnippet(await api.mcpConfigSnippet().catch(() => ''));
    }
  }, [guard, mcp, mcpPort, mcpToken, t]);

  const exportAppLogs = useCallback(async () => {
    setExporting(true);
    try {
      const path = await api.exportAppLog(appLogs, 'droiddock-app');
      notify('success', t('Logs saved to {path}', { path }));
    } catch (issue) {
      notify('error', t('Export logs: {error}', { error: String(issue) }));
    } finally {
      setExporting(false);
    }
  }, [appLogs, notify, t]);

  /* ------------------------------------------------------------- shortcuts */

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

  /* -------------------------------------------------------------- palette */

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
      { id: 'mcp', group: serversGroup, label: t('MCP: configuration and tools'), icon: Server, run: () => void openMcp() },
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
          notify('info', t('Preset applied: {name}', { name: t(name) }));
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

  /* ---------------------------------------------------------------- status */

  const status = useMemo<ShellStatus>(
    () => ({
      ready: Boolean(adbVersion),
      adbVersion,
      adbPath,
      mcp,
      proxy,
      recording,
      mirroring,
      deviceCount: devices.length
    }),
    [adbVersion, adbPath, devices.length, mcp, mirroring, proxy, recording]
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
            canvasStream={canvasStream}
            recording={recording}
            recordPath={recordPath}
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
            launched={launched}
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
            devices={devices}
            avds={avds}
            sdk={sdk}
            emuNames={emuNames}
            startingAvds={startingAvds}
            bootingSerials={bootingSerials}
            stoppingTargets={stoppingTargets}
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
      devices={devices}
      avds={avds}
      emuNames={emuNames}
      serial={serial}
      info={info}
      logcatOn={streaming}
      notice={toasts[toasts.length - 1] ?? null}
      onClearNotice={clearToasts}
      toasts={toasts}
      onDismissToast={dismissToast}
      status={status}
      commands={commands}
      onSelectSerial={setSerial}
      onStartAvd={(name, headless) => void startAvd(name, headless)}
      onStopAvd={(target) => void stopAvd(target)}
      onDisconnectDevice={(target) => void disconnectDevice(target)}
      onPairWifi={() => setWifiOpen(true)}
      onRefreshDevices={() => void refreshDevices()}
      onWindow={(action) => void windowAction(action)}
      onOpenMcp={() => void openMcp()}
      onOpenSettings={() => setSettingsOpen(true)}
    >
      {CACHED_PAGES.map((cachedPage) => {
        if (!visitedPages.has(cachedPage) && page !== cachedPage) return null;
        const active = page === cachedPage;
        /* Keep active canvas mirror composited off-screen when user switches to
           `Design` or `Accessibility` so `captureLiveMirrorDataUrl()` stays live! */
        const keepCanvasWarm = !active && cachedPage === 'live' && mirroring && Boolean(canvasStream?.wsUrl);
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

      <ModalSurface
        open={mcpOpen}
        onClose={() => setMcpOpen(false)}
        ariaLabel={t('MCP server')}
        className="palette mcp-dialog"
      >
        <div className="mcp-head">
          <div className="mcp-head-title">
            <h2>{t('MCP server')}</h2>
            <span className={mcp?.running ? 'mcp-state on' : 'mcp-state'}>
              {mcp?.running ? t('running, {n} reqs', { n: mcp.requests ?? 0 }) : t('stopped')}
            </span>
            <span className="mcp-meta-pill">
              {mcp?.authRequired ? t('bearer auth') : t('no auth')}
            </span>
            {mcp?.running ? <span className="mcp-meta-pill mono">{mcp.uptimeSeconds ?? 0}s</span> : null}
          </div>
          <IconButton size="sm" tip={t('Close (Esc)')} aria-label={t('Close')} onClick={() => setMcpOpen(false)}>
            <X size={14} />
          </IconButton>
        </div>

        <div className="mcp-url">
          <span className="mono">{mcp?.endpoint || `http://127.0.0.1:${mcpPort}/mcp`}</span>
          <CopyButton
            size="sm"
            value={mcp?.endpoint || `http://127.0.0.1:${mcpPort}/mcp`}
            tip={t('Copy URL')}
          />
        </div>

        <div className="mcp-config">
          <Field label={t('Port')} className="mcp-port-field">
            <input
              type="number"
              min={1}
              max={65535}
              value={mcpPort}
              disabled={mcp?.running}
              onChange={(event) => setMcpPort(Number(event.target.value) || 0)}
            />
          </Field>
          <Field label={t('Bearer token (optional)')} className="mcp-token-field">
            <div className="mcp-token-row">
              <input
                type="text"
                className="mono"
                value={mcpToken}
                disabled={mcp?.running}
                placeholder={t('empty = no auth')}
                onChange={(event) => setMcpToken(event.target.value)}
              />
              <button
                type="button"
                className="emu-btn"
                disabled={mcp?.running}
                onClick={() => setMcpToken(crypto.randomUUID().replace(/-/g, ''))}
              >
                {t('Generate')}
              </button>
            </div>
          </Field>
        </div>

        <div className="mcp-actions">
          <button
            type="button"
            className={mcp?.running ? 'emu-btn danger' : 'emu-btn primary'}
            onClick={() => void toggleMcp()}
          >
            {mcp?.running ? t('Stop server') : t('Start server')}
          </button>
          <CopyButton value={mcpSnippet} label={t('Copy snippet')} />
          <button type="button" className="emu-btn ghost" onClick={() => void openMcp()}>
            <RefreshCw size={13} /> {t('Reload')}
          </button>
        </div>

        <section className="mcp-agents-section" aria-label={t('Detected agents')}>
          <div className="mcp-agents-head">
            <span className="palette-group">
              {t('Detected agents ({n})', { n: mcpAgents.filter((a) => a.detected).length })}
            </span>
            {mcpAgents.some((a) => a.detected && (!a.mcpConnected || !a.skillInstalled)) ? (
              <button
                type="button"
                className="emu-btn sm primary"
                disabled={!!mcpAgentBusy}
                onClick={() => void connectAllMcpAgents()}
              >
                <Link2 size={12} /> {t('Connect all')}
              </button>
            ) : null}
          </div>

          {mcpAgents.filter((a) => a.detected).length === 0 ? (
            <p className="vw-note">{t('No supported local agents detected on this PC.')}</p>
          ) : (
            <div className="mcp-agents-list">
              {mcpAgents
                .filter((a) => a.detected)
                .map((agent) => {
                  const fullyConnected = agent.mcpConnected && agent.skillInstalled;
                  const rowBusy =
                    mcpAgentBusy === '__all__' ||
                    mcpAgentBusy === agent.id ||
                    mcpAgentBusy === `skill:${agent.id}`;
                  return (
                    <div className="mcp-agent-row" key={agent.id} data-tip={agent.configPath}>
                      <div className="mcp-agent-info">
                        <b>{agent.name}</b>
                        <div className="mcp-agent-badges">
                          <span className={agent.mcpConnected ? 'mcp-agent-tag on' : 'mcp-agent-tag'}>
                            {agent.mcpConnected ? t('MCP connected') : t('MCP off')}
                          </span>
                          <span className={agent.skillInstalled ? 'mcp-agent-tag on' : 'mcp-agent-tag'}>
                            {agent.skillInstalled ? t('Skill installed') : t('No skill')}
                          </span>
                        </div>
                      </div>
                      <div className="mcp-agent-actions">
                        {fullyConnected ? (
                          <>
                            <button
                              type="button"
                              className="emu-btn sm ghost"
                              disabled={rowBusy}
                              data-tip={t('Re-sync MCP config and skill')}
                              onClick={() => void connectMcpAgent(agent, true)}
                            >
                              <Check size={12} /> {t('Connected')}
                            </button>
                            <IconButton
                              size="sm"
                              tone="danger"
                              disabled={rowBusy}
                              tip={t('Disconnect {name}', { name: agent.name })}
                              aria-label={t('Disconnect {name}', { name: agent.name })}
                              onClick={() => void disconnectMcpAgent(agent)}
                            >
                              <Unlink size={13} />
                            </IconButton>
                          </>
                        ) : (
                          <>
                            <button
                              type="button"
                              className="emu-btn sm"
                              disabled={rowBusy}
                              data-tip={t('Add DroidDock MCP server and skill automatically')}
                              onClick={() => void connectMcpAgent(agent, true)}
                            >
                              <Link2 size={12} /> {agent.skillInstalled ? t('Connect') : t('Connect + Skill')}
                            </button>
                            {!agent.skillInstalled ? (
                              <button
                                type="button"
                                className="emu-btn sm ghost"
                                disabled={rowBusy}
                                data-tip={t('Install only the DroidDock skill ({path})', { path: agent.skillPath })}
                                onClick={() => void installMcpAgentSkill(agent)}
                              >
                                <Sparkles size={12} /> {t('Skill')}
                              </button>
                            ) : null}
                            {agent.mcpConnected ? (
                              <IconButton
                                size="sm"
                                tone="danger"
                                disabled={rowBusy}
                                tip={t('Disconnect {name}', { name: agent.name })}
                                aria-label={t('Disconnect {name}', { name: agent.name })}
                                onClick={() => void disconnectMcpAgent(agent)}
                              >
                                <Unlink size={13} />
                              </IconButton>
                            ) : null}
                          </>
                        )}
                      </div>
                    </div>
                  );
                })}
            </div>
          )}
        </section>

        <details className="mcp-snippet-fold">
          <summary className="vw-subhead">{t('Manual JSON configuration')}</summary>
          <pre className="mono mcp-snippet">{mcpSnippet || t('Snippet unavailable.')}</pre>
        </details>

        <div className="mcp-tools-section">
          <div className="mcp-tools-head">
            <span className="palette-group">{t('Tools ({n})', { n: mcpTools.length })}</span>
            <input
              type="search"
              className="mcp-tools-search"
              value={mcpToolQuery}
              placeholder={t('Filter tools…')}
              aria-label={t('Filter tools…')}
              onChange={(event) => setMcpToolQuery(event.target.value)}
            />
          </div>
          <div className="mcp-tools-list">
            {mcpTools
              .filter((tool) => {
                const q = mcpToolQuery.trim().toLowerCase();
                if (!q) return true;
                return tool.name.toLowerCase().includes(q) || tool.description.toLowerCase().includes(q);
              })
              .map((tool) => (
                <div className="mcp-tool-row" key={tool.name}>
                  <b className="mono">{tool.name}</b>
                  <small>{tool.description}</small>
                </div>
              ))}
          </div>
        </div>
      </ModalSurface>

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
                void openMcp();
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
                <span className="status-val">{devices.length}</span>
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
