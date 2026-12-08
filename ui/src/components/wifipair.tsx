/* Wireless debugging pairing (Android 11+), rendered inside a native Top-Layer
   `<dialog>` (`ModalSurface`) so `Escape` and backdrop light-dismiss work
   reliably from anywhere inside the modal. */
import { useCallback, useEffect, useRef, useState } from 'react';
import { QRCodeSVG } from 'qrcode.react';
import { Check, LoaderCircle, RefreshCw, Smartphone, TriangleAlert, Wifi, X } from 'lucide-react';
import { ModalSurface } from './dialog';
import { CopyButton, IconButton } from './kit';
import { api } from '../lib/api';
import { useT } from '../lib/i18n';
import { pairingCommand, pairingInstance, pairingPassword, pairingPayload } from '../lib/wifipair';

type Phase = 'scan' | 'pairing' | 'paired' | 'need-connect' | 'connected' | 'error';

/** Extracts the host/IP prefix from `192.168.0.10:41234` or `[::1]:41234`. */
function extractHost(endpoint: string): string {
  const trimmed = endpoint.trim();
  if (trimmed.startsWith('[')) {
    const close = trimmed.indexOf(']');
    return close > 0 ? trimmed.slice(0, close + 1) : '';
  }
  const colon = trimmed.lastIndexOf(':');
  return colon > 0 ? trimmed.slice(0, colon) : '';
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => window.setTimeout(resolve, ms));
}

export function WifiPairDialog(props: {
  open?: boolean;
  onClose: () => void;
  /** Called once a device has actually been paired/attached. */
  onPaired: () => void;
}) {
  const t = useT();
  const open = props.open !== false;

  const [instance, setInstance] = useState(() => pairingInstance());
  const [password, setPassword] = useState(() => pairingPassword());
  const [phase, setPhase] = useState<Phase>('scan');
  const [address, setAddress] = useState('');
  const [note, setNote] = useState('');
  const [mdnsNote, setMdnsNote] = useState('');
  const [targets, setTargets] = useState<string[]>([]);
  const [connectAddr, setConnectAddr] = useState('');
  const [busy, setBusy] = useState('');
  const [manual, setManual] = useState({ address: '', code: '' });

  const paired = useRef(props.onPaired);
  paired.current = props.onPaired;
  const pairLockRef = useRef(false);

  const payload = pairingPayload(instance, password);

  const restart = useCallback(() => {
    pairLockRef.current = false;
    setInstance(pairingInstance());
    setPassword(pairingPassword());
    setPhase('scan');
    setAddress('');
    setNote('');
    setMdnsNote('');
    setTargets([]);
    setConnectAddr('');
  }, []);

  const pair = useCallback(async (target: string, code: string) => {
    if (pairLockRef.current) return;
    pairLockRef.current = true;
    setAddress(target);
    setNote('');
    setMdnsNote('');
    setPhase('pairing');
    try {
      const out = await api.wifiPair(target, code);
      setNote(out.trim());
      setPhase('paired');
    } catch (issue) {
      setNote(String(issue));
      setPhase('error');
    } finally {
      pairLockRef.current = false;
    }
  }, []);

  /* Sequential mDNS polling with in-flight isolation and immediate stop if the
     host adb mDNS daemon is unavailable (never spins forever). */
  useEffect(() => {
    if (!open || phase !== 'scan') return;
    let alive = true;
    let timer = 0;

    const poll = async () => {
      if (!alive || pairLockRef.current) return;
      try {
        const found = await api.wifiPairingService(instance);
        if (!alive) return;
        setMdnsNote('');
        if (found) {
          void pair(found, password);
          return;
        }
      } catch (issue) {
        if (!alive) return;
        const msg = String(issue).trim();
        if (/unavailable|disabled|error/i.test(msg)) {
          setMdnsNote(msg);
          return;
        }
      }
      if (alive) {
        timer = window.setTimeout(() => void poll(), 1500);
      }
    };

    void poll();
    return () => {
      alive = false;
      if (timer) window.clearTimeout(timer);
    };
  }, [open, phase, instance, password, pair]);

  /* After pairing succeeds, Android takes 1–4 s to advertise `_adb-tls-connect`
     (or adb auto-connects directly). Poll briefly, then either connect or ask
     for the Wireless Debugging connection port cleanly. */
  useEffect(() => {
    if (!open || phase !== 'paired') return;
    let alive = true;
    const pairedHost = extractHost(address);

    void (async () => {
      for (let attempt = 0; attempt < 6; attempt += 1) {
        if (!alive) return;
        if (attempt > 0) await sleep(1200);
        if (!alive) return;

        try {
          const devices = await api.listDevices();
          if (!alive) return;
          const autoAttached = devices.find(
            (dev) =>
              dev.state === 'device' &&
              ((pairedHost && dev.serial.startsWith(`${pairedHost}:`)) ||
                dev.serial.includes('_adb-tls-connect'))
          );
          if (autoAttached) {
            paired.current();
            setPhase('connected');
            return;
          }
        } catch {
          /* keep trying */
        }

        try {
          const found = await api.wifiConnectServices();
          if (!alive) return;
          if (found.length === 0) continue;

          const matchingHost = pairedHost ? found.find((ep) => extractHost(ep) === pairedHost) : undefined;
          const chosen = matchingHost ?? (found.length === 1 ? found[0] : null);
          if (chosen) {
            try {
              const out = await api.wifiConnect(chosen);
              if (!alive) return;
              setNote((prev) => `${prev}\n${out.trim()}`.trim());
              paired.current();
              setPhase('connected');
              return;
            } catch {
              /* adbd may still be bringing up the TLS connect port; retry next tick */
              continue;
            }
          }
          setTargets(found);
          setPhase('need-connect');
          return;
        } catch {
          /* mDNS query itself failed; keep polling briefly before manual fallback */
          continue;
        }
      }

      if (!alive) return;
      paired.current();
      setConnectAddr(pairedHost ? `${pairedHost}:` : '');
      setPhase('need-connect');
    })();

    return () => {
      alive = false;
    };
  }, [open, phase, address]);

  const connectTo = useCallback(async (target: string) => {
    const clean = target.trim();
    if (!clean) return;
    setBusy(clean);
    try {
      const out = await api.wifiConnect(clean);
      setNote((prev) => `${prev}\n${out.trim()}`.trim());
      paired.current();
      setTargets([]);
      setPhase('connected');
    } catch (issue) {
      setNote(String(issue));
      setPhase('error');
    } finally {
      setBusy('');
    }
  }, []);

  const runManual = useCallback(async () => {
    const target = manual.address.trim();
    const code = manual.code.trim();
    if (!target || !code) return;
    setBusy('manual');
    try {
      await pair(target, code);
    } finally {
      setBusy('');
    }
  }, [manual, pair]);

  const status =
    phase === 'scan'
      ? mdnsNote
        ? t('QR discovery unavailable. Use the pairing code below.')
        : t('Waiting for the device to read the QR code…')
      : phase === 'pairing'
        ? t('Pairing with {address}…', { address })
        : phase === 'paired'
          ? t('Paired. Attaching…')
          : phase === 'need-connect'
            ? t('Paired. Enter the wireless debugging address to connect.')
            : phase === 'connected'
              ? t('Connected. The device appears in the list.')
              : t('Pairing failed.');

  const statusTone =
    phase === 'error'
      ? 'wp-status error'
      : phase === 'connected'
        ? 'wp-status done'
        : mdnsNote
          ? 'wp-status warn'
          : 'wp-status';

  return (
    <ModalSurface open={open} onClose={props.onClose} ariaLabel={t('Pair over Wi-Fi')} className="palette wp-dialog">
      <header className="wp-head">
        <h2>{t('Pair over Wi-Fi')}</h2>
        <IconButton size="sm" tip={t('Close (Esc)')} aria-label={t('Close')} onClick={props.onClose}>
          <X size={14} />
        </IconButton>
      </header>

      <p className="wp-lead">
        {t('Developer options → Wireless debugging → Pair device with QR code')}
      </p>

      <div className="wp-body">
        <div className="wp-qr">
          <QRCodeSVG value={payload} size={184} level="M" marginSize={2} bgColor="#ffffff" fgColor="#090b0e" />
        </div>

        <div className="wp-side">
          <div className={statusTone}>
            {phase === 'error' || mdnsNote ? (
              <TriangleAlert size={13} />
            ) : phase === 'connected' ? (
              <Check size={13} />
            ) : phase === 'pairing' || phase === 'paired' ? (
              <LoaderCircle size={13} className="spin" />
            ) : (
              <Wifi size={13} />
            )}
            <span>{status}</span>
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
            <button type="button" className="emu-btn ghost" onClick={restart}>
              <RefreshCw size={13} /> {t('New code')}
            </button>
            <CopyButton value={payload} label={t('Copy payload')} />
          </div>
        </div>
      </div>

      {note ? <pre className="mono vw-out wp-note">{note}</pre> : null}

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
                  disabled={!!busy}
                  onClick={() => void connectTo(target)}
                >
                  <Smartphone size={12} /> {target}
                </button>
              ))}
            </div>
          ) : null}
          <div className="wp-manual">
            <label className="field">
              <span>{t('Connection address (ip:port)')}</span>
              <input
                type="text"
                className="mono"
                value={connectAddr}
                placeholder="192.168.0.10:37123"
                onChange={(event) => setConnectAddr(event.target.value)}
                onKeyDown={(event) => {
                  if (event.key === 'Enter' && connectAddr.trim() && !busy) {
                    event.preventDefault();
                    void connectTo(connectAddr);
                  }
                }}
              />
            </label>
            <button
              type="button"
              className="emu-btn primary"
              disabled={!!busy || !connectAddr.trim()}
              onClick={() => void connectTo(connectAddr)}
            >
              {t('Connect')}
            </button>
          </div>
        </div>
      ) : null}

      <div className="wp-sec">
        <span className="wp-label">{t('Or type the code shown on the device')}</span>
        <div className="wp-manual">
          <label className="field">
            <span>{t('Address (ip:port)')}</span>
            <input
              type="text"
              className="mono"
              value={manual.address}
              placeholder="192.168.0.10:41234"
              onChange={(event) => setManual((prev) => ({ ...prev, address: event.target.value }))}
              onKeyDown={(event) => {
                if (event.key === 'Enter' && manual.address.trim() && manual.code.trim() && !busy) {
                  event.preventDefault();
                  void runManual();
                }
              }}
            />
          </label>
          <label className="field">
            <span>{t('Pairing code')}</span>
            <input
              type="text"
              className="mono"
              value={manual.code}
              placeholder="515109"
              onChange={(event) => setManual((prev) => ({ ...prev, code: event.target.value }))}
              onKeyDown={(event) => {
                if (event.key === 'Enter' && manual.address.trim() && manual.code.trim() && !busy) {
                  event.preventDefault();
                  void runManual();
                }
              }}
            />
          </label>
          <button
            type="button"
            className={manual.address.trim() && manual.code.trim() ? 'emu-btn primary' : 'emu-btn'}
            disabled={!!busy || !manual.address.trim() || !manual.code.trim()}
            onClick={() => void runManual()}
          >
            {t('Pair')}
          </button>
        </div>
        {manual.address.trim() && manual.code.trim() ? (
          <p className="wp-hint mono">{pairingCommand(manual.address.trim(), manual.code.trim())}</p>
        ) : null}
      </div>
    </ModalSurface>
  );
}
