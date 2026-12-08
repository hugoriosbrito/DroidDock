/* External ring-buffer store for logcat streaming.
   Keeps high-frequency logcat arrivals (up to thousands of lines/sec) completely
   outside `AppInner` React state so `Shell`, `LiveView`, and sibling tabs never
   re-render while `adb logcat` streams. Each incoming line is parsed once via
   `parseLogLine`, stored in a bounded 2,500-entry ring, and flushed to
   subscribers at most once every 80ms. */

import { useSyncExternalStore } from 'react';
import { listen } from '@tauri-apps/api/event';
import { parseLogLine } from './logcat';
import type { LogLine } from './logcat';
import type { AppLog, LogItem } from './types';

const MAX_LINES = 2500;
const NOTIFY_THROTTLE_MS = 80;

let rawBuffer: string[] = [];
let parsedBuffer: LogLine[] = [];
let itemsBuffer: LogItem[] = [];

/* Referentially stable snapshots required by `useSyncExternalStore`. */
let rawSnapshot: string[] = [];
let parsedSnapshot: LogLine[] = [];
let itemsSnapshot: LogItem[] = [];
let countSnapshot = 0;

let paused = false;
let dirty = false;
let flushTimer: ReturnType<typeof setTimeout> | null = null;
let listenersBound = false;
let batchModeActive = false;

const subscribers = new Set<() => void>();

function toLogItem(line: LogLine): LogItem {
  return {
    timestamp: line.date ? `${line.date} ${line.time}` : line.time,
    level: line.level,
    message: line.raw
  };
}

function commitFlush(): void {
  if (flushTimer !== null) {
    clearTimeout(flushTimer);
    flushTimer = null;
  }
  if (!dirty) return;
  dirty = false;

  if (rawBuffer.length > MAX_LINES) {
    const excess = rawBuffer.length - MAX_LINES;
    rawBuffer.splice(0, excess);
    parsedBuffer.splice(0, excess);
    itemsBuffer.splice(0, excess);
  }

  rawSnapshot = rawBuffer.slice();
  parsedSnapshot = parsedBuffer.slice();
  itemsSnapshot = itemsBuffer.slice();
  countSnapshot = rawSnapshot.length;

  subscribers.forEach((notify) => notify());
}

function scheduleFlush(): void {
  dirty = true;
  if (flushTimer !== null) return;
  flushTimer = setTimeout(commitFlush, NOTIFY_THROTTLE_MS);
}

function appendRawLine(raw: string): boolean {
  if (!raw) return false;
  const parsed = parseLogLine(raw);
  rawBuffer.push(parsed.raw);
  parsedBuffer.push(parsed);
  itemsBuffer.push(toLogItem(parsed));
  return true;
}

function ensureTauriListeners(): void {
  if (listenersBound || typeof window === 'undefined') return;
  listenersBound = true;

  void listen<unknown>('logcat-batch', (event) => {
    batchModeActive = true;
    if (paused) return;
    const payload = event.payload;
    if (!Array.isArray(payload) || payload.length === 0) return;
    let added = false;
    for (const entry of payload) {
      const line =
        typeof entry === 'string'
          ? entry
          : entry && typeof entry === 'object' && 'message' in entry
            ? String((entry as { message?: unknown }).message ?? '')
            : entry && typeof entry === 'object' && 'raw' in entry
              ? String((entry as { raw?: unknown }).raw ?? '')
              : '';
      if (appendRawLine(line)) added = true;
    }
    if (added) scheduleFlush();
  }).catch(() => {
    /* Running outside Tauri host (e.g. unit tests / browser preview). */
  });

  void listen<AppLog | string>('logcat-log', (event) => {
    /* Ignore legacy single-line events if the backend is already emitting batches. */
    if (batchModeActive || paused) return;
    const payload = event.payload;
    const line = typeof payload === 'string' ? payload : payload?.message ?? '';
    if (appendRawLine(line)) scheduleFlush();
  }).catch(() => {});
}

function subscribe(callback: () => void): () => void {
  ensureTauriListeners();
  subscribers.add(callback);
  return () => {
    subscribers.delete(callback);
  };
}

export function setLogcatPaused(next: boolean): void {
  paused = next;
}

export function clearLogcatLines(): void {
  if (flushTimer !== null) {
    clearTimeout(flushTimer);
    flushTimer = null;
  }
  dirty = false;
  rawBuffer = [];
  parsedBuffer = [];
  itemsBuffer = [];
  rawSnapshot = [];
  parsedSnapshot = [];
  itemsSnapshot = [];
  countSnapshot = 0;
  subscribers.forEach((notify) => notify());
}

export function getLogcatRawLines(): string[] {
  ensureTauriListeners();
  return rawSnapshot;
}

export function useLogcatRawLines(): string[] {
  return useSyncExternalStore(subscribe, () => rawSnapshot, () => rawSnapshot);
}

export function useLogcatParsedLines(): LogLine[] {
  return useSyncExternalStore(subscribe, () => parsedSnapshot, () => parsedSnapshot);
}

export function useLogcatItems(): LogItem[] {
  return useSyncExternalStore(subscribe, () => itemsSnapshot, () => itemsSnapshot);
}

export function useLogcatCount(): number {
  return useSyncExternalStore(subscribe, () => countSnapshot, () => 0);
}
