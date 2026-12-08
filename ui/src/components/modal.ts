/* Modal plumbing & reactive Top-Layer overlay store shared by in-app dialogs,
   popovers, and `useMirrorBounds` (eliminating 60 Hz DOM querySelector polling). */
import { useEffect, useSyncExternalStore } from 'react';
import type { KeyboardEvent as ReactKeyboardEvent, RefObject } from 'react';

const FOCUSABLE =
  'button:not([disabled]), input:not([disabled]), [href], select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

let overlayOpenCount = 0;
const overlayListeners = new Set<() => void>();

function notifyOverlayListeners(): void {
  for (const listener of overlayListeners) {
    listener();
  }
}

function subscribeOverlay(listener: () => void): () => void {
  overlayListeners.add(listener);
  return () => {
    overlayListeners.delete(listener);
  };
}

function getOverlaySnapshot(): boolean {
  return overlayOpenCount > 0;
}

function getServerOverlaySnapshot(): boolean {
  return false;
}

/** Synchronous snapshot of how many modals/popovers are currently open. */
export function getOverlayOpenCount(): number {
  return overlayOpenCount;
}

/** Tracks an open modal/dropdown in the reactive overlay counter. */
export function useTrackOverlay(open: boolean): void {
  useEffect(() => {
    if (!open) return undefined;
    overlayOpenCount += 1;
    notifyOverlayListeners();
    return () => {
      overlayOpenCount = Math.max(0, overlayOpenCount - 1);
      notifyOverlayListeners();
    };
  }, [open]);
}

/** Reactive boolean: true whenever at least one modal or select overlay is open. */
export function useOverlayOpen(): boolean {
  return useSyncExternalStore(subscribeOverlay, getOverlaySnapshot, getServerOverlaySnapshot);
}

/** Focus moves inside on open and returns to whatever held it on close. */
export function useModalFocus<T extends HTMLElement = HTMLDivElement>(
  open: boolean,
  ref: RefObject<T | null>
): void {
  useEffect(() => {
    if (!open) return;
    const previous = document.activeElement as HTMLElement | null;
    const root = ref.current;
    (root?.querySelector<HTMLElement>(FOCUSABLE) ?? root)?.focus();
    return () => {
      if (previous && previous.isConnected) previous.focus();
    };
  }, [open, ref]);
}

/** Tab never escapes a custom dialog container. */
export function trapTab<T extends HTMLElement = HTMLDivElement>(
  event: ReactKeyboardEvent<T>,
  root: HTMLElement | null
): void {
  if (event.key !== 'Tab') return;
  const nodes = root ? Array.from(root.querySelectorAll<HTMLElement>(FOCUSABLE)) : [];
  if (nodes.length === 0) return;
  const first = nodes[0];
  const last = nodes[nodes.length - 1];
  const current = document.activeElement as HTMLElement | null;
  const inside = current ? nodes.includes(current) : false;
  if (event.shiftKey) {
    if (!inside || current === first) {
      event.preventDefault();
      last.focus();
    }
  } else if (!inside || current === last) {
    event.preventDefault();
    first.focus();
  }
}
