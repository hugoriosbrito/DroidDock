import { useRef } from 'react';
import type { RefObject } from 'react';
import { Loader2, Play, X } from 'lucide-react';
import { PhoneStage } from './stage';
import { IconButton } from './kit';
import { screenAspect } from '../lib/mirror';
import { connectionLabel, deckIdentities, identityOf } from '../lib/sessions';
import { useT } from '../lib/i18n';
import type { Device, Geometry, MirrorSession } from '../lib/types';

export type PhoneDeckProps = {
  devices: Device[];
  serial: string;
  identity: string;
  sessions: MirrorSession[];
  starting: ReadonlySet<string>;
  viewportRef: RefObject<HTMLDivElement | null>;
  anchor: string;
  geometry: Geometry | null;
  control: boolean;
  floating: boolean;
  fpsById: Record<string, number>;
  onFps: (id: string, fps: number) => void;
  onStreamError: (message: string) => void;
  onSelectDevice: (serial: string) => void;
  onStartMirror: () => void;
  onStopSession: (session: MirrorSession) => void;
};

export function PhoneDeck(props: PhoneDeckProps) {
  const t = useT();
  const order = useRef<string[]>([]);
  const present = deckIdentities(props.sessions, props.starting, props.identity);
  for (const identity of present) {
    if (!order.current.includes(identity)) order.current.push(identity);
  }
  const panes = order.current.filter((identity) => present.includes(identity));

  const deviceOf = (identity: string, session: MirrorSession | null) => {
    if (identity === props.identity) return props.devices.find((device) => device.serial === props.serial) ?? null;
    return (
      props.devices.find((device) => device.serial === session?.serial) ??
      props.devices.find((device) => identityOf(device) === identity) ??
      null
    );
  };

  return (
    <div className="lv-stage">
      {(panes.length ? panes : ['']).map((identity) => {
        const session = props.sessions.find((entry) => entry.identity === identity) ?? null;
        const device = deviceOf(identity, session);
        const serial = session?.serial ?? device?.serial ?? '';
        const name = device?.model || serial || 'DroidDock';
        const selected = identity === props.identity;
        const pending = !session && props.starting.has(identity);
        const reconnecting = session?.phase === 'reconnecting';
        const aspect =
          session && session.width > 0 && session.height > 0
            ? session.width / session.height
            : screenAspect(selected ? props.geometry : null);
        const live = session?.phase === 'live';
        const fps = session ? (session.wsUrl ? (props.fpsById[session.id] ?? 0) : session.fps) : 0;
        const select = () => {
          if (!selected && serial) props.onSelectDevice(serial);
        };

        return (
          <section
            key={identity || 'empty'}
            className="lv-pane"
            data-active={selected ? 'true' : undefined}
            aria-label={name}
            onPointerDownCapture={select}
          >
            {panes.length > 1 ? (
              <header className="lv-pane-head">
                <button type="button" className="lv-pane-name" aria-pressed={selected} onClick={select}>
                  <b>{name}</b>
                </button>
                {session ? (
                  <IconButton
                    size="sm"
                    tip={t('Stop mirroring {name}', { name })}
                    aria-label={t('Stop mirroring {name}', { name })}
                    onClick={() => props.onStopSession(session)}
                  >
                    <X size={13} />
                  </IconButton>
                ) : null}
              </header>
            ) : null}
            <PhoneStage
              viewportRef={identity === props.anchor ? props.viewportRef : undefined}
              aspect={aspect}
              frame
              running={Boolean(session)}
              wsUrl={session?.wsUrl}
              streamSize={session ? { width: session.width, height: session.height } : undefined}
              primary={selected}
              control={props.control}
              label={t('Screen of {name}', { name })}
              onStreamFps={session ? (value) => props.onFps(session.id, value) : undefined}
              onStreamError={props.onStreamError}
              placeholder={serial ? name : 'DroidDock'}
              hint={
                pending
                  ? undefined
                  : serial
                    ? t('Start mirroring to see the device screen.')
                    : t('Select a device and start mirroring.')
              }
              action={
                serial && selected && !session && !pending ? (
                  <button type="button" className="emu-btn primary" onClick={props.onStartMirror}>
                    <Play size={14} /> {t('Start mirror')}
                  </button>
                ) : null
              }
              veil={
                reconnecting ? (
                  <>
                    <Loader2 size={20} className="spin" aria-hidden="true" />
                    <b>{t('Reconnecting to {name}', { name })}</b>
                    <small>{t('The mirror resumes on its own when the phone is back.')}</small>
                    {session?.reason ? <small className="mirror-veil-reason">{session.reason}</small> : null}
                    <button type="button" className="emu-btn sm" onClick={() => session && props.onStopSession(session)}>
                      {t('Stop mirror')}
                    </button>
                  </>
                ) : pending || session?.phase === 'starting' ? (
                  <>
                    <Loader2 size={20} className="spin" aria-hidden="true" />
                    <b>{t('Starting the mirror')}</b>
                  </>
                ) : session && !session.wsUrl && props.floating ? (
                  <b>{t('Mirroring in a floating window')}</b>
                ) : null
              }
            />
            {session || pending ? (
              <footer className="lv-pane-meta">
                <span className="lv-pane-fps" data-live={live ? 'true' : undefined}>
                  {live ? (
                    <>
                      <b>{fps}</b> FPS
                    </>
                  ) : (
                    t(reconnecting ? 'reconnecting' : 'starting')
                  )}
                </span>
                <span>{t(connectionLabel(serial, device?.transport))}</span>
              </footer>
            ) : null}
          </section>
        );
      })}
    </div>
  );
}
