/* The capture-only Studio window: one mirrored surface, no chrome, ready to be
   picked up by OBS. The main window opens it through `open_studio`; this file
   claims the pending bootstrap and starts the 60 FPS canvas mirror (falling back
   cleanly to `start_mirror` when needed). */
import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { PhoneStage } from './components/stage';
import { api } from './lib/api';
import { useT } from './lib/i18n';
import {
  canUseCanvasMirror,
  readBounds,
  resolveOptions,
  screenAspect,
  useDeviceGeometry,
  useMirrorBounds,
  windowAction
} from './lib/mirror';
import type { Device, MirrorOptions, MirrorStreamInfo, StudioBootstrap } from './lib/types';

export function Studio() {
  const t = useT();
  const viewportRef = useRef<HTMLDivElement>(null);
  const [devices, setDevices] = useState<Device[]>([]);
  const [serial, setSerial] = useState<string | null>(null);
  const [running, setRunning] = useState(false);
  const [stream, setStream] = useState<MirrorStreamInfo | null>(null);
  const [controlOn, setControlOn] = useState(true);
  const [failed, setFailed] = useState<string | null>(null);

  const device =
    devices.find((item) => item.serial === serial) ??
    devices.find((item) => item.state === 'device') ??
    null;
  const geometry = useDeviceGeometry(device?.serial, running);
  const mirrorMode = stream?.wsUrl ? stream.mode : 'embedded-hwnd';
  useMirrorBounds(viewportRef, running, true, mirrorMode);

  const start = useCallback(async (targetSerial: string, options: MirrorOptions) => {
    setControlOn(options.control !== false);
    const frame = viewportRef.current?.getBoundingClientRect() ?? null;
    const resolved = resolveOptions(options, frame);

    if (canUseCanvasMirror(resolved, targetSerial)) {
      try {
        const dpr = window.devicePixelRatio || 1;
        const maxWidth = frame && frame.width > 8 ? Math.round(frame.width * dpr * 1.05) : 1080;
        const maxHeight = frame && frame.height > 8 ? Math.round(frame.height * dpr * 1.05) : 2400;
        const info = await api.startCanvasMirror(targetSerial, resolved, maxWidth, maxHeight);
        setStream(info);
        setRunning(true);
        return;
      } catch {
        setStream(null);
      }
    }

    try {
      await invoke('start_mirror', {
        serial: targetSerial,
        options: resolved,
        bounds: readBounds(viewportRef.current, true)
      });
      setStream(null);
      setRunning(true);
    } catch (error) {
      console.error('start_mirror failed', error);
      setFailed(t('Failed to start the capture.'));
    }
  }, [t]);

  useEffect(() => {
    let claimed = false;
    let attempts = 0;
    let timer: number | null = null;
    const stop = () => {
      if (timer !== null) {
        window.clearInterval(timer);
        timer = null;
      }
    };
    void (async () => {
      try {
        setDevices(await invoke<Device[]>('list_devices'));
      } catch (error) {
        console.error(error);
      }
    })();
    const claim = async () => {
      if (claimed) {
        stop();
        return;
      }
      const viewport = viewportRef.current?.getBoundingClientRect();
      if (!viewport || viewport.width < 8 || viewport.height < 8) return;
      attempts += 1;
      const bootstrap = await invoke<StudioBootstrap | null>('studio_bootstrap').catch(() => null);
      if (bootstrap) {
        claimed = true;
        stop();
        setSerial(bootstrap.serial);
        await start(bootstrap.serial, bootstrap.options);
        return;
      }
      if (attempts >= 20) {
        claimed = true;
        stop();
        setFailed(t('No capture session. Open Studio from the main window.'));
      }
    };
    void claim();
    timer = window.setInterval(() => {
      void claim();
    }, 250);
    return () => stop();
  }, [start, t]);

  useEffect(() => {
    let dispose: (() => void) | undefined;
    void listen<unknown>('mirror-stopped', (event) => {
      const owner = typeof event.payload === 'string' ? event.payload : '';
      if (owner && owner !== 'studio') return;
      setRunning(false);
      setStream(null);
    }).then((unlisten) => {
      dispose = unlisten;
    });
    void invoke<boolean>('mirror_running').then(setRunning).catch(() => {});
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'F11') {
        event.preventDefault();
        void windowAction('toggle-fullscreen');
      }
      if (event.key === 'Escape') void windowAction('close');
    };
    window.addEventListener('keydown', onKeyDown);
    return () => {
      dispose?.();
      window.removeEventListener('keydown', onKeyDown);
    };
  }, []);

  return (
    <main className="capture-only-shell">
      <section className="capture-only-stage">
        <PhoneStage
          viewportRef={viewportRef}
          aspect={screenAspect(geometry)}
          frame={false}
          running={running}
          stream={stream}
          control={controlOn}
          placeholder={failed ?? t('Preparing capture')}
        />
      </section>
    </main>
  );
}

export default Studio;
