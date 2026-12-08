import { useEffect, useLayoutEffect, useRef, useState } from 'react';

/* Singleton Top-Layer tooltip driven by delegated listeners on `[data-tip]`.
   - Positioned via GPU `transform: translate3d(x, y, 0)` (clamped using the
     measured tooltip box so edge buttons never clip).
   - Placed perpendicular to `[role="toolbar"]` / `.dz-rail` stacking axes so
     the tooltip never covers the next adjacent toolbar control.
   - Snaps instantly on fresh open and glides smoothly (`150ms var(--ease-smooth-out)`,
     `.tip.is-moving`) when moving directly between warm toolbar buttons. */

const COLD_DELAY_MS = 300;
const WARM_DELAY_MS = 45;
const WARM_COOLDOWN_MS = 260;
const GAP = 8;
const VIEW_MARGIN = 8;

interface TipTargetState {
  text: string;
  anchorRect: DOMRect;
  axis: 'vertical-rail' | 'horizontal';
  moving: boolean;
}

function isVerticalRail(el: HTMLElement): boolean {
  const bar = el.closest<HTMLElement>('[role="toolbar"], .dz-rail');
  if (!bar) return false;
  if (bar.classList.contains('dz-rail') || bar.getAttribute('aria-orientation') === 'vertical') {
    return true;
  }
  const dir = window.getComputedStyle(bar).flexDirection;
  return dir === 'column' || dir === 'column-reverse';
}

export function TipHost() {
  const [target, setTarget] = useState<TipTargetState | null>(null);
  const tipRef = useRef<HTMLDivElement | null>(null);
  const openTimer = useRef(0);
  const warmTimer = useRef(0);
  const warmRef = useRef(false);
  const activeElRef = useRef<HTMLElement | null>(null);

  useEffect(() => {
    const clearOpenTimer = () => {
      if (openTimer.current) {
        window.clearTimeout(openTimer.current);
        openTimer.current = 0;
      }
    };

    const hideImmediate = (keepWarm: boolean) => {
      clearOpenTimer();
      activeElRef.current = null;
      setTarget((prev) => {
        if (prev && keepWarm) {
          warmRef.current = true;
          window.clearTimeout(warmTimer.current);
          warmTimer.current = window.setTimeout(() => {
            warmRef.current = false;
          }, WARM_COOLDOWN_MS);
        } else if (!keepWarm) {
          warmRef.current = false;
          window.clearTimeout(warmTimer.current);
        }
        return null;
      });
    };

    const commitTarget = (el: HTMLElement, moving: boolean) => {
      if (!el.isConnected) return;
      const text = el.dataset.tip;
      if (!text) return;
      const rect = el.getBoundingClientRect();
      if (rect.width === 0 && rect.height === 0) return;
      window.clearTimeout(warmTimer.current);
      warmRef.current = true;
      setTarget({
        text,
        anchorRect: rect,
        axis: isVerticalRail(el) ? 'vertical-rail' : 'horizontal',
        moving
      });
    };

    const schedule = (el: HTMLElement) => {
      const text = el.dataset.tip;
      if (!text) {
        hideImmediate(false);
        return;
      }
      if (activeElRef.current === el) return;
      activeElRef.current = el;
      clearOpenTimer();

      const isWarm = warmRef.current;
      const delay = isWarm ? WARM_DELAY_MS : COLD_DELAY_MS;
      openTimer.current = window.setTimeout(() => {
        openTimer.current = 0;
        commitTarget(el, isWarm);
      }, delay);
    };

    const onOver = (event: Event) => {
      const node = event.target as HTMLElement | null;
      const el = node?.closest?.('[data-tip]') as HTMLElement | null;
      if (el) {
        schedule(el);
      } else {
        hideImmediate(true);
      }
    };

    const onOut = (event: Event) => {
      const from = (event.target as HTMLElement | null)?.closest?.('[data-tip]') as HTMLElement | null;
      const related = (event as MouseEvent).relatedTarget as HTMLElement | null;
      const to = related?.closest?.('[data-tip]') as HTMLElement | null;
      if (from && from !== to) {
        if (to) {
          /* Moving directly from one `[data-tip]` button to another: keep the
             singleton mounted so `.tip.is-moving` glides smoothly between them! */
          schedule(to);
        } else {
          hideImmediate(true);
        }
      }
    };

    const dismissHard = () => hideImmediate(false);

    document.addEventListener('mouseover', onOver);
    document.addEventListener('mouseout', onOut);
    document.addEventListener('focusin', onOver);
    document.addEventListener('focusout', onOut);
    document.addEventListener('scroll', dismissHard, true);
    document.addEventListener('keydown', dismissHard, true);
    document.addEventListener('pointerdown', dismissHard, true);
    window.addEventListener('resize', dismissHard);

    return () => {
      clearOpenTimer();
      window.clearTimeout(warmTimer.current);
      document.removeEventListener('mouseover', onOver);
      document.removeEventListener('mouseout', onOut);
      document.removeEventListener('focusin', onOver);
      document.removeEventListener('focusout', onOut);
      document.removeEventListener('scroll', dismissHard, true);
      document.removeEventListener('keydown', dismissHard, true);
      document.removeEventListener('pointerdown', dismissHard, true);
      window.removeEventListener('resize', dismissHard);
    };
  }, []);

  useLayoutEffect(() => {
    const el = tipRef.current;
    if (!el || !target) return;

    /* Promote to Top Layer (`popover="manual"`) when supported so tooltips
       triggered inside `<dialog>` modals render above the modal backdrop. */
    if ('showPopover' in el && !el.matches(':popover-open')) {
      try {
        el.showPopover();
      } catch {
        /* fallback to fixed z-index */
      }
    }

    const tipW = el.offsetWidth;
    const tipH = el.offsetHeight;
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const r = target.anchorRect;

    let x = 0;
    let y = 0;

    if (target.axis === 'vertical-rail') {
      /* Perpendicular to vertical toolbar/rail: place inline-start or inline-end */
      const placeLeft = r.left + r.width / 2 > vw / 2 && r.left - GAP - tipW >= VIEW_MARGIN;
      x = placeLeft ? r.left - GAP - tipW : r.right + GAP;
      x = Math.min(Math.max(VIEW_MARGIN, x), Math.max(VIEW_MARGIN, vw - tipW - VIEW_MARGIN));
      y = r.top + r.height / 2 - tipH / 2;
      y = Math.min(Math.max(VIEW_MARGIN, y), Math.max(VIEW_MARGIN, vh - tipH - VIEW_MARGIN));
    } else {
      /* Perpendicular to horizontal toolbar/control: place block-start or block-end */
      const canFitAbove = r.top - GAP - tipH >= VIEW_MARGIN && r.top > 52;
      const canFitBelow = r.bottom + GAP + tipH <= vh - VIEW_MARGIN;
      const above = canFitAbove || !canFitBelow;
      y = above ? r.top - GAP - tipH : r.bottom + GAP;
      y = Math.min(Math.max(VIEW_MARGIN, y), Math.max(VIEW_MARGIN, vh - tipH - VIEW_MARGIN));
      x = r.left + r.width / 2 - tipW / 2;
      x = Math.min(Math.max(VIEW_MARGIN, x), Math.max(VIEW_MARGIN, vw - tipW - VIEW_MARGIN));
    }

    if (!target.moving) {
      el.style.transition = 'none';
      el.style.transform = `translate3d(${Math.round(x)}px, ${Math.round(y)}px, 0)`;
      void el.offsetWidth;
      el.style.transition = '';
    } else {
      el.style.transform = `translate3d(${Math.round(x)}px, ${Math.round(y)}px, 0)`;
    }
  }, [target]);

  if (!target) return null;

  const popAttr = { popover: 'manual' } as Record<string, string>;

  return (
    <div
      ref={tipRef}
      className={target.moving ? 'tip is-moving' : 'tip'}
      role="tooltip"
      {...popAttr}
    >
      {target.text}
    </div>
  );
}
