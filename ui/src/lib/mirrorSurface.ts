import type { WorkerOutMessage } from '../workers/mirrorDecoder.worker';

export type StreamSize = { width: number; height: number };

export type SurfaceHandlers = {
  onFps: (fps: number) => void;
  onError: (message: string) => void;
  onClosed: () => void;
};

export type MirrorSurface = {
  size: () => StreamSize;
  send: (payload: Record<string, unknown>) => void;
  capture: () => string | null;
  dispose: () => void;
};

let focused: MirrorSurface | null = null;

export function focusSurface(surface: MirrorSurface): () => void {
  focused = surface;
  return () => {
    if (focused === surface) focused = null;
  };
}

export function captureLiveMirrorDataUrl(): string | null {
  return focused?.capture() ?? null;
}

const HARDWARE_COMMANDS = new Set([
  'back', 'home', 'recents', 'power', 'volume_up', 'volume_down', 'rotate', 'notifications'
]);

export function sendLiveMirrorCommand(rawKey: string): boolean {
  const cmd = rawKey === 'apps' ? 'recents' : rawKey;
  if (!focused || !HARDWARE_COMMANDS.has(cmd)) return false;
  focused.send({ type: 'command', cmd });
  return true;
}

export function createMirrorSurface(
  host: HTMLElement,
  wsUrl: string,
  initial: StreamSize,
  handlers: SurfaceHandlers
): MirrorSurface {
  const canvas = document.createElement('canvas');
  canvas.className = 'mirror-canvas';
  host.appendChild(canvas);
  const worker = new Worker(new URL('../workers/mirrorDecoder.worker.ts', import.meta.url), { type: 'module' });
  let size = initial;
  let painted = false;

  worker.onmessage = (event: MessageEvent<WorkerOutMessage>) => {
    const message = event.data;
    if (message.type === 'geometry') size = { width: message.width, height: message.height };
    else if (message.type === 'frame-ready') painted = true;
    else if (message.type === 'fps') handlers.onFps(message.fps);
    else if (message.type === 'error') handlers.onError(message.message);
    else if (message.type === 'closed') handlers.onClosed();
  };

  const offscreen = canvas.transferControlToOffscreen();
  worker.postMessage({ type: 'init', canvas: offscreen, wsUrl }, [offscreen]);

  return {
    size: () => size,
    send: (payload) => worker.postMessage({ type: 'send', payload: JSON.stringify(payload) }),
    capture: () => {
      if (!painted) return null;
      try {
        const url = canvas.toDataURL('image/png');
        return url.startsWith('data:image/') && url.length > 64 ? url : null;
      } catch {
        return null;
      }
    },
    dispose: () => {
      worker.terminate();
      canvas.remove();
    }
  };
}
