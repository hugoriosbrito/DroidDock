import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { api } from './api';
import { follow } from './backend';
import { useT } from './i18n';
import type { Device, NoticeTone } from './types';

type Stop = { inFlight: boolean };

function without<K>(set: ReadonlySet<K>, key: K): ReadonlySet<K> {
  if (!set.has(key)) return set;
  const next = new Set(set);
  next.delete(key);
  return next;
}

function isEmulator(serial: string): boolean {
  return serial.startsWith('emulator-');
}

export function useEmulators(devices: Device[], notify: (tone: NoticeTone, text: string) => void) {
  const t = useT();
  const [names, setNames] = useState<Record<string, string>>({});
  const [ready, setReady] = useState<ReadonlySet<string>>(new Set());
  const [starting, setStarting] = useState<ReadonlySet<string>>(new Set());
  const [stops, setStops] = useState<ReadonlyMap<string, Stop>>(new Map());
  const waiting = useRef(new Set<string>());
  const startingRef = useRef(starting);
  startingRef.current = starting;
  const messages = useRef({ notify, t });
  messages.current = { notify, t };

  const serials = useMemo(() => devices.filter((d) => isEmulator(d.serial)).map((d) => d.serial), [devices]);

  useEffect(() => {
    const present = new Set(serials);
    setReady((current) => {
      const kept = [...current].filter((serial) => present.has(serial));
      return kept.length === current.size ? current : new Set(kept);
    });
    setNames((current) => {
      const kept = Object.entries(current).filter(([serial]) => present.has(serial));
      return kept.length === Object.keys(current).length ? current : Object.fromEntries(kept);
    });
  }, [serials]);

  useEffect(() => {
    for (const device of devices) {
      const serial = device.serial;
      if (!isEmulator(serial) || device.state !== 'device') continue;
      if (ready.has(serial) || waiting.current.has(serial) || stops.has(serial)) continue;
      waiting.current.add(serial);
      const nameOf = async () => (await api.avdName(serial).catch(() => '')).trim();
      const watch = async () => {
        let name = await nameOf();
        if (name) setNames((current) => ({ ...current, [serial]: name }));
        await api.emulatorReady(serial);
        if (!name) {
          name = await nameOf();
          if (name) setNames((current) => ({ ...current, [serial]: name }));
        }
        setReady((current) => new Set(current).add(serial));
        if (name && startingRef.current.has(name)) {
          setStarting((current) => without(current, name));
          messages.current.notify('success', messages.current.t('{name} is ready.', { name }));
        }
      };
      void watch()
        .catch((error) => console.warn(`emulator_ready(${serial})`, error))
        .finally(() => waiting.current.delete(serial));
    }
  }, [devices, ready, stops]);

  useEffect(() => {
    const present = new Set([...serials, ...Object.values(names)]);
    setStops((current) => {
      const kept = [...current].filter(([target, stop]) => stop.inFlight || present.has(target));
      return kept.length === current.size ? current : new Map(kept);
    });
  }, [serials, names, stops]);

  useEffect(
    () =>
      follow<{ name: string; message: string | null }>('emulator-exited', ({ name, message }) => {
        setStarting((current) => without(current, name));
        if (message) messages.current.notify('error', message);
      }),
    []
  );

  const start = useCallback(async (name: string, headless: boolean) => {
    setStarting((current) => new Set(current).add(name));
    try {
      await api.startAvd(name, headless, 'host');
      messages.current.notify('info', messages.current.t('Starting {name}… This may take a few seconds.', { name }));
    } catch (error) {
      setStarting((current) => without(current, name));
      messages.current.notify('error', String(error));
    }
  }, []);

  const stop = useCallback(
    async (target: string, avdName?: string) => {
      const name = avdName || names[target] || (isEmulator(target) ? '' : target);
      const targets = name && name !== target ? [target, name] : [target];
      const mark = (inFlight: boolean) =>
        setStops((current) => {
          const next = new Map(current);
          for (const entry of targets) next.set(entry, { inFlight });
          return next;
        });
      mark(true);
      if (name) setStarting((current) => without(current, name));
      try {
        await api.stopAvd(target, name || undefined);
        mark(false);
        messages.current.notify('info', messages.current.t('Emulator {name} stopped.', { name: name || target }));
      } catch (error) {
        setStops((current) => new Map([...current].filter(([entry]) => !targets.includes(entry))));
        messages.current.notify('error', messages.current.t('Could not stop {name}. {error}', { name: name || target, error: String(error) }));
      }
    },
    [names]
  );

  const booting = useMemo<ReadonlySet<string>>(
    () => new Set(serials.filter((serial) => !ready.has(serial) && !stops.has(serial))),
    [serials, ready, stops]
  );
  const stopping = useMemo<ReadonlySet<string>>(() => new Set(stops.keys()), [stops]);

  return { names, starting, booting, stopping, start, stop };
}
