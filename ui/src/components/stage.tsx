import type {
  ClipboardEvent as ReactClipboardEvent,
  CSSProperties,
  KeyboardEvent as ReactKeyboardEvent,
  PointerEvent as ReactPointerEvent,
  ReactNode,
  Ref
} from 'react';
import { useEffect, useRef } from 'react';
import { Smartphone } from 'lucide-react';
import { BEZEL, useStageFit } from '../lib/mirror';
import { createMirrorSurface, focusSurface } from '../lib/mirrorSurface';
import type { MirrorSurface, StreamSize } from '../lib/mirrorSurface';
import { useT } from '../lib/i18n';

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
  if (event.shiftKey) meta |= 0x0001;
  if (event.altKey) meta |= 0x0002;
  if (event.ctrlKey) meta |= 0x1000;
  if (event.metaKey) meta |= 0x10000;
  return meta;
}

function clamp(value: number, min: number, max: number): number {
  return value < min ? min : value > max ? max : value;
}

type Point = { x: number; y: number; width: number; height: number };

function mapPointerToStream(element: HTMLElement, clientX: number, clientY: number, stream: StreamSize): Point | null {
  const rect = element.getBoundingClientRect();
  if (rect.width < 2 || rect.height < 2) return null;
  const streamW = Math.max(1, stream.width || Math.round(rect.width));
  const streamH = Math.max(1, stream.height || Math.round(rect.height));

  const boxRatio = rect.width / rect.height;
  const streamRatio = streamW / streamH;
  const contentW = boxRatio > streamRatio ? rect.height * streamRatio : rect.width;
  const contentH = boxRatio < streamRatio ? rect.width / streamRatio : rect.height;
  const offsetX = (rect.width - contentW) * 0.5;
  const offsetY = (rect.height - contentH) * 0.5;

  const nx = clamp((clientX - rect.left - offsetX) / Math.max(1, contentW), 0, 1);
  const ny = clamp((clientY - rect.top - offsetY) / Math.max(1, contentH), 0, 1);

  return { x: Math.round(nx * streamW), y: Math.round(ny * streamH), width: streamW, height: streamH };
}

export type PhoneStageProps = {
  viewportRef?: Ref<HTMLDivElement>;
  aspect: number;
  frame: boolean;
  running: boolean;
  wsUrl?: string | null;
  streamSize?: StreamSize;
  primary?: boolean;
  control?: boolean;
  label?: string;
  placeholder: string;
  hint?: string;
  action?: ReactNode;
  overlay?: { src: string; opacity: number; visible: boolean } | null;
  veil?: ReactNode;
  onStreamFps?: (fps: number) => void;
  onStreamError?: (message: string) => void;
  onStreamClosed?: () => void;
};

export function PhoneStage(props: PhoneStageProps) {
  const t = useT();
  const stageRef = useRef<HTMLDivElement>(null);
  const hostRef = useRef<HTMLDivElement>(null);
  const surfaceRef = useRef<MirrorSurface | null>(null);
  const pointers = useRef<Map<number, { x: number; y: number }>>(new Map());
  const latest = useRef(props);
  latest.current = props;

  const effectiveAspect = props.aspect > 0 ? props.aspect : 9 / 20;
  const isLandscape = effectiveAspect > 1.05;
  const size = useStageFit(stageRef, effectiveAspect);
  const bezelW = props.frame ? BEZEL.side * 2 : 0;
  const bezelH = props.frame ? BEZEL.top + BEZEL.bottom : 0;
  const surfaceStyle = {
    '--phone-aspect': String(effectiveAspect),
    ...(size.width > 0 && size.height > 0
      ? { width: `${size.width + bezelW}px`, height: `${size.height + bezelH}px` }
      : {})
  } as CSSProperties;

  const wsUrl = props.running && props.wsUrl ? props.wsUrl : '';
  const controlEnabled = props.control !== false;
  const primary = props.primary !== false;

  const send = (payload: Record<string, unknown>) => surfaceRef.current?.send(payload);

  const pointAt = (element: HTMLElement, clientX: number, clientY: number): Point | null => {
    const stream = surfaceRef.current?.size();
    return stream ? mapPointerToStream(element, clientX, clientY, stream) : null;
  };

  useEffect(() => {
    const host = hostRef.current;
    if (!wsUrl || !host) return;
    const activePointers = pointers.current;
    const surface = createMirrorSurface(host, wsUrl, latest.current.streamSize ?? { width: 0, height: 0 }, {
      onFps: (fps) => latest.current.onStreamFps?.(fps),
      onError: (message) => latest.current.onStreamError?.(message),
      onClosed: () => latest.current.onStreamClosed?.()
    });
    surfaceRef.current = surface;

    const onWheel = (event: WheelEvent) => {
      if (latest.current.control === false) return;
      const point = mapPointerToStream(host, event.clientX, event.clientY, surface.size());
      if (!point) return;
      event.preventDefault();
      const dx = clamp(-event.deltaX / 120, -4, 4);
      const dy = clamp(-event.deltaY / 120, -4, 4);
      if (dx !== 0 || dy !== 0) surface.send({ type: 'scroll', ...point, dx, dy });
    };
    host.addEventListener('wheel', onWheel, { passive: false });

    return () => {
      host.removeEventListener('wheel', onWheel);
      activePointers.clear();
      surfaceRef.current = null;
      surface.dispose();
    };
  }, [wsUrl]);

  useEffect(() => {
    const surface = surfaceRef.current;
    if (!primary || !surface) return;
    return focusSurface(surface);
  }, [primary, wsUrl]);

  useEffect(() => {
    if (!wsUrl || size.width < 8 || size.height < 8) return;
    const dpr = window.devicePixelRatio || 1;
    surfaceRef.current?.send({
      type: 'resize',
      maxWidth: Math.max(320, Math.round(size.width * dpr * 1.05)),
      maxHeight: Math.max(320, Math.round(size.height * dpr * 1.05))
    });
  }, [wsUrl, size.width, size.height]);

  const touch = (action: 'down' | 'move' | 'up', pointerId: number, point: Point, buttons: number, pressure: number) =>
    send({ type: 'touch', action, pointerId, ...point, buttons, pressure });

  const onPointerDown = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (!controlEnabled) return;
    event.currentTarget.focus({ preventScroll: true });

    if (event.pointerType === 'mouse' && (event.button === 1 || event.button === 2)) {
      event.preventDefault();
      send({ type: 'command', cmd: event.button === 2 ? 'back' : 'home' });
      return;
    }
    if (event.pointerType === 'mouse' && event.button !== 0) return;

    const point = pointAt(event.currentTarget, event.clientX, event.clientY);
    if (!point) return;
    if (event.nativeEvent.isTrusted) event.currentTarget.setPointerCapture(event.pointerId);
    pointers.current.set(event.pointerId, { x: point.x, y: point.y });
    touch('down', event.pointerId, point, event.buttons || 1, event.pressure > 0 ? event.pressure : 1);
  };

  const onPointerMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    const previous = pointers.current.get(event.pointerId);
    if (!controlEnabled || !previous) return;
    const point = pointAt(event.currentTarget, event.clientX, event.clientY);
    if (!point || (point.x === previous.x && point.y === previous.y)) return;
    previous.x = point.x;
    previous.y = point.y;
    touch('move', event.pointerId, point, event.buttons || 1, event.pressure > 0 ? event.pressure : 1);
  };

  const finishPointer = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (!pointers.current.delete(event.pointerId) || !controlEnabled) return;
    const point = pointAt(event.currentTarget, event.clientX, event.clientY);
    if (point) touch('up', event.pointerId, point, 0, 0);
  };

  const sendKey = (action: 'down' | 'up' | 'click', keycode: number, key: string, metaState: number) =>
    send({ type: 'key', action, keycode, key, metaState });

  const onKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (!controlEnabled) return;
    const shortcut = event.ctrlKey || event.metaKey;
    if (shortcut && ['k', 'v'].includes(event.key.toLowerCase())) return;
    if (event.key === 'F11' || event.key === 'Tab') return;
    if (event.key === 'Escape') {
      event.currentTarget.blur();
      return;
    }

    const specialCode = SPECIAL_ANDROID_KEYCODES[event.key];
    if (specialCode !== undefined) {
      event.preventDefault();
      sendKey('down', specialCode, event.key, androidMetaState(event));
      return;
    }

    if (shortcut && !event.altKey && event.key.length === 1) {
      const upper = event.key.toUpperCase();
      if (upper >= 'A' && upper <= 'Z') {
        event.preventDefault();
        sendKey('click', 29 + (upper.charCodeAt(0) - 65), event.key, 0x1000);
      }
      return;
    }

    if (event.key.length === 1 && !shortcut && !event.altKey) {
      event.preventDefault();
      send({ type: 'text', text: event.key });
    }
  };

  const onKeyUp = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    const specialCode = SPECIAL_ANDROID_KEYCODES[event.key];
    if (!controlEnabled || specialCode === undefined) return;
    event.preventDefault();
    sendKey('up', specialCode, event.key, androidMetaState(event));
  };

  const onPaste = (event: ReactClipboardEvent<HTMLDivElement>) => {
    const pasted = event.clipboardData?.getData('text') ?? '';
    if (!controlEnabled || !pasted) return;
    event.preventDefault();
    send({ type: 'text', text: pasted });
  };

  const surfaceClass = ['capture-surface', props.frame ? '' : 'bare', isLandscape ? 'landscape' : 'portrait']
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
            <div
              ref={hostRef}
              className="mirror-host"
              tabIndex={0}
              role="application"
              aria-label={props.label ?? t('Device screen')}
              onContextMenu={(event) => event.preventDefault()}
              onPointerDown={onPointerDown}
              onPointerMove={onPointerMove}
              onPointerUp={finishPointer}
              onPointerCancel={finishPointer}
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
          {props.veil ? <div className="mirror-veil" role="status">{props.veil}</div> : null}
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
