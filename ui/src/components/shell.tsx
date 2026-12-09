/* The DroidDock frame: titlebar (brand, always-available device-picker pill,
   standard window controls), sidebar (grouped navigation with a sliding active
   indicator, a pinned status card and a quick theme control), per-page view
   header, 3-slot hover-pausable toast stack, and the Ctrl+K command palette. */

import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { ComponentType, ReactNode } from 'react';
import { createPortal } from 'react-dom';
import {
  Accessibility, Bug, Camera, Car, Check, ChevronDown, Command, FolderOpen, Gauge, Layers, Minus, Monitor,
  Moon, Network, Package, Palette, Play, RefreshCw, ScrollText, Settings, Share2, SlidersHorizontal,
  Smartphone, Square, Sun, Wifi, X
} from 'lucide-react';
import { getThemeMode, setThemeMode } from './kit';
import type { ThemeMode } from './kit';
import { ModalSurface } from './dialog';
import { useTrackOverlay } from './modal';
import { useLogcatCount } from '../lib/logcatStore';
import type { Avd, Device, DeviceInfo, DeviceTab, McpStatus, Notice, Page, ProxyStatus, ToastItem, Workspace } from '../lib/types';
import { useLocale, useT } from '../lib/i18n';

/** Lucide icons are plain components; typing them here keeps the nav tables honest. */
export type IconType = ComponentType<{ size?: number | string; className?: string }>;
export type NavItem<T extends string> = { id: T; label: string; icon: IconType };

/** WORKSPACE group: every app-level section, in the order they are rendered. */
const WORKSPACE_ALL: NavItem<Workspace>[] = [
  { id: 'devices', label: 'Devices', icon: Smartphone },
  { id: 'catalog', label: 'Catalog', icon: Layers },
  { id: 'live', label: 'Live', icon: Monitor },
  { id: 'apps', label: 'Apps', icon: Package },
  { id: 'logcat', label: 'Logcat', icon: ScrollText },
  { id: 'intents', label: 'Intents', icon: Share2 }
];

export const WORKSPACE_ITEMS: NavItem<Workspace>[] = WORKSPACE_ALL.slice(0, 3);

/** SESSION group: tools that read or drive a running device. */
export const SESSION_ITEMS: NavItem<Workspace>[] = WORKSPACE_ALL.slice(3);

/** Second sidebar group: the per-device pages, Design and Android Auto included. */
export const DEVICE_ITEMS: NavItem<Page>[] = [
  { id: 'files', label: 'Files & data', icon: FolderOpen },
  { id: 'network', label: 'Network', icon: Network },
  { id: 'snapshots', label: 'Snapshots', icon: Camera },
  { id: 'controls', label: 'Controls', icon: SlidersHorizontal },
  { id: 'performance', label: 'Performance', icon: Gauge },
  { id: 'design', label: 'Design', icon: Palette },
  { id: 'accessibility', label: 'Accessibility', icon: Accessibility },
  { id: 'bugs', label: 'Bugs', icon: Bug },
  { id: 'androidauto', label: 'Android Auto', icon: Car }
];

export const DEVICE_TABS: NavItem<DeviceTab>[] = DEVICE_ITEMS.filter(
  (item): item is NavItem<DeviceTab> => item.id !== 'design' && item.id !== 'androidauto'
);

export const isDeviceTab = (page: Page): boolean => DEVICE_TABS.some((tab) => tab.id === page);

function formatCount(value: number): string {
  if (value < 1000) return String(value);
  return `${(value / 1000).toFixed(1).replace(/\.0$/, '')}k`;
}

const IS_MAC =
  typeof navigator !== 'undefined' && /Mac|iPhone|iPad/i.test(navigator.platform || navigator.userAgent || '');

/** Leaf subscriber so high-frequency logcat arrivals never re-render `Shell`. */
function LogcatNavBadge(props: { fallback?: number }) {
  const storeCount = useLogcatCount();
  const count = storeCount > 0 ? storeCount : (props.fallback ?? 0);
  if (count <= 0 && props.fallback === undefined) return <small className="nav-count">0</small>;
  return <small className="nav-count">{formatCount(count)}</small>;
}

export type ShellStatus = {
  ready: boolean;
  adbVersion: string;
  adbPath: string;
  mcp: McpStatus | null;
  proxy: ProxyStatus | null;
  recording: boolean;
  mirroring: boolean;
  deviceCount: number;
};

export type PaletteCommand = {
  id: string;
  group: string;
  label: string;
  hint?: string;
  icon?: IconType;
  run: () => void;
};

/* --------------------------------------------------------------- palette */

function CommandPalette(props: { open: boolean; commands: PaletteCommand[]; onClose: () => void }) {
  const t = useT();
  const [query, setQuery] = useState('');
  const [active, setActive] = useState(0);
  const inputRef = useRef<HTMLInputElement | null>(null);
  const listRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!props.open) return;
    setQuery('');
    setActive(0);
    const raf = window.requestAnimationFrame(() => {
      inputRef.current?.focus();
    });
    return () => window.cancelAnimationFrame(raf);
  }, [props.open]);

  const matches = useMemo(() => {
    const needle = query.trim().toLowerCase();
    if (!needle) return props.commands;
    return props.commands.filter((command) =>
      `${command.group} ${command.label} ${command.hint ?? ''}`.toLowerCase().includes(needle)
    );
  }, [props.commands, query]);

  useEffect(() => {
    setActive(0);
  }, [query]);

  useEffect(() => {
    listRef.current?.querySelector('.palette-item.active')?.scrollIntoView({ block: 'nearest' });
  }, [active]);

  const groups = useMemo(() => {
    const out: { group: string; items: { command: PaletteCommand; index: number }[] }[] = [];
    matches.forEach((command, index) => {
      const bucket = out.find((entry) => entry.group === command.group);
      if (bucket) bucket.items.push({ command, index });
      else out.push({ group: command.group, items: [{ command, index }] });
    });
    return out;
  }, [matches]);

  const run = (index: number) => {
    const command = matches[index];
    if (!command) return;
    props.onClose();
    command.run();
  };

  return (
    <ModalSurface open={props.open} onClose={props.onClose} ariaLabel={t('Commands')} className="palette">
      <div className="palette-input">
        <Command size={16} />
        <input
          ref={inputRef}
          type="text"
          value={query}
          placeholder={t('Type a command or a tab name…')}
          aria-label={t('Filter commands')}
          onChange={(event) => setQuery(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === 'ArrowDown') {
              event.preventDefault();
              setActive((index) => (matches.length === 0 ? 0 : (index + 1) % matches.length));
            } else if (event.key === 'ArrowUp') {
              event.preventDefault();
              setActive((index) => (matches.length === 0 ? 0 : (index - 1 + matches.length) % matches.length));
            } else if (event.key === 'Enter') {
              event.preventDefault();
              run(active);
            } else if (event.key === 'Escape') {
              event.preventDefault();
              props.onClose();
            }
          }}
        />
        <kbd>Esc</kbd>
      </div>
      {matches.length === 0 ? (
        <p className="palette-empty">{t('No command matches "{query}".', { query })}</p>
      ) : (
        <div className="palette-list" ref={listRef}>
          {groups.map((bucket) => (
            <div key={bucket.group}>
              <div className="palette-group">{bucket.group}</div>
              {bucket.items.map(({ command, index }) => {
                const Icon = command.icon;
                return (
                  <button
                    key={command.id}
                    type="button"
                    className={index === active ? 'palette-item active' : 'palette-item'}
                    onMouseEnter={() => setActive(index)}
                    onClick={() => run(index)}
                  >
                    {Icon ? <Icon size={14} /> : null}
                    <span>{command.label}</span>
                    {command.hint ? <small>{command.hint}</small> : null}
                  </button>
                );
              })}
            </div>
          ))}
        </div>
      )}
    </ModalSurface>
  );
}

/* ----------------------------------------------------------- toast stack */

function ToastCard(props: { item: ToastItem; onDismiss: (id: number) => void }) {
  const t = useT();
  const [hovered, setHovered] = useState(false);
  const { item, onDismiss } = props;
  const duration = item.tone === 'error' ? 9000 : 4500;

  useEffect(() => {
    if (hovered) return undefined;
    const timer = window.setTimeout(() => {
      onDismiss(item.id);
    }, duration);
    return () => window.clearTimeout(timer);
  }, [hovered, item.id, duration, onDismiss]);

  const toneClass = item.tone === 'error' ? 'notice error' : `notice ${item.tone}`;

  return (
    <div
      className={toneClass}
      role={item.tone === 'error' ? 'alert' : 'status'}
      onPointerEnter={() => setHovered(true)}
      onPointerLeave={() => setHovered(false)}
    >
      <span>{item.text}</span>
      <button type="button" aria-label={t('Dismiss notice')} onClick={() => onDismiss(item.id)}>
        <X size={13} />
      </button>
    </div>
  );
}

/* ----------------------------------------------------------- device bits */

function DevicePicker(props: {
  serial: string;
  info: DeviceInfo | null;
  avdName: string;
  devices: Device[];
  avds: Avd[];
  emuNames: Record<string, string>;
  onSelectSerial: (serial: string) => void;
  onStartAvd: (name: string, headless?: boolean) => void;
  onStopAvd: (serial: string) => void;
  onDisconnectDevice?: (serial: string) => void;
  onPairWifi?: () => void;
  onManageDevices: () => void;
}) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const [menuPos, setMenuPos] = useState<{ top: number; right: number }>({ top: 44, right: 96 });
  const pickerRef = useRef<HTMLButtonElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);

  useTrackOverlay(open);

  useLayoutEffect(() => {
    if (!open) return undefined;
    const updatePosition = () => {
      const rect = pickerRef.current?.getBoundingClientRect();
      if (!rect) return;
      setMenuPos({
        top: Math.round(rect.bottom + 6),
        right: Math.max(8, Math.round(window.innerWidth - rect.right))
      });
    };
    updatePosition();
    window.addEventListener('resize', updatePosition);
    return () => window.removeEventListener('resize', updatePosition);
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target as Node | null;
      if (menuRef.current?.contains(target) || pickerRef.current?.contains(target)) return;
      setOpen(false);
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      event.stopPropagation();
      setOpen(false);
      pickerRef.current?.focus();
    };
    document.addEventListener('pointerdown', onPointerDown, true);
    document.addEventListener('keydown', onKey, true);
    return () => {
      document.removeEventListener('pointerdown', onPointerDown, true);
      document.removeEventListener('keydown', onKey, true);
    };
  }, [open]);

  const hasSerial = Boolean(props.serial);
  const title = hasSerial
    ? props.avdName || props.info?.model || props.serial
    : t('No active device');
  const shortSerial = hasSerial ? props.serial.replace(/^emulator-/, '') : '';
  const online = hasSerial && props.devices.find((device) => device.serial === props.serial)?.state === 'device';
  const firstIdleAvd = props.avds.find((avd) => !Object.values(props.emuNames).includes(avd.name)) ?? null;

  return (
    <div className="device-picker-wrap">
      <button
        type="button"
        className="device-pill"
        ref={pickerRef}
        onClick={() => setOpen((value) => !value)}
        aria-expanded={open}
        aria-haspopup="true"
        data-tip={open ? undefined : hasSerial ? props.serial : t('Connect or start a device')}
      >
        <Smartphone size={13} className={online ? 'device-pill-ico on' : 'device-pill-ico'} aria-hidden="true" />
        <span>{title}</span>
        {shortSerial ? <small className="mono">{shortSerial}</small> : null}
        <ChevronDown size={13} />
      </button>
      {open
        ? createPortal(
            <div
              className="device-picker-menu"
              ref={menuRef}
              style={{
                position: 'fixed',
                top: menuPos.top,
                right: menuPos.right,
                left: 'auto',
                zIndex: 420
              }}
            >
              <div className="palette-group">{t('Connected')}</div>
              {props.devices.length === 0 ? (
                <div style={{ padding: '4px 8px 8px', display: 'grid', gap: 8 }}>
                  <p className="empty-hint" style={{ padding: 0 }}>
                    {t('No devices connected.')}
                  </p>
                  <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap' }}>
                    {firstIdleAvd ? (
                      <button
                        type="button"
                        className="emu-btn primary sm"
                        onClick={() => {
                          props.onStartAvd(firstIdleAvd.name, true);
                          setOpen(false);
                        }}
                      >
                        <Play size={12} /> {t('Start AVD')}
                      </button>
                    ) : (
                      <button
                        type="button"
                        className="emu-btn sm"
                        onClick={() => {
                          props.onManageDevices();
                          setOpen(false);
                        }}
                      >
                        <Smartphone size={12} /> {t('Start AVD')}
                      </button>
                    )}
                    {props.onPairWifi ? (
                      <button
                        type="button"
                        className="emu-btn sm"
                        onClick={() => {
                          props.onPairWifi?.();
                          setOpen(false);
                        }}
                      >
                        <Wifi size={12} /> {t('Pair Wi-Fi')}
                      </button>
                    ) : null}
                  </div>
                </div>
              ) : (
                props.devices.map((device) => {
                  const isEmulator = device.serial.startsWith('emulator-');
                  const isWifi = !isEmulator && (device.transport === 'Wi-Fi' || device.serial.includes(':'));
                  const isOffline = device.state !== 'device';
                  const isCurrent = device.serial === props.serial;
                  return (
                    <div className="menu-row" key={device.serial}>
                      <button
                        type="button"
                        className={isCurrent ? 'active' : undefined}
                        disabled={isOffline}
                        onClick={() => {
                          props.onSelectSerial(device.serial);
                          setOpen(false);
                        }}
                      >
                        <Smartphone size={13} />
                        <span>{props.emuNames[device.serial] || device.model || device.serial}</span>
                        <small>{isOffline ? t('Offline') : device.serial}</small>
                        {isCurrent && !isOffline ? <Check size={13} className="picker-check" aria-hidden="true" /> : null}
                      </button>
                      {isEmulator ? (
                        <button
                          type="button"
                          className="emu-btn sm ghost"
                          onClick={() => {
                            props.onStopAvd(device.serial);
                            setOpen(false);
                          }}
                        >
                          {t('Stop')}
                        </button>
                      ) : isWifi && props.onDisconnectDevice ? (
                        <button
                          type="button"
                          className="emu-btn sm ghost"
                          onClick={() => {
                            props.onDisconnectDevice?.(device.serial);
                            setOpen(false);
                          }}
                        >
                          {isOffline ? t('Cancel') : t('Disconnect')}
                        </button>
                      ) : null}
                    </div>
                  );
                })
              )}
              <div className="palette-group divided">{t('AVDs')}</div>
              {props.avds.length === 0 ? (
                <p className="empty-hint">{t('No AVDs yet. Create one in Catalog.')}</p>
              ) : (
                props.avds.map((avd) => {
                  const running = Object.values(props.emuNames).includes(avd.name);
                  return (
                    <button
                      key={avd.name}
                      type="button"
                      className={running ? 'picker-avd-btn running' : 'picker-avd-btn'}
                      disabled={running}
                      onClick={() => {
                        props.onStartAvd(avd.name, true);
                        setOpen(false);
                      }}
                    >
                      <Smartphone size={13} aria-hidden="true" />
                      <span className="picker-avd-name">{avd.name}</span>
                      <small className="picker-avd-meta">{avd.target}</small>
                      {running ? (
                        <span className="picker-running-label">{t('Running')}</span>
                      ) : (
                        <span className="picker-start-cue">
                          <Play size={11} aria-hidden="true" />
                          {t('Start')}
                        </span>
                      )}
                    </button>
                  );
                })
              )}
              {props.devices.length > 0 && props.onPairWifi ? (
                <div className="device-picker-foot">
                  <button
                    type="button"
                    onClick={() => {
                      props.onPairWifi?.();
                      setOpen(false);
                    }}
                  >
                    <Wifi size={13} />
                    <span>{t('Pair Wi-Fi')}</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      props.onManageDevices();
                      setOpen(false);
                    }}
                  >
                    <Smartphone size={13} />
                    <span>{t('Devices')}</span>
                  </button>
                </div>
              ) : null}
            </div>,
            document.body
          )
        : null}
    </div>
  );
}

/* ------------------------------------------------------------- theme toggle */

const THEME_CYCLE: ThemeMode[] = ['dark', 'light', 'system'];

/** Sidebar quick theme control: cycles dark, light and system in place. */
function ThemeToggle() {
  const t = useT();
  const [mode, setMode] = useState<ThemeMode>(getThemeMode);
  const Icon = mode === 'light' ? Sun : mode === 'system' ? Monitor : Moon;
  const label = mode === 'light' ? t('Light') : mode === 'system' ? t('System') : t('Dark');
  return (
    <button
      type="button"
      aria-label={t('Theme {mode}', { mode: label })}
      data-tip={t('Theme: {mode}', { mode: label })}
      onClick={() => {
        const next = THEME_CYCLE[(THEME_CYCLE.indexOf(mode) + 1) % THEME_CYCLE.length] ?? 'dark';
        setThemeMode(next);
        setMode(next);
      }}
    >
      <Icon size={12} />
    </button>
  );
}

/* ------------------------------------------------------------------ shell */

export type ShellProps = {
  page: Page;
  onNavigate: (page: Page) => void;
  devices: Device[];
  avds: Avd[];
  emuNames: Record<string, string>;
  serial: string;
  info: DeviceInfo | null;
  logcatOn: boolean;
  logCount?: number;
  notice: Notice;
  onClearNotice: () => void;
  toasts?: ToastItem[];
  onDismissToast?: (id: number) => void;
  status: ShellStatus;
  commands: PaletteCommand[];
  children: ReactNode;
  onSelectSerial: (serial: string) => void;
  onStartAvd: (name: string, headless?: boolean) => void;
  onStopAvd: (serial: string) => void;
  onDisconnectDevice?: (serial: string) => void;
  onPairWifi?: () => void;
  onRefreshDevices: () => void;
  onWindow: (action: 'minimize' | 'toggle-maximize' | 'toggle-fullscreen' | 'close' | 'quit') => void;
  onOpenMcp: () => void;
  onOpenSettings: () => void;
};

export function Shell(props: ShellProps) {
  const t = useT();
  const [locale, setLocale] = useLocale();
  const [paletteOpen, setPaletteOpen] = useState(false);

  const navWrapRef = useRef<HTMLDivElement | null>(null);
  const activePillRef = useRef<HTMLSpanElement | null>(null);
  const hoverPillRef = useRef<HTMLSpanElement | null>(null);
  const navReadyRef = useRef(false);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'k') {
        event.preventDefault();
        setPaletteOpen((open) => !open);
        return;
      }
      if (event.key === 'Escape' && paletteOpen) setPaletteOpen(false);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [paletteOpen]);

  /* Smooth vertical sliding `.nav-active-pill` + `2px` emerald indicator bar. */
  useLayoutEffect(() => {
    const wrap = navWrapRef.current;
    const pill = activePillRef.current;
    if (!wrap || !pill) return undefined;

    const sync = (animate: boolean) => {
      const target = wrap.querySelector<HTMLElement>(`.nav-item[data-nav-id="${props.page}"]`);
      if (!target) {
        pill.style.opacity = '0';
        return;
      }
      const wrapRect = wrap.getBoundingClientRect();
      const itemRect = target.getBoundingClientRect();
      const top = Math.round(itemRect.top - wrapRect.top);
      const width = Math.round(itemRect.width);
      const height = Math.round(itemRect.height);

      if (!animate) pill.style.transition = 'none';
      pill.style.opacity = '1';
      pill.style.width = `${width}px`;
      pill.style.height = `${height}px`;
      pill.style.transform = `translate3d(0, ${top}px, 0)`;
      if (!animate) {
        void pill.offsetHeight;
        pill.style.transition = '';
      }
    };

    sync(navReadyRef.current);
    navReadyRef.current = true;

    const ro = new ResizeObserver(() => sync(false));
    ro.observe(wrap);
    return () => ro.disconnect();
  }, [props.page]);

  const moveHoverPill = (button: HTMLElement) => {
    const wrap = navWrapRef.current;
    const hover = hoverPillRef.current;
    if (!wrap || !hover) return;
    const wrapRect = wrap.getBoundingClientRect();
    const itemRect = button.getBoundingClientRect();
    const top = Math.round(itemRect.top - wrapRect.top);
    hover.style.width = `${Math.round(itemRect.width)}px`;
    hover.style.height = `${Math.round(itemRect.height)}px`;
    hover.style.transform = `translate3d(0, ${top}px, 0)`;
    hover.style.opacity = '1';
  };

  const hideHoverPill = () => {
    if (hoverPillRef.current) hoverPillRef.current.style.opacity = '0';
  };

  const deviceTitle = props.serial ? props.emuNames[props.serial] || props.info?.model || props.serial : '';

  const viewTitle =
    WORKSPACE_ALL.find((item) => item.id === props.page)?.label ??
    DEVICE_ITEMS.find((item) => item.id === props.page)?.label ??
    (props.page === 'androidauto' ? 'Android Auto' : props.page);

  let viewSubtitle: string;
  if (props.page === 'devices') {
    const running = props.devices.filter((device) => device.state === 'device').length;
    const runningNames = new Set(Object.values(props.emuNames).filter(Boolean));
    const available = props.avds.filter((avd) => !runningNames.has(avd.name)).length;
    viewSubtitle = t('{running} running, {available} AVDs available', { running, available });
  } else if (props.page === 'catalog') {
    viewSubtitle = t('System images & binaries');
  } else if (isDeviceTab(props.page) || props.page === 'androidauto') {
    const apiLabel = props.info?.sdk ? ` (API ${props.info.sdk})` : '';
    viewSubtitle = deviceTitle ? `${deviceTitle}${apiLabel}` : t('No device selected');
  } else {
    viewSubtitle = deviceTitle || t('No device selected');
  }

  const renderNavItem = (item: NavItem<Page>) => {
    const Icon = item.icon;
    const active = props.page === item.id;
    const requiresDevice = item.id !== 'devices' && item.id !== 'catalog';
    const dimmed = requiresDevice && !props.serial;
    const classes = ['nav-item', active ? 'active' : '', dimmed && !active ? 'dim' : '']
      .filter(Boolean)
      .join(' ');

    return (
      <button
        key={item.id}
        type="button"
        data-nav-id={item.id}
        data-dim={dimmed && !active ? 'true' : undefined}
        className={classes}
        aria-current={active ? 'page' : undefined}
        data-tip={dimmed ? t('Requires an active device') : undefined}
        onPointerEnter={(event) => moveHoverPill(event.currentTarget)}
        onClick={() => props.onNavigate(item.id)}
      >
        <Icon size={16} />
        <span className="nav-text">{t(item.label)}</span>
        {item.id === 'devices' ? (
          <small className="nav-count">{formatCount(props.devices.length)}</small>
        ) : item.id === 'logcat' ? (
          <LogcatNavBadge fallback={props.logCount} />
        ) : null}
      </button>
    );
  };

  const activeToasts: ToastItem[] =
    props.toasts ??
    (props.notice ? [{ id: 1, tone: props.notice.tone, text: props.notice.text }] : []);

  return (
    <div className="shell" data-mirroring={props.status.mirroring ? 'true' : 'false'}>
      <header className="titlebar" data-tauri-drag-region>
        <div className="brand" data-tauri-drag-region="deep">
          <strong>DroidDock</strong>
        </div>
        <div className="titlebar-right" data-tauri-drag-region>
          <DevicePicker
            serial={props.serial}
            info={props.info}
            avdName={props.serial ? (props.emuNames[props.serial] ?? '') : ''}
            devices={props.devices}
            avds={props.avds}
            emuNames={props.emuNames}
            onSelectSerial={props.onSelectSerial}
            onStartAvd={props.onStartAvd}
            onStopAvd={props.onStopAvd}
            onDisconnectDevice={props.onDisconnectDevice}
            onPairWifi={props.onPairWifi}
            onManageDevices={() => props.onNavigate('devices')}
          />
          <div className="window-actions">
            <button
              type="button"
              aria-label={t('Minimize')}
              data-tip={t('Minimize')}
              onClick={() => props.onWindow('minimize')}
            >
              <Minus size={14} />
            </button>
            <button
              type="button"
              aria-label={t('Maximize')}
              data-tip={t('Maximize')}
              onClick={() => props.onWindow('toggle-maximize')}
            >
              <Square size={12} />
            </button>
            <button
              type="button"
              className="close"
              aria-label={t('Close')}
              data-tip={t('Close')}
              onClick={() => props.onWindow('close')}
            >
              <X size={14} />
            </button>
          </div>
        </div>
      </header>

      <aside className="sidebar">
        <div className="sidebar-scroll">
          <div className="sidebar-nav" ref={navWrapRef} onPointerLeave={hideHoverPill}>
            <span ref={hoverPillRef} className="nav-hover-pill" aria-hidden="true" style={{ opacity: 0 }} />
            <span ref={activePillRef} className="nav-active-pill" aria-hidden="true" style={{ opacity: 0 }} />

            <nav className="nav-group" aria-label={t('Workspace')}>
              <div className="nav-label">{t('Workspace')}</div>
              {WORKSPACE_ITEMS.map(renderNavItem)}
            </nav>
            <nav className="nav-group" aria-label={t('Session')}>
              <div className="nav-label">{t('Session')}</div>
              {SESSION_ITEMS.map(renderNavItem)}
            </nav>
            <nav className="nav-group" aria-label={t('Device')}>
              <div className="nav-label">
                <span className="nav-label-text">{deviceTitle || t('Device')}</span>
                {!props.serial ? <span className="nav-label-hint">{t('No active device')}</span> : null}
              </div>
              {DEVICE_ITEMS.map(renderNavItem)}
            </nav>
          </div>
        </div>

        <div className="status-card">
          <div className="status-row" data-tip={props.status.adbPath || undefined}>
            <span>
              <i className={props.status.ready ? 'status-dot on' : 'status-dot off'} aria-hidden="true" />
              ADB server
            </span>
            <b className="mono">
              <span className="status-val">{props.status.ready ? props.status.adbVersion : t('starting')}</span>
            </b>
          </div>
          <button
            type="button"
            className="status-row as-button"
            data-tip={
              props.status.mcp?.running
                ? t('{tools} tools', { tools: props.status.mcp.tools })
                : t('Open MCP settings')
            }
            onClick={props.onOpenMcp}
          >
            <span>
              <i className={props.status.mcp?.running ? 'status-dot on' : 'status-dot off'} aria-hidden="true" />
              MCP server
            </span>
            <b className="mono">
              <span className="status-val">
                {props.status.mcp?.running ? t('port {port}', { port: props.status.mcp.port }) : t('off')}
              </span>
            </b>
          </button>
          <div className="status-row">
            <span>
              <i className={props.status.proxy?.running ? 'status-dot on' : 'status-dot off'} aria-hidden="true" />
              Proxy
            </span>
            <b className="mono">
              <span className="status-val">
                {props.status.proxy?.running ? t('port {port}', { port: props.status.proxy.port }) : t('off')}
              </span>
            </b>
          </div>
          {props.status.recording ? (
            <div className="status-row rec">
              <span>
                <i className="live-dot" aria-hidden="true" />
                {t('recording')}
              </span>
            </div>
          ) : null}
          <div className="status-row foot">
            <span className="lang-seg" role="group" aria-label={t('Language')}>
              <button
                type="button"
                className={locale === 'en' ? 'on' : ''}
                aria-pressed={locale === 'en'}
                onClick={() => setLocale('en')}
              >
                EN
              </button>
              <button
                type="button"
                className={locale === 'pt' ? 'on' : ''}
                aria-pressed={locale === 'pt'}
                onClick={() => setLocale('pt')}
              >
                PT
              </button>
            </span>
            <span className="status-foot-actions">
              <ThemeToggle />
              <button
                type="button"
                aria-label={t('Settings')}
                data-tip={t('Settings')}
                onClick={props.onOpenSettings}
              >
                <Settings size={12} />
              </button>
            </span>
          </div>
        </div>
      </aside>

      <div className="shell-body">
        {activeToasts.length > 0 ? (
          <div className="toast-stack">
            {activeToasts.map((item) => (
              <ToastCard
                key={item.id}
                item={item}
                onDismiss={(id) => {
                  if (props.onDismissToast) props.onDismissToast(id);
                  else props.onClearNotice();
                }}
              />
            ))}
          </div>
        ) : null}

        <header className="view-head">
          <div className="view-head-text">
            <h1>{t(viewTitle)}</h1>
            <p>{viewSubtitle}</p>
          </div>
          <div className="view-head-actions">
            <button
              type="button"
              className="cmdk-btn"
              data-tip={t('Command palette (Ctrl+K)')}
              onClick={() => setPaletteOpen(true)}
            >
              {t('Commands')}
              <span style={{ display: 'inline-flex', alignItems: 'center', gap: 3 }}>
                {IS_MAC ? (
                  <>
                    <kbd>⌘</kbd>
                    <kbd>K</kbd>
                  </>
                ) : (
                  <>
                    <kbd>Ctrl</kbd>
                    <kbd>K</kbd>
                  </>
                )}
              </span>
            </button>
            <button
              type="button"
              className="icon-btn"
              aria-label={t('Refresh devices')}
              data-tip={t('Refresh devices')}
              onClick={props.onRefreshDevices}
            >
              <RefreshCw size={14} />
            </button>
          </div>
        </header>

        <div className="workspace">{props.children}</div>
      </div>

      <CommandPalette open={paletteOpen} commands={props.commands} onClose={() => setPaletteOpen(false)} />
    </div>
  );
}

export default Shell;
