/* Scoped View Transitions for workspace navigation.
   Strictly bypasses `document.startViewTransition` whenever live mirroring is
   active and entering/leaving `live` (never freezing or snapshotting the live
   GPU mirror stream) or when `prefers-reduced-motion: reduce` is enabled. */

import { flushSync } from 'react-dom';
import { getOverlayOpenCount } from '../components/modal';
import type { Page } from './types';

export const PAGE_ORDER: readonly Page[] = [
  'devices',
  'catalog',
  'live',
  'apps',
  'logcat',
  'intents',
  'files',
  'network',
  'snapshots',
  'controls',
  'performance',
  'design',
  'accessibility',
  'bugs',
  'androidauto'
];

type ViewTransitionLike = {
  ready: Promise<void>;
  finished: Promise<void>;
  updateCallbackDone: Promise<void>;
};

type DocumentWithVT = Document & {
  startViewTransition?: (updateCallback: () => void) => ViewTransitionLike;
};

export function navigateWithTransition(opts: {
  from: Page;
  to: Page;
  mirroring: boolean;
  commit: () => void;
}): void {
  const { from, to, mirroring, commit } = opts;
  if (from === to) return;

  if (typeof document === 'undefined' || typeof window === 'undefined') {
    commit();
    return;
  }

  /* Never snapshot or delay transitions into/out of the live mirror surface. */
  if (mirroring && (from === 'live' || to === 'live')) {
    commit();
    return;
  }

  if (
    document.visibilityState === 'hidden' ||
    getOverlayOpenCount() > 0 ||
    window.matchMedia?.('(prefers-reduced-motion: reduce)').matches
  ) {
    commit();
    return;
  }

  const doc = document as DocumentWithVT;
  if (typeof doc.startViewTransition !== 'function') {
    commit();
    return;
  }

  const fromIndex = PAGE_ORDER.indexOf(from);
  const toIndex = PAGE_ORDER.indexOf(to);
  const dir = fromIndex >= 0 && toIndex >= 0 && toIndex < fromIndex ? 'backward' : 'forward';

  const root = document.documentElement;
  const workspace = document.querySelector<HTMLElement>('.workspace');
  root.dataset.vtDir = dir;
  if (workspace) workspace.dataset.vtDir = dir;

  try {
    const transition = doc.startViewTransition(() => {
      flushSync(() => {
        commit();
      });
    });
    void transition.ready.catch(() => {});
    void transition.finished
      .catch(() => {})
      .finally(() => {
        if (root.dataset.vtDir === dir) delete root.dataset.vtDir;
        if (workspace && workspace.dataset.vtDir === dir) delete workspace.dataset.vtDir;
      });
  } catch {
    delete root.dataset.vtDir;
    if (workspace) delete workspace.dataset.vtDir;
    commit();
  }
}
