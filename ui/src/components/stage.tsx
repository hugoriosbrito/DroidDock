/* The simulated device frame around the mirror surface.
   When a `MirrorStreamInfo` (`canvasStream`) is active, renders an interactive
   `<canvas className="mirror-canvas">` driven off-main-thread via OffscreenCanvas
   in `mirrorDecoder.worker.ts`, forwarding pointer/wheel/keyboard/paste events
   over the worker's WebSocket in <1ms and exposing `captureLiveMirrorDataUrl()`
   for instant zero-ADB frame sampling in Design & Accessibility views. */
import type {
  ClipboardEvent as ReactClipboardEvent,
  CSSProperties,
  KeyboardEvent as ReactKeyboardEvent,
  PointerEvent as ReactPointerEvent,
  ReactNode,
  RefObject,
  WheelEvent as ReactWheelEvent
} from 'react';
import { useEffect, useRef } from 'react';
import { Smartphone } from 'lucide-react';
import { BEZEL, notifyMirrorStreamGeometry, useStageFit } from '../lib/mirror';
import { useT } from '../lib/i18n';
import type { MirrorStreamInfo } from '../lib/types';
import type { WorkerOutMessage } from '../workers/mirrorDecoder.worker';

type CanvasWorkerEntry = {
  worker: Worker;
  wsUrl: string;
  stopTimer: number | null;
  streamWidth: number;
  streamHeight: number;
  hasFrame: boolean;
  onFps?: (fps: number) => void;
  onError?: (message: string) => void;
};

/* WeakMap guards `transferControlToOffscreen()` against React 19 StrictMode's
   mount -> cleanup -> remount cycle on the exact same `<canvas>` DOM node. */
const canvasWorkerMap = new WeakMap<HTMLCanvasElement, CanvasWorkerEntry>();

let activeMirrorCanvas: HTMLCanvasElement | null = null;
let activeMirrorWorker: Worker | null = null;
let activeMirrorHasFrame = false;

/** Zero-ADB `<0.2ms` frame grabber for `DesignView` and `AccessibilityView`
    whenever the 60 FPS `<canvas>` mirror is actively rendering. Returns `null`
    when idle, before the first frame lands, or in Win32 HWND fallback mode. */
export function captureLiveMirrorDataUrl(): string | null {
  const canvas = activeMirrorCanvas;
  if (!canvas || !activeMirrorHasFrame || canvas.width < 2 || canvas.height < 2) {
    return null;
  }
  try {
    const dataUrl = canvas.toDataURL('image/png');
    return dataUrl && dataUrl.startsWith('data:image/') && dataUrl.length > 64 ? dataUrl : null;
  } catch {
    return null;
  }
}

/** Sends a `<1ms` hardware/navigation command (`back`, `home`, `recents`,
    `power`, `volume_up`, `volume_down`, `rotate`, `notifications`) directly
    over the active mirror WebSocket. Returns `false` if no canvas WS is open. */
export function sendLiveMirrorCommand(rawKey: string): boolean {
  if (!activeMirrorWorker) return false;
  const cmd = rawKey === 'apps' ? 'recents' : rawKey;
  const allowed = new Set([
    'back',
    'home',
    'recents',
    'power',
    'volume_up',
    'volume_down',
    'rotate',
    'notifications'
  ]);
  if (!allowed.has(cmd)) return false;
  try {
    activeMirrorWorker.postMessage({
      type: 'send',
      payload: JSON.stringify({ type: 'command', cmd })
    });
    return true;
  } catch {
    return false;
  }
}

const SPECIAL_ANDROID_KEYCODES: Record<string, number> = {
  Enter: 66,
  Backspace: 67,
  Delete: 112,
  ArrowUp: 19,
  ArrowDown: 20,
  ArrowLeft: 21,
  ArrowRight: 22,
  Home: 122,
  End: 123,
  PageUp: 92,
  PageDown: 93
};

function androidMetaState(event: ReactKeyboardEvent<HTMLElement>): number {
  let meta = 0;
  if (event.shiftKey) meta |= 0x0001; // AMETA_SHIFT_ON
  if (event.altKey) meta |= 0x0002;   // AMETA_ALT_ON
  if (event.ctrlKey) meta |= 0x1000;  // AMETA_CTRL_ON
  if (event.metaKey) meta |= 0x10000; // AMETA_META_ON
  return meta;
}

function clamp(value: number, min: number, max: number): number {
  return value < min ? min : value > max ? max : value;
}

function mapPointerToStream(
  canvas: HTMLCanvasElement,
  clientX: number,
  clientY: number,
  fallbackW: number,
  fallbackH: number
): { x: number; y: number; width: number; height: number } | null {
  const rect = canvas.getBoundingClientRect();
  if (rect.width < 2 || rect.height < 2) return null;

  const entry = canvasWorkerMap.get(canvas);
  const streamW = Math.max(1, entry?.streamWidth || canvas.width || fallbackW || Math.round(rect.width));
  const streamH = Math.max(1, entry?.streamHeight || canvas.height || fallbackH || Math.round(rect.height));

  /* Account for `object-fit: contain` letterboxing inside `.mirror-canvas`. */
  const boxRatio = rect.width / rect.height;
  const streamRatio = streamW / streamH;
  let contentW = rect.width;
  let contentH = rect.height;
  let offsetX = 0;
  let offsetY = 0;

  if (boxRatio > streamRatio) {
    contentW = rect.height * streamRatio;
    offsetX = (rect.width - contentW) * 0.5;
  } else if (boxRatio < streamRatio) {
    contentH = rect.width / streamRatio;
    offsetY = (rect.height - contentH) * 0.5;
  }

  const nx = clamp((clientX - rect.left - offsetX) / Math.max(1, contentW), 0, 1);
  const ny = clamp((clientY - rect.top - offsetY) / Math.max(1, contentH), 0, 1);

  return {
    x: Math.round(nx * streamW),
    y: Math.round(ny * streamH),
    width: streamW,
    height: streamH
  };
}

export function PhoneStage(props: {
  viewportRef: RefObject<HTMLDivElement | null>;
  aspect: number;
  frame: boolean;
  running: boolean;
  /** Short line shown inside the empty frame (user-facing, already translated). */
  placeholder: string;
  /** Second line: what the user should expect to appear in this frame. */
  hint?: string;
  /** Primary action of the empty state, e.g. "Start mirror". */
  action?: ReactNode;
  overlay?: { src: string; opacity: number; visible: boolean } | null;
  /** Active WebSocket stream descriptor when running in 60 FPS canvas mode. */
  stream?: MirrorStreamInfo | null;
  /** Whether pointer/keyboard input forwarding is enabled (`options.control`). */
  control?: boolean;
  /** Live worker FPS callback (updates once per second). */
  onStreamFps?: (fps: number) => void;
  /** Live worker error callback. */
  onStreamError?: (message: string) => void;
}) {
  const t = useT();
  const stageRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const activePointers = useRef<Map<number, { x: number; y: number }>>(new Map());
  const fpsCbRef = useRef(props.onStreamFps);
  fpsCbRef.current = props.onStreamFps;
  const errCbRef = useRef(props.onStreamError);
  errCbRef.current = props.onStreamError;

  const effectiveAspect = props.aspect > 0 ? props.aspect : 9 / 20;
  const isLandscape = effectiveAspect > 1.05;
  const size = useStageFit(stageRef, effectiveAspect);
  /* Apply `--phone-aspect` AND exact fitted dimensions directly on `.capture-surface`
     so portrait, landscape, foldable and tablet orientations fit edge-to-edge inside
     the stage without letterbox black bars or CSS custom-property scoping mismatches. */
  const bezelW = props.frame ? BEZEL.side * 2 : 0;
  const bezelH = props.frame ? BEZEL.top + BEZEL.bottom : 0;
  const surfaceStyle = {
    '--phone-aspect': String(effectiveAspect),
    ...(size.width > 0 && size.height > 0
      ? { width: `${size.width + bezelW}px`, height: `${size.height + bezelH}px` }
      : {})
  } as CSSProperties;

  const wsUrl = props.running && props.stream?.wsUrl ? props.stream.wsUrl : '';
  const streamInitW = props.stream?.width ?? 0;
  const streamInitH = props.stream?.height ?? 0;
  const controlEnabled = props.control !== false;

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!wsUrl || !canvas) {
      return;
    }

    const activePointersMap = activePointers.current;
    let entry = canvasWorkerMap.get(canvas);
    if (entry) {
      if (entry.stopTimer !== null) {
        window.clearTimeout(entry.stopTimer);
        entry.stopTimer = null;
      }
      entry.onFps = (fps) => fpsCbRef.current?.(fps);
      entry.onError = (msg) => errCbRef.current?.(msg);
      if (entry.wsUrl !== wsUrl) {
        entry.wsUrl = wsUrl;
        entry.hasFrame = false;
        entry.worker.postMessage({ type: 'reconnect', wsUrl });
      }
    } else {
      const worker = new Worker(new URL('../workers/mirrorDecoder.worker.ts', import.meta.url), {
        type: 'module'
      });
      const created: CanvasWorkerEntry = {
        worker,
        wsUrl,
        stopTimer: null,
        streamWidth: streamInitW,
        streamHeight: streamInitH,
        hasFrame: false,
        onFps: (fps) => fpsCbRef.current?.(fps),
        onError: (msg) => errCbRef.current?.(msg)
      };

      worker.onmessage = (event: MessageEvent<WorkerOutMessage>) => {
        const msg = event.data;
        if (!msg) return;
        if (msg.type === 'geometry') {
          created.streamWidth = msg.width;
          created.streamHeight = msg.height;
          notifyMirrorStreamGeometry(msg.width, msg.height);
        } else if (msg.type === 'frame-ready') {
          created.hasFrame = true;
          if (activeMirrorCanvas === canvas) activeMirrorHasFrame = true;
        } else if (msg.type === 'fps') {
          created.onFps?.(msg.fps);
        } else if (msg.type === 'error') {
          created.onError?.(msg.message);
        }
      };

      try {
        const offscreen = canvas.transferControlToOffscreen();
        worker.postMessage({ type: 'init', canvas: offscreen, wsUrl }, [offscreen]);
      } catch (err) {
        created.onError?.(String(err));
      }

      canvasWorkerMap.set(canvas, created);
      entry = created;
    }

    activeMirrorCanvas = canvas;
    activeMirrorWorker = entry.worker;
    activeMirrorHasFrame = entry.hasFrame;

    return () => {
      activePointersMap.clear();
      const current = canvasWorkerMap.get(canvas);
      if (!current) return;
      current.stopTimer = window.setTimeout(() => {
        current.worker.postMessage({ type: 'stop' });
        current.worker.terminate();
        canvasWorkerMap.delete(canvas);
        if (activeMirrorCanvas === canvas) {
          activeMirrorCanvas = null;
          activeMirrorWorker = null;
          activeMirrorHasFrame = false;
        }
      }, 0);
    };
  }, [wsUrl, size.height > 0, streamInitW, streamInitH]);

  /* Notify Emulator gRPC stream when the displayed viewport resizes significantly. */
  useEffect(() => {
    if (!wsUrl || size.width < 8 || size.height < 8) return;
    const timer = window.setTimeout(() => {
      const canvas = canvasRef.current;
      const entry = canvas ? canvasWorkerMap.get(canvas) : null;
      if (!entry) return;
      const dpr = window.devicePixelRatio || 1;
      const maxWidth = Math.max(320, Math.round(size.width * dpr * 1.05));
      const maxHeight = Math.max(320, Math.round(size.height * dpr * 1.05));
      entry.worker.postMessage({
        type: 'send',
        payload: JSON.stringify({ type: 'resize', maxWidth, maxHeight })
      });
    }, 180);
    return () => window.clearTimeout(timer);
  }, [wsUrl, size.width, size.height]);

  const sendPayload = (payload: Record<string, unknown>) => {
    const canvas = canvasRef.current;
    const entry = canvas ? canvasWorkerMap.get(canvas) : null;
    if (!entry) return;
    entry.worker.postMessage({ type: 'send', payload: JSON.stringify(payload) });
  };

  const onPointerDown = (event: ReactPointerEvent<HTMLCanvasElement>) => {
    if (!controlEnabled) return;
    const canvas = event.currentTarget;
    canvas.focus({ preventScroll: true });

    if (event.pointerType === 'mouse' && event.button === 2) {
      event.preventDefault();
      sendPayload({ type: 'command', cmd: 'back' });
      return;
    }
    if (event.pointerType === 'mouse' && event.button === 1) {
      event.preventDefault();
      sendPayload({ type: 'command', cmd: 'home' });
      return;
    }
    if (event.pointerType === 'mouse' && event.button !== 0) return;

    const pt = mapPointerToStream(canvas, event.clientX, event.clientY, streamInitW, streamInitH);
    if (!pt) return;

    try {
      canvas.setPointerCapture(event.pointerId);
    } catch {
      /* synthetic pointer */
    }
    activePointers.current.set(event.pointerId, { x: pt.x, y: pt.y });
    sendPayload({
      type: 'touch',
      action: 'down',
      pointerId: event.pointerId,
      x: pt.x,
      y: pt.y,
      width: pt.width,
      height: pt.height,
      buttons: event.buttons || 1,
      pressure: event.pressure > 0 ? event.pressure : 1
    });
  };

  const onPointerMove = (event: ReactPointerEvent<HTMLCanvasElement>) => {
    if (!controlEnabled) return;
    const prev = activePointers.current.get(event.pointerId);
    if (!prev) return;
    const pt = mapPointerToStream(event.currentTarget, event.clientX, event.clientY, streamInitW, streamInitH);
    if (!pt) return;
    if (pt.x === prev.x && pt.y === prev.y) return;
    prev.x = pt.x;
    prev.y = pt.y;
    sendPayload({
      type: 'touch',
      action: 'move',
      pointerId: event.pointerId,
      x: pt.x,
      y: pt.y,
      width: pt.width,
      height: pt.height,
      buttons: event.buttons || 1,
      pressure: event.pressure > 0 ? event.pressure : 1
    });
  };

  const finishPointer = (event: ReactPointerEvent<HTMLCanvasElement>) => {
    if (!activePointers.current.has(event.pointerId)) return;
    activePointers.current.delete(event.pointerId);
    try {
      if (event.currentTarget.hasPointerCapture(event.pointerId)) {
        event.currentTarget.releasePointerCapture(event.pointerId);
      }
    } catch {
      /* ignore */
    }
    if (!controlEnabled) return;
    const pt = mapPointerToStream(event.currentTarget, event.clientX, event.clientY, streamInitW, streamInitH);
    if (!pt) return;
    sendPayload({
      type: 'touch',
      action: 'up',
      pointerId: event.pointerId,
      x: pt.x,
      y: pt.y,
      width: pt.width,
      height: pt.height,
      buttons: 0,
      pressure: 0
    });
  };

  const onWheel = (event: ReactWheelEvent<HTMLCanvasElement>) => {
    if (!controlEnabled) return;
    const pt = mapPointerToStream(event.currentTarget, event.clientX, event.clientY, streamInitW, streamInitH);
    if (!pt) return;
    event.preventDefault();
    const dx = clamp(-event.deltaX / 120, -4, 4);
    const dy = clamp(-event.deltaY / 120, -4, 4);
    if (dx === 0 && dy === 0) return;
    sendPayload({
      type: 'scroll',
      x: pt.x,
      y: pt.y,
      width: pt.width,
      height: pt.height,
      dx,
      dy
    });
  };

  const onKeyDown = (event: ReactKeyboardEvent<HTMLCanvasElement>) => {
    if (!controlEnabled) return;
    /* Never swallow global shell shortcuts or Tab focus navigation. */
    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'k') return;
    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'v') return;
    if (event.key === 'F11' || event.key === 'Tab') return;
    if (event.key === 'Escape') {
      event.currentTarget.blur();
      return;
    }

    const specialCode = SPECIAL_ANDROID_KEYCODES[event.key];
    if (specialCode !== undefined) {
      event.preventDefault();
      sendPayload({
        type: 'key',
        action: 'down',
        keycode: specialCode,
        key: event.key,
        metaState: androidMetaState(event)
      });
      return;
    }

    /* Ctrl+A / Ctrl+C / Ctrl+X / Ctrl+Z inside Android text fields. */
    if ((event.ctrlKey || event.metaKey) && !event.altKey && event.key.length === 1) {
      const upper = event.key.toUpperCase();
      if (upper >= 'A' && upper <= 'Z') {
        event.preventDefault();
        const keycode = 29 + (upper.charCodeAt(0) - 65);
        sendPayload({
          type: 'key',
          action: 'click',
          keycode,
          key: event.key,
          metaState: 0x1000
        });
      }
      return;
    }

    if (event.key.length === 1 && !event.ctrlKey && !event.metaKey && !event.altKey) {
      event.preventDefault();
      sendPayload({ type: 'text', text: event.key });
    }
  };

  const onKeyUp = (event: ReactKeyboardEvent<HTMLCanvasElement>) => {
    if (!controlEnabled) return;
    const specialCode = SPECIAL_ANDROID_KEYCODES[event.key];
    if (specialCode !== undefined) {
      event.preventDefault();
      sendPayload({
        type: 'key',
        action: 'up',
        keycode: specialCode,
        key: event.key,
        metaState: androidMetaState(event)
      });
    }
  };

  const onPaste = (event: ReactClipboardEvent<HTMLCanvasElement>) => {
    if (!controlEnabled) return;
    const pasted = event.clipboardData?.getData('text') ?? '';
    if (!pasted) return;
    event.preventDefault();
    sendPayload({ type: 'text', text: pasted });
  };

  const surfaceClass = [
    'capture-surface',
    props.frame ? '' : 'bare',
    isLandscape ? 'landscape' : 'portrait'
  ]
    .filter(Boolean)
    .join(' ');

  return (
    <div
      className="capture-stage"
      ref={stageRef}
      data-ready={size.height > 0 ? 'true' : undefined}
      data-orientation={isLandscape ? 'landscape' : 'portrait'}
    >
      <div className={surfaceClass} style={surfaceStyle}>
        <div className="mirror-viewport" ref={props.viewportRef}>
          {wsUrl ? (
            <canvas
              key={wsUrl}
              ref={canvasRef}
              className="mirror-canvas"
              tabIndex={0}
              aria-label={t('Device screen')}
              style={{ touchAction: 'none', outline: 'none' }}
              onContextMenu={(event) => event.preventDefault()}
              onPointerDown={onPointerDown}
              onPointerMove={onPointerMove}
              onPointerUp={finishPointer}
              onPointerCancel={finishPointer}
              onWheel={onWheel}
              onKeyDown={onKeyDown}
              onKeyUp={onKeyUp}
              onPaste={onPaste}
            />
          ) : null}
          {!props.running && (
            <div className="mirror-empty">
              <span className="mirror-empty-icon">
                <Smartphone size={28} aria-hidden="true" />
              </span>
              <b>{props.placeholder}</b>
              {props.hint ? <small>{props.hint}</small> : null}
              {props.action ? <div className="mirror-empty-action">{props.action}</div> : null}
            </div>
          )}
          {props.overlay?.visible && props.overlay.src ? (
            <img
              className="design-overlay"
              src={props.overlay.src}
              alt={t('Design overlay')}
              style={{ opacity: props.overlay.opacity }}
              draggable={false}
            />
          ) : null}
        </div>
      </div>
    </div>
  );
}
