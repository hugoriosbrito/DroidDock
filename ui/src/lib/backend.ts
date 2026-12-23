import { useCallback, useEffect, useRef, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import { api } from './api';
import { applySession, mergeSnapshot } from './sessions';
import type { AppUpdate, Device, KnownDevice, MirrorSession } from './types';

export function follow<T>(event: string, onPayload: (payload: T) => void, onListening?: () => void): () => void {
  let disposed = false;
  let stop: (() => void) | null = null;
  void listen<T>(event, (message) => {
    if (!disposed) onPayload(message.payload);
  })
    .then((unlisten) => {
      if (disposed) {
        unlisten();
        return;
      }
      stop = unlisten;
      onListening?.();
    })
    .catch((error) => console.error(`listen(${event})`, error));
  return () => {
    disposed = true;
    stop?.();
  };
}

export function useMirrorSessions(owner: string): MirrorSession[] {
  const [sessions, setSessions] = useState<MirrorSession[]>([]);
  useEffect(() => {
    const announced = new Set<string>();
    let alive = true;
    const stop = follow<MirrorSession>(
      'mirror-session',
      (view) => {
        announced.add(view.id);
        setSessions((current) => applySession(current, view));
      },
      () => {
        void api.mirrorSessions().then((snapshot) => {
          if (alive) setSessions((current) => mergeSnapshot(current, snapshot, announced));
        });
      }
    );
    return () => {
      alive = false;
      stop();
    };
  }, []);
  return sessions.filter((session) => session.owner === owner);
}

export function useKnownDevices(): KnownDevice[] {
  const [devices, setDevices] = useState<KnownDevice[]>([]);
  useEffect(() => {
    let announced = false;
    let alive = true;
    const stop = follow<KnownDevice[]>(
      'known-devices-changed',
      (list) => {
        announced = true;
        setDevices(list);
      },
      () => {
        void api.knownDevices().then((snapshot) => {
          if (alive && !announced) setDevices(snapshot);
        });
      }
    );
    return () => {
      alive = false;
      stop();
    };
  }, []);
  return devices;
}

export function useAppUpdate(): AppUpdate | null {
  const [update, setUpdate] = useState<AppUpdate | null>(null);
  useEffect(() => {
    const look = () => void api.checkForUpdates(false).catch((error) => console.error('check_for_updates', error));
    const stop = follow<AppUpdate>('update-changed', setUpdate, look);
    window.addEventListener('focus', look);
    return () => {
      window.removeEventListener('focus', look);
      stop();
    };
  }, []);
  return update;
}

export function useDevices(onError: (message: string) => void) {
  const [devices, setDevices] = useState<Device[]>([]);
  const report = useRef(onError);
  report.current = onError;
  const events = useRef(0);

  const refresh = useCallback(async () => {
    const seen = events.current;
    try {
      const list = await api.listDevices();
      if (seen === events.current) setDevices((current) => (sameDevices(current, list) ? current : list));
    } catch (error) {
      report.current(String(error));
    }
  }, []);

  useEffect(
    () =>
      follow<Device[]>(
        'devices-changed',
        (list) => {
          events.current += 1;
          setDevices((current) => (sameDevices(current, list) ? current : list));
        },
        () => void refresh()
      ),
    [refresh]
  );

  return { devices, refresh };
}

export function sameDevices(a: Device[], b: Device[]): boolean {
  return (
    a.length === b.length &&
    a.every(
      (device, index) =>
        device.serial === b[index].serial &&
        device.state === b[index].state &&
        device.model === b[index].model &&
        device.transport === b[index].transport &&
        device.identity === b[index].identity &&
        device.owner === b[index].owner
    )
  );
}
