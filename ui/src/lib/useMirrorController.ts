import { useCallback, useRef, useState } from 'react';
import type { RefObject } from 'react';
import { api } from './api';
import { useMirrorSessions } from './backend';
import { useT } from './i18n';
import { AUTO_MAX_SIZE, canUseCanvasMirror, readBounds, resolveOptions } from './mirror';
import { identityOf } from './sessions';
import type { Device, LaunchedSession, MirrorOptions, MirrorSession, NoticeTone } from './types';

type ControllerInput = {
  serial: string;
  identity: string;
  devices: Device[];
  options: MirrorOptions;
  viewportRef: RefObject<HTMLDivElement | null>;
  onLivePage: () => boolean;
  showLivePage: () => void;
  notify: (tone: NoticeTone, text: string) => void;
  pushAction: (text: string) => void;
  select: (serial: string) => void;
};

export function useMirrorController(input: ControllerInput) {
  const t = useT();
  const sessions = useMirrorSessions('main');
  const active = sessions.find((session) => session.identity === input.identity) ?? null;
  const [launchedBy, setLaunchedBy] = useState<Record<string, LaunchedSession>>({});
  const [starting, setStarting] = useState<ReadonlySet<string>>(new Set());
  const inFlight = useRef(new Set<string>());
  const cancelled = useRef(new Set<string>());
  const latest = useRef({ input, sessions, active, t });
  latest.current = { input, sessions, active, t };

  const start = useCallback(async (serial: string, override?: MirrorOptions) => {
    const { input, t } = latest.current;
    const { notify, pushAction } = input;
    if (!serial) {
      notify('error', t('Select a device before starting the mirror.'));
      return;
    }
    const device = input.devices.find((entry) => entry.serial === serial);
    const key = device ? identityOf(device) : serial;
    if (inFlight.current.has(key)) return;
    inFlight.current.add(key);
    cancelled.current.delete(key);
    setStarting((current) => new Set(current).add(key));

    const chosen = override ?? input.options;
    const measured = input.viewportRef.current?.getBoundingClientRect() ?? null;
    const frame = measured && measured.width > 8 && measured.height > 8 ? measured : null;
    const viewport = frame ?? { width: 420, height: 900 };
    const launch = resolveOptions(chosen, viewport);
    const record = () =>
      setLaunchedBy((current) => ({
        ...current,
        [key]: {
          requested: chosen.maxSize,
          applied: launch.maxSize,
          renderDriver: chosen.renderDriver,
          renderFit: chosen.renderFit
        }
      }));

    try {
      let canvasFailure = '';
      if (canUseCanvasMirror(chosen, serial)) {
        const dpr = window.devicePixelRatio || 1;
        const size = (value: number) => Math.max(320, Math.round(value * dpr * 1.05));
        try {
          const stream = await api.startCanvasMirror(serial, launch, size(viewport.width), size(viewport.height));
          record();
          pushAction(`mirror start ${serial} (${stream.mode})`);
          input.showLivePage();
          return;
        } catch (error) {
          if (cancelled.current.has(key)) return;
          canvasFailure = String(error);
          console.warn('start_canvas_mirror', error);
        }
      }
      if (chosen.maxSize === AUTO_MAX_SIZE && !frame) {
        notify('error', canvasFailure || t('Open the Live page so the automatic mirror can measure the screen.'));
        return;
      }
      try {
        const bounds = readBounds(input.viewportRef.current, input.onLivePage());
        await api.startMirror(serial, launch, bounds);
        record();
        pushAction(`mirror start ${serial}${chosen.floating ? ` (${t('floating')})` : ''}`);
      } catch (error) {
        if (!cancelled.current.has(key)) notify('error', canvasFailure || String(error));
      }
    } finally {
      inFlight.current.delete(key);
      setStarting((current) => {
        const next = new Set(current);
        next.delete(key);
        return next;
      });
    }
  }, []);

  const halt = useCallback(async (target: MirrorSession): Promise<boolean> => {
    const { input, t } = latest.current;
    if (inFlight.current.has(target.identity)) cancelled.current.add(target.identity);
    try {
      await api.stopMirror(target.id);
      input.pushAction('mirror stop');
      return true;
    } catch (error) {
      input.notify('error', t('Could not stop the mirror. {error}', { error: String(error) }));
      return false;
    }
  }, []);

  const stop = useCallback(
    async (session?: MirrorSession | null) => {
      const target = session ?? latest.current.active;
      if (!target || !(await halt(target))) return;
      const { input, sessions } = latest.current;
      if (target.identity !== input.identity) return;
      const remaining = sessions.find((entry) => entry.identity !== target.identity);
      if (remaining) input.select(remaining.serial);
    },
    [halt]
  );

  const toggle = useCallback(async () => {
    const { input, active } = latest.current;
    if (active) await stop(active);
    else await start(input.serial);
  }, [start, stop]);

  const restart = useCallback(
    async (override?: MirrorOptions) => {
      const { input, active } = latest.current;
      if (active) await halt(active);
      await start(active?.serial ?? input.serial, override);
    },
    [start, halt]
  );

  return {
    sessions,
    active,
    starting,
    launched: active ? (launchedBy[active.identity] ?? null) : null,
    start,
    stop,
    toggle,
    restart
  };
}
