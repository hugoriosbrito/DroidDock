import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { LoaderCircle } from 'lucide-react';
import { PhoneStage } from './components/stage';
import { api } from './lib/api';
import { useMirrorSessions } from './lib/backend';
import { useT } from './lib/i18n';
import {
  canUseCanvasMirror, readBounds, resolveOptions, screenAspect, useDeviceGeometry, useMirrorBounds, windowAction
} from './lib/mirror';
import type { MirrorOptions, StudioBootstrap } from './lib/types';

export function Studio() {
  const t = useT();
  const viewportRef = useRef<HTMLDivElement>(null);
  const sessions = useMirrorSessions('studio');
  const session = sessions[0] ?? null;
  const [controlOn, setControlOn] = useState(true);
  const [failed, setFailed] = useState<string | null>(null);
  const claimed = useRef(false);

  const geometry = useDeviceGeometry(session?.serial);
  useMirrorBounds(viewportRef, Boolean(session && !session.wsUrl), true, session?.id ?? '');

  const start = useCallback(async (serial: string, options: MirrorOptions) => {
    setControlOn(options.control !== false);
    const frame = viewportRef.current?.getBoundingClientRect() ?? null;
    const resolved = resolveOptions(options, frame);

    if (canUseCanvasMirror(resolved, serial)) {
      try {
        const dpr = window.devicePixelRatio || 1;
        const maxWidth = frame && frame.width > 8 ? Math.round(frame.width * dpr * 1.05) : 1080;
        const maxHeight = frame && frame.height > 8 ? Math.round(frame.height * dpr * 1.05) : 2400;
        await api.startCanvasMirror(serial, resolved, maxWidth, maxHeight);
        return;
      } catch (error) {
        console.warn('start_canvas_mirror', error);
      }
    }

    await api.startMirror(serial, resolved, readBounds(viewportRef.current, true));
  }, []);

  useEffect(() => {
    if (claimed.current) return;
    claimed.current = true;
    void invoke<StudioBootstrap | null>('studio_bootstrap')
      .then(async (bootstrap) => {
        if (bootstrap) await start(bootstrap.serial, bootstrap.options);
        else setFailed(t('No capture session. Open Studio from the main window.'));
      })
      .catch((error) => {
        console.error('studio start', error);
        setFailed(t('Failed to start the capture.'));
      });
  }, [start, t]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'F11') {
        event.preventDefault();
        void windowAction('toggle-fullscreen');
      }
      if (event.key === 'Escape') void windowAction('close');
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, []);

  return (
    <main className="capture-only-shell">
      <section className="capture-only-stage">
        <PhoneStage
          viewportRef={viewportRef}
          aspect={
            session && session.width > 0 && session.height > 0
              ? session.width / session.height
              : screenAspect(geometry)
          }
          frame={false}
          running={Boolean(session)}
          wsUrl={session?.wsUrl}
          streamSize={session ? { width: session.width, height: session.height } : undefined}
          control={controlOn}
          placeholder={failed ?? t('Preparing capture')}
          veil={
            session?.phase === 'reconnecting' ? (
              <>
                <LoaderCircle size={20} className="spin" aria-hidden="true" />
                <b>{t('Reconnecting to the phone')}</b>
              </>
            ) : null
          }
        />
      </section>
    </main>
  );
}

export default Studio;
