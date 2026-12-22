import { useCallback, useEffect, useRef, useState } from 'react';
import { QRCodeSVG } from 'qrcode.react';
import { Check, LoaderCircle, RefreshCw, Smartphone, TriangleAlert, Wifi, X } from 'lucide-react';
import { ModalSurface } from './dialog';
import { CopyButton, IconButton } from './kit';
import { api } from '../lib/api';
import { follow } from '../lib/backend';
import { useT } from '../lib/i18n';
import type { Pairing, PairingStep } from '../lib/types';
import { pairingCommand, pairingInstance, pairingPassword, pairingPayload } from '../lib/wifipair';

type Phase = 'scan' | 'pairing' | 'connecting' | 'need-connect' | 'connected' | 'error';

function hostOf(endpoint: string): string {
  const colon = endpoint.lastIndexOf(':');
  return colon > 0 ? endpoint.slice(0, colon) : '';
}

export function WifiPairDialog(props: { open: boolean; onClose: () => void; onPaired: () => void }) {
  const t = useT();
  const [round, setRound] = useState(0);
  const { onClose } = props;

  const close = useCallback(() => {
    void api.cancelWifiPairing();
    onClose();
  }, [onClose]);

  return (
    <ModalSurface open={props.open} onClose={close} ariaLabel={t('Pair over Wi-Fi')} className="palette wp-dialog">
      <header className="wp-head">
        <h2>{t('Pair over Wi-Fi')}</h2>
        <IconButton size="sm" tip={t('Close (Esc)')} aria-label={t('Close')} onClick={close}>
          <X size={14} />
        </IconButton>
      </header>
      {props.open ? (
        <PairSession
          key={round}
          onPaired={props.onPaired}
          onNewCode={() => {
            void api.cancelWifiPairing();
            setRound((current) => current + 1);
          }}
        />
      ) : null}
    </ModalSurface>
  );
}

function PairSession(props: { onPaired: () => void; onNewCode: () => void }) {
  const t = useT();
  const [instance] = useState(() => pairingInstance());
  const [password] = useState(() => pairingPassword());
  const [listening, setListening] = useState(0);
  const [phase, setPhase] = useState<Phase>('scan');
  const [address, setAddress] = useState('');
  const [problem, setProblem] = useState('');
  const [targets, setTargets] = useState<string[]>([]);
  const [connectAddr, setConnectAddr] = useState('');
  const [busy, setBusy] = useState('');
  const [manual, setManual] = useState({ address: '', code: '' });
  const alive = useRef(true);
  const paired = useRef(props.onPaired);
  paired.current = props.onPaired;

  const finish = useCallback((result: Pairing) => {
    setAddress(result.address);
    setProblem('');
    paired.current();
    if (result.serial) {
      setPhase('connected');
      return;
    }
    const host = hostOf(result.address);
    setTargets(result.candidates);
    setConnectAddr(host ? `${host}:` : '');
    setPhase('need-connect');
  }, []);

  const fail = useCallback((issue: unknown) => {
    setProblem(String(issue));
    setPhase('error');
  }, []);

  useEffect(() => {
    alive.current = true;
    const stop = follow<PairingStep>('wifi-pairing', ({ step, address: target }) => {
      setAddress(target);
      setProblem('');
      setPhase(step);
    });
    return () => {
      alive.current = false;
      stop();
    };
  }, []);

  useEffect(() => {
    void api
      .wifiPairByQr(instance, password)
      .then((result) => {
        if (alive.current && result) finish(result);
      })
      .catch((issue) => {
        if (alive.current) fail(issue);
      });
  }, [instance, password, listening, finish, fail]);

  const connectTo = async (target: string) => {
    const clean = target.trim();
    if (!clean) return;
    setBusy(clean);
    try {
      await api.wifiConnect(clean);
      if (!alive.current) return;
      paired.current();
      setTargets([]);
      setProblem('');
      setPhase('connected');
    } catch (issue) {
      if (alive.current) setProblem(String(issue));
    } finally {
      if (alive.current) setBusy('');
    }
  };

  const code = manual.code.trim();
  const manualAddress = manual.address.trim();

  const runManual = async () => {
    if (!code || busy) return;
    setBusy('manual');
    setProblem('');
    setPhase('pairing');
    try {
      const result = await api.wifiPair(manualAddress || null, code);
      if (alive.current && result) finish(result);
    } catch (issue) {
      if (!alive.current) return;
      fail(issue);
      setListening((current) => current + 1);
    } finally {
      if (alive.current) setBusy('');
    }
  };

  const status: Record<Phase, string> = {
    scan: t('Waiting for the phone to read the QR code…'),
    pairing: address ? t('Pairing with {address}…', { address }) : t('Looking for the phone…'),
    connecting: t('Paired. Connecting…'),
    'need-connect': t('Paired. Enter the wireless debugging address to connect.'),
    connected: t('Connected. The phone appears in the list and reconnects on its own.'),
    error: t('Pairing failed.')
  };
  const working = phase === 'pairing' || phase === 'connecting';
  const tone = phase === 'error' ? 'wp-status error' : phase === 'connected' ? 'wp-status done' : 'wp-status';

  return (
    <>
      <p className="wp-lead">
        {t('On the phone, open Developer options, then Wireless debugging, then Pair device with QR code.')}
      </p>

      <div className="wp-body">
        <div className="wp-qr">
          <QRCodeSVG
            value={pairingPayload(instance, password)}
            size={184}
            level="M"
            marginSize={2}
            bgColor="#ffffff"
            fgColor="#090b0e"
          />
        </div>

        <div className="wp-side">
          <div className={tone} role="status">
            {phase === 'error' ? (
              <TriangleAlert size={13} />
            ) : phase === 'connected' ? (
              <Check size={13} />
            ) : working ? (
              <LoaderCircle size={13} className="spin" />
            ) : (
              <Wifi size={13} />
            )}
            <span>{status[phase]}</span>
          </div>
          <dl className="kv wp-facts">
            <dt>{t('Instance')}</dt>
            <dd className="mono">{instance}</dd>
            <dt>{t('Pairing code')}</dt>
            <dd className="mono wp-code">{password}</dd>
            {address ? (
              <>
                <dt>{t('Address')}</dt>
                <dd className="mono">{address}</dd>
              </>
            ) : null}
          </dl>
          <div className="wp-side-actions">
            <button type="button" className="emu-btn ghost" onClick={props.onNewCode}>
              <RefreshCw size={13} /> {t('New code')}
            </button>
            <CopyButton value={pairingPayload(instance, password)} label={t('Copy payload')} />
          </div>
        </div>
      </div>

      {problem ? (
        <pre className="mono vw-out wp-note" role="alert">
          {problem}
        </pre>
      ) : null}

      {phase === 'need-connect' ? (
        <div className="wp-sec">
          <span className="wp-label">{t('Connect device')}</span>
          {targets.length > 0 ? (
            <div className="vw-chips">
              {targets.map((target) => (
                <button
                  key={target}
                  type="button"
                  className="emu-btn"
                  disabled={Boolean(busy)}
                  onClick={() => void connectTo(target)}
                >
                  <Smartphone size={12} /> {target}
                </button>
              ))}
            </div>
          ) : null}
          <form
            className="wp-manual"
            onSubmit={(event) => {
              event.preventDefault();
              void connectTo(connectAddr);
            }}
          >
            <label className="field">
              <span>{t('Connection address (ip:port)')}</span>
              <input
                type="text"
                className="mono"
                value={connectAddr}
                placeholder="192.168.0.10:37123"
                onChange={(event) => setConnectAddr(event.target.value)}
              />
            </label>
            <button type="submit" className="emu-btn primary" disabled={Boolean(busy) || !connectAddr.trim()}>
              {t('Connect')}
            </button>
          </form>
        </div>
      ) : null}

      <div className="wp-sec">
        <span className="wp-label">{t('Or type the code shown on the phone')}</span>
        <form
          className="wp-manual"
          onSubmit={(event) => {
            event.preventDefault();
            void runManual();
          }}
        >
          <label className="field">
            <span>{t('Pairing code')}</span>
            <input
              type="text"
              inputMode="numeric"
              className="mono"
              value={manual.code}
              placeholder="515109"
              onChange={(event) => setManual((current) => ({ ...current, code: event.target.value }))}
            />
          </label>
          <label className="field">
            <span>{t('Address (optional)')}</span>
            <input
              type="text"
              className="mono"
              value={manual.address}
              placeholder={t('found automatically')}
              onChange={(event) => setManual((current) => ({ ...current, address: event.target.value }))}
            />
          </label>
          <button type="submit" className={code ? 'emu-btn primary' : 'emu-btn'} disabled={Boolean(busy) || !code}>
            {busy === 'manual' ? <LoaderCircle size={13} className="spin" /> : null} {t('Pair')}
          </button>
        </form>
        {manualAddress && code ? <p className="wp-hint mono">{pairingCommand(manualAddress, code)}</p> : null}
      </div>
    </>
  );
}
