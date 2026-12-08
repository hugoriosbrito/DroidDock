/* Mirror plumbing: options ladders, viewport fitting, event-driven bounds sync
   for the fallback Win32 HWND mode, and zero-polling geometry tracking for the
   60 FPS WebCodecs / Emulator-gRPC canvas pipeline. */
import { useCallback, useEffect, useLayoutEffect, useState } from 'react';
import type { RefObject } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { getOverlayOpenCount, useOverlayOpen } from '../components/modal';
import type { Bounds, FloatCorner, FloatGeometry, Geometry, MirrorOptions } from './types';
import { t } from './i18n';

/** Bezel inset around `.mirror-viewport`. */
export const BEZEL = { side: 8, top: 8, bottom: 8 };

/** `maxSize` sentinel: fit the encoded frame to the displayed mirror window. */
export const AUTO_MAX_SIZE = -1;

export const AUTO_HEADROOM = 1.05;

/** Window geometry -> the `--max-size` that matches it. */
export function fitMaxSize(viewport: { width: number; height: number } | null | undefined): number {
  if (!viewport || viewport.width < 1 || viewport.height < 1) return 0;
  const longest = Math.max(viewport.width, viewport.height) * (window.devicePixelRatio || 1);
  if (!Number.isFinite(longest)) return 0;
  return Math.min(2400, Math.max(320, Math.round(longest * AUTO_HEADROOM)));
}

/** Turns the `AUTO_MAX_SIZE` sentinel into real pixels. */
export function resolveOptions(options: MirrorOptions, viewport: { width: number; height: number } | null): MirrorOptions {
  if (options.maxSize !== AUTO_MAX_SIZE) return options;
  return { ...options, maxSize: fitMaxSize(viewport) };
}

/** Whether the runtime supports the in-WebView OffscreenCanvas mirror pipeline. */
export function canUseCanvasMirror(options: MirrorOptions, serial?: string): boolean {
  if (options.floating) return false;
  if (typeof window === 'undefined' || typeof Worker === 'undefined' || typeof OffscreenCanvas === 'undefined') {
    return false;
  }
  /* Physical devices stream H.264 via WebCodecs; emulators can also stream raw
     Host-GPU frames via gRPC, though WebView2 ships VideoDecoder for both. */
  if (serial && !serial.startsWith('emulator-') && typeof VideoDecoder === 'undefined') {
    return false;
  }
  return true;
}

/** The size the encoder is actually asked for, given a `--max-size` value. */
export function encodedSize(geometry: Geometry | null, maxSize: number): string {
  if (!geometry || geometry.width < 1 || geometry.height < 1) return '';
  const rotated = geometry.rotation === 1 || geometry.rotation === 3;
  const width = rotated ? geometry.height : geometry.width;
  const height = rotated ? geometry.width : geometry.height;
  const longest = Math.max(width, height);
  if (maxSize <= 0 || maxSize >= longest) return `${width} × ${height}`;
  const scale = maxSize / longest;
  return `${Math.round(width * scale)} × ${Math.round(height * scale)}`;
}

/** The quality ladder offered by the Live rail and the Ctrl+K palette. */
export function qualityChoices(geometry: Geometry | null): { value: string; label: string }[] {
  const native = encodedSize(geometry, 0) || t('native');
  const at = (long: number) => encodedSize(geometry, long);
  return [
    { value: String(AUTO_MAX_SIZE), label: t('Auto (fit to window)') },
    { value: '0', label: t('Native ({size})', { size: native }) },
    { value: '1600', label: t('High ({size})', { size: at(1600) || '1600' }) },
    { value: '1200', label: t('Medium ({size})', { size: at(1200) || '1200' }) },
    { value: '960', label: t('Low ({size})', { size: at(960) || '960' }) }
  ];
}

/** Frame-rate ladder. `0` sends no `--max-fps`, i.e. native device refresh rate. */
export function fpsChoices(refreshRate: number | undefined): { value: string; label: string }[] {
  const hz = refreshRate && refreshRate > 1 ? `${Math.round(refreshRate)} Hz` : t('the device');
  return [
    { value: '0', label: t('Native (follows {hz})', { hz }) },
    { value: '60', label: '60 fps' },
    { value: '45', label: '45 fps' },
    { value: '30', label: '30 fps' }
  ];
}

export const RENDER_DRIVERS: { value: string; label: string }[] = [
  { value: 'auto', label: 'Auto (SDL3 picks: Direct3D 11)' },
  { value: 'direct3d11', label: 'Direct3D 11 (GPU acceleration)' },
  { value: 'direct3d12', label: 'Direct3D 12 (GPU acceleration)' },
  { value: 'vulkan', label: 'Vulkan (GPU acceleration)' },
  { value: 'opengl', label: 'OpenGL (GPU acceleration)' },
  { value: 'opengles2', label: 'OpenGL ES 2 (GPU acceleration)' },
  { value: 'gpu', label: 'SDL GPU (SDL3 graphics layer)' },
  { value: 'software', label: 'Software (no GPU)' }
];

export const RENDER_FITS: { value: string; label: string }[] = [
  { value: 'letterbox', label: 'Letterbox (keep aspect ratio)' },
  { value: 'stretched', label: 'Stretched (fill the window)' },
  { value: 'unscaled', label: 'Unscaled (1:1, no zoom)' }
];

export const INPUT_MODES: { value: string; label: string }[] = [
  { value: 'auto', label: 'scrcpy default (sdk)' },
  { value: 'disabled', label: 'Off' },
  { value: 'sdk', label: 'SDK (Android API)' },
  { value: 'uhid', label: 'UHID (virtual physical device)' },
  { value: 'aoa', label: 'AOA (USB only)' }
];

export const GAMEPAD_MODES: { value: string; label: string }[] = [
  { value: 'auto', label: 'scrcpy default (off)' },
  { value: 'disabled', label: 'Off' },
  { value: 'uhid', label: 'UHID (virtual physical gamepad)' },
  { value: 'aoa', label: 'AOA (USB only)' }
];

export const MOUSE_BINDS: { value: string; label: string }[] = [
  { value: '', label: 'scrcpy default' },
  { value: 'bhsn:++++', label: 'SDK default: back/home/recents/alerts' },
  { value: '++++:bhsn', label: 'UHID default: clicks in app, Shift = shortcuts' },
  { value: '----:++++', label: 'Ignore secondary clicks' }
];

export const DEFAULT_OPTIONS: MirrorOptions = {
  /* Auto-fit resolution (`-1`) and `8M` bitrate (`4M` auto-selected on emulators)
     deliver sharp 1:1 visible pixels without wasting guest encoder cycles. */
  maxSize: AUTO_MAX_SIZE,
  maxFps: 0,
  bitrate: '8M',
  codec: 'h264',
  audio: false,
  borderless: true,
  control: true,
  clipboard: true,
  stayAwake: true,
  showTouches: false,
  keyboardUhid: true,
  alwaysOnTop: false,
  renderDriver: 'auto',
  renderFit: 'letterbox',
  mouseMode: 'auto',
  keyboardMode: 'auto',
  gamepadMode: 'auto',
  mouseBind: '',
  mouseHover: true,
  floating: false,
  floatX: 0,
  floatY: 0,
  floatWidth: 0,
  floatHeight: 0,
  floatOpacity: 100,
  floatCorner: 'top-right',
  floatScale: 0.62
};

/* ------------------------------------------------------------- replay ---- */

export const REPLAY_SEGMENT_SECONDS = 5;
export const REPLAY_SECONDS = 30;

export const FLOAT_OPACITIES = [
  { value: '100', label: 'Opaque (100%)' },
  { value: '85', label: 'Light (85%)' },
  { value: '70', label: 'Translucent (70%)' },
  { value: '50', label: 'Faint (50%)' }
];

/** Ctrl+K presets. */
export const PRESETS: Record<string, Partial<MirrorOptions>> = {
  'Auto (fit window)': DEFAULT_OPTIONS,
  'Emulator 60fps (auto, 4M)': { maxSize: AUTO_MAX_SIZE, maxFps: 60, bitrate: '4M', audio: false },
  'Native (device resolution)': { ...DEFAULT_OPTIONS, maxSize: 0, bitrate: '8M' },
  'Original (1080 x 2400, 60fps)': { maxSize: 0, maxFps: 60, bitrate: '8M', audio: false },
  'Low latency (1280, 60fps)': { maxSize: 1280, maxFps: 60, bitrate: '6M', audio: false },
  'Recording (native, 60fps)': { maxSize: 0, maxFps: 60, bitrate: '16M', audio: true },
  'Stable Wi-Fi (1280, 45fps)': { maxSize: 1280, maxFps: 45, bitrate: '4M', audio: true },
  'Read-only': { maxSize: 1920, maxFps: 30, bitrate: '8M', audio: false, control: false }
};

/* ------------------------------------------------------------ floating --- */

export const FLOAT_MARGIN = 16;

export const FLOAT_CORNERS: { value: FloatCorner; label: string }[] = [
  { value: 'top-right', label: 'Top right' },
  { value: 'top-left', label: 'Top left' },
  { value: 'bottom-right', label: 'Bottom right' },
  { value: 'bottom-left', label: 'Bottom left' }
];

export const FLOAT_SCALES = [
  { value: '0.45', label: 'Compact' },
  { value: '0.62', label: 'Medium' },
  { value: '0.85', label: 'Large' }
];

export function floatGeometry(
  corner: FloatCorner,
  opacity: number,
  geometry: Geometry | null,
  scale = 0.62
): FloatGeometry {
  const dpr = window.devicePixelRatio || 1;
  const workWidth = Math.max(320, Math.round((window.screen?.availWidth || 1920) * dpr));
  const workHeight = Math.max(240, Math.round((window.screen?.availHeight || 1080) * dpr));
  const ratio = screenAspect(geometry);
  const maxHeight = workHeight - FLOAT_MARGIN * 2;
  const maxWidth = workWidth - FLOAT_MARGIN * 2;
  let height = Math.round(Math.min(maxHeight, workHeight * scale));
  let width = Math.round(height * ratio);
  if (width > maxWidth) {
    width = maxWidth;
    height = Math.round(width / ratio);
  }
  const right = workWidth - width - FLOAT_MARGIN;
  const bottom = workHeight - height - FLOAT_MARGIN;
  const x = corner === 'top-left' || corner === 'bottom-left' ? FLOAT_MARGIN : right;
  const y = corner === 'top-left' || corner === 'top-right' ? FLOAT_MARGIN : bottom;
  return { x, y, width, height, opacity };
}

/** Emu's right-rail toggles and the original eight Android keys. */
export const SHORTCUTS = [
  { key: 'back', label: 'Back' },
  { key: 'home', label: 'Home' },
  { key: 'apps', label: 'Recents' },
  { key: 'power', label: 'Power' },
  { key: 'rotate', label: 'Rotate' },
  { key: 'volume_up', label: 'Vol +' },
  { key: 'volume_down', label: 'Vol -' },
  { key: 'notifications', label: 'Notifications' }
] as const;

export type WindowAction = 'minimize' | 'toggle-maximize' | 'toggle-fullscreen' | 'close' | 'quit';

export async function windowAction(action: WindowAction): Promise<void> {
  try {
    await invoke('window_command', { action });
    if (action === 'toggle-maximize' || action === 'toggle-fullscreen') {
      window.setTimeout(() => {
        void invoke('resume_mirror_surface').catch(() => {});
      }, 220);
    }
  } catch (error) {
    console.error(`window_command(${action}) failed`, error);
  }
}

export function screenAspect(geometry: Geometry | null): number {
  if (!geometry || geometry.width <= 0 || geometry.height <= 0) return 9 / 16;
  const rotated = geometry.rotation === 1 || geometry.rotation === 3;
  return rotated ? geometry.height / geometry.width : geometry.width / geometry.height;
}

export function readBounds(element: HTMLElement | null, active: boolean, overlayOpen?: boolean): Bounds {
  const scale = window.devicePixelRatio || 1;
  const rect = element?.getBoundingClientRect();
  if (!rect || !active) return { x: 0, y: 0, width: 2, height: 2, visible: false, rounded: false };
  const onScreen =
    rect.width > 8 &&
    rect.height > 8 &&
    rect.bottom > 0 &&
    rect.right > 0 &&
    rect.top < window.innerHeight &&
    rect.left < window.innerWidth;
  const overlaid = overlayOpen ?? getOverlayOpenCount() > 0;
  return {
    x: Math.round(rect.left * scale),
    y: Math.round(rect.top * scale),
    width: Math.max(2, Math.round(rect.width * scale)),
    height: Math.max(2, Math.round(rect.height * scale)),
    visible: onScreen && !overlaid,
    rounded: true
  };
}

/** Event-driven bounds synchronization for fallback Win32 HWND mode ONLY.
    Replaces the legacy 60 Hz `requestAnimationFrame` + `document.querySelector`
    polling loop with `ResizeObserver` + scroll + Tauri window `onResized`/`onMoved`
    coalesced into a single on-demand rAF, plus reactive `useOverlayOpen()`. */
export function useMirrorBounds(
  viewportRef: RefObject<HTMLDivElement | null>,
  running: boolean,
  active: boolean,
  mode = 'embedded-hwnd'
) {
  const overlayOpen = useOverlayOpen();

  useEffect(() => {
    if (!running || mode !== 'embedded-hwnd') return;

    let rafId = 0;
    let disposed = false;
    let last = '';
    let inFlight = false;
    let pending: Bounds | null = null;

    const flush = () => {
      if (inFlight || !pending) return;
      const bounds = pending;
      pending = null;
      inFlight = true;
      void invoke('set_mirror_bounds', { bounds })
        .catch(() => {})
        .finally(() => {
          inFlight = false;
          flush();
        });
    };

    const push = (force = false) => {
      if (disposed) return;
      const bounds = readBounds(viewportRef.current, active, overlayOpen);
      const signature = `${bounds.x}:${bounds.y}:${bounds.width}:${bounds.height}:${bounds.visible}`;
      if (!force && signature === last) return;
      last = signature;
      pending = bounds;
      flush();
    };

    const schedulePush = () => {
      if (disposed || rafId !== 0) return;
      rafId = window.requestAnimationFrame(() => {
        rafId = 0;
        push();
      });
    };

    const observer = new ResizeObserver(schedulePush);
    const el = viewportRef.current;
    if (el) {
      observer.observe(el);
      if (el.parentElement) observer.observe(el.parentElement);
    }
    const workspaceEl = document.querySelector('.workspace');
    if (workspaceEl) observer.observe(workspaceEl);

    const unlisteners: Array<() => void> = [];
    try {
      const win = getCurrentWindow();
      void win.onResized(schedulePush).then((stop) => {
        if (disposed) stop();
        else unlisteners.push(stop);
      }).catch(() => {});
      void win.onMoved(schedulePush).then((stop) => {
        if (disposed) stop();
        else unlisteners.push(stop);
      }).catch(() => {});
    } catch {
      /* Non-Tauri environment */
    }

    window.addEventListener('resize', schedulePush);
    window.addEventListener('scroll', schedulePush, true);
    push(true);

    return () => {
      disposed = true;
      if (rafId !== 0) window.cancelAnimationFrame(rafId);
      observer.disconnect();
      unlisteners.forEach((stop) => stop());
      window.removeEventListener('resize', schedulePush);
      window.removeEventListener('scroll', schedulePush, true);
      pending = { x: 0, y: 0, width: 2, height: 2, visible: false, rounded: false };
      flush();
    };
  }, [running, active, mode, overlayOpen, viewportRef]);
}

/** Computes the exact pixel size of the simulated frame so the streamed image
    fills it edge to edge. */
export function useStageFit(stageRef: RefObject<HTMLDivElement | null>, aspect: number) {
  const [size, setSize] = useState({ width: 0, height: 0 });
  useLayoutEffect(() => {
    const stage = stageRef.current;
    if (!stage) return;
    const measure = () => {
      const rect = stage.getBoundingClientRect();
      const cs = window.getComputedStyle(stage);
      const padX = (Number.parseFloat(cs.paddingLeft) || 0) + (Number.parseFloat(cs.paddingRight) || 0);
      const padY = (Number.parseFloat(cs.paddingTop) || 0) + (Number.parseFloat(cs.paddingBottom) || 0);
      const parent = stage.parentElement;
      const parentRect = parent ? parent.getBoundingClientRect() : null;
      const rawWidth = Math.max(0, rect.width - padX - BEZEL.side * 2);
      const viewportWidth = Math.max(0, window.innerWidth - BEZEL.side * 2);
      const cappedWidth =
        parentRect && parentRect.width > 0 ? Math.max(0, parentRect.width - padX - BEZEL.side * 2) : rawWidth;
      const rawHeight = Math.max(0, rect.height - padY - BEZEL.top - BEZEL.bottom);
      const viewportHeight = Math.max(0, window.innerHeight - BEZEL.top - BEZEL.bottom);
      const cappedHeight =
        parentRect && parentRect.height > 0
          ? Math.max(0, parentRect.height - padY - BEZEL.top - BEZEL.bottom)
          : rawHeight;
      const availableWidth = Math.min(rawWidth, cappedWidth, viewportWidth);
      const availableHeight = Math.min(rawHeight, cappedHeight, viewportHeight);
      if (availableWidth < 1 || availableHeight < 1) return setSize({ width: 0, height: 0 });
      const height = Math.min(availableHeight, availableWidth / aspect);
      setSize({ width: Math.round(height * aspect), height: Math.round(height) });
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(stage);
    const parent = stage.parentElement;
    if (parent) observer.observe(parent);
    window.addEventListener('resize', measure);
    return () => {
      observer.disconnect();
      window.removeEventListener('resize', measure);
    };
  }, [stageRef, aspect]);
  return size;
}

/* Local worker geometry pub/sub so OffscreenCanvas stream dimension changes
   immediately update `useDeviceGeometry` without round-tripping through ADB. */
const localGeometryListeners = new Set<(geometry: Geometry) => void>();

export function notifyMirrorStreamGeometry(width: number, height: number): void {
  if (width < 1 || height < 1) return;
  const next: Geometry = { width, height, rotation: 0 };
  localGeometryListeners.forEach((listener) => listener(next));
}

export function useDeviceGeometry(serial: string | undefined, _running?: boolean) {
  const [geometry, setGeometry] = useState<Geometry | null>(null);

  const refresh = useCallback(async () => {
    if (!serial) {
      setGeometry(null);
      return;
    }
    try {
      setGeometry(await invoke<Geometry>('display_geometry', { serial }));
    } catch {
      setGeometry(null);
    }
  }, [serial]);

  /* Fetch initial geometry once per serial switch (no 1500ms `wm size` polling). */
  useEffect(() => {
    void refresh();
  }, [refresh]);

  /* Subscribe to backend `mirror-geometry` events and worker stream geometry. */
  useEffect(() => {
    if (!serial) return;
    let disposed = false;
    let unlistenTauri: (() => void) | null = null;

    const applyGeometry = (next: Geometry) => {
      if (disposed || !next || next.width < 1 || next.height < 1) return;
      setGeometry((prev) =>
        prev &&
        prev.width === next.width &&
        prev.height === next.height &&
        prev.rotation === next.rotation
          ? prev
          : next
      );
    };

    localGeometryListeners.add(applyGeometry);

    void listen<Geometry>('mirror-geometry', (event) => {
      if (event.payload) applyGeometry(event.payload);
    })
      .then((stop) => {
        if (disposed) stop();
        else unlistenTauri = stop;
      })
      .catch(() => {});

    return () => {
      disposed = true;
      localGeometryListeners.delete(applyGeometry);
      unlistenTauri?.();
    };
  }, [serial]);

  return geometry;
}
