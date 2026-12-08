/* Log stream renderer: repeat folding, the aggregated numeric row and the
   collapsible crash stacks all come from lib/logcat, so what the eye sees here is
   exactly what tests/logcat.test.js asserts. Viewport-windowed so 2,500+ lines
   mount ~45 DOM rows (<1ms render) with exact scroll height and auto-pinning. */

import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { ReactNode, UIEvent } from 'react';
import { ChevronDown, ChevronRight, TriangleAlert } from 'lucide-react';
import { CopyButton } from './kit';
import { aggregate, foldLog, matchesLevel, matchesText } from '../lib/logcat';
import type { LogCrash, LogGroup, LogLine } from '../lib/logcat';
import { useT } from '../lib/i18n';

const EST_ROW_HEIGHT = 22;
const EST_CRASH_ROW_HEIGHT = 48;
/** 10 rows above + 10 rows below (~20 overscan rows total -> ~45 DOM rows mounted). */
const OVERSCAN = 10;
const DEFAULT_VIEWPORT_H = 560;
const PIN_BOTTOM_THRESHOLD = 44;

function findIndexAtOffset(offsets: Float64Array, target: number): number {
  const last = offsets.length - 2;
  if (last <= 0 || target <= 0) return 0;
  if (target >= offsets[last + 1]) return last;
  let lo = 0;
  let hi = last;
  while (lo <= hi) {
    const mid = (lo + hi) >>> 1;
    if (offsets[mid + 1] <= target) {
      lo = mid + 1;
    } else if (offsets[mid] > target) {
      hi = mid - 1;
    } else {
      return mid;
    }
  }
  return Math.min(last, Math.max(0, lo));
}

export function LogStream(props: {
  lines: LogLine[];
  query: string;
  level: string;
  clock: 'time' | 'clock';
  streaming?: boolean;
  fold?: boolean;
  /** Rendered inside the "no lines match" / "waiting" state (e.g. a Start button). */
  emptyAction?: ReactNode;
}) {
  const t = useT();
  const [open, setOpen] = useState<Record<string, boolean>>({});
  const [hoveredKey, setHoveredKey] = useState<string | null>(null);
  const [scrollTop, setScrollTop] = useState(0);
  const [viewportHeight, setViewportHeight] = useState(DEFAULT_VIEWPORT_H);
  const [measureTick, setMeasureTick] = useState(0);

  const containerRef = useRef<HTMLDivElement>(null);
  const sliceRef = useRef<HTMLDivElement>(null);
  const heightsRef = useRef<Map<string, number>>(new Map());
  const pinnedRef = useRef(true);
  const rafRef = useRef(0);

  const { filtered, folded } = useMemo(() => {
    const nextFiltered = props.lines.filter(
      (line) => matchesLevel(line, props.level) && matchesText(line, props.query)
    );
    if (props.fold === false) {
      const groups: LogGroup[] = nextFiltered.map((line) => ({
        key: `${line.level}\u0000${line.tag}\u0000${line.message}`,
        tag: line.tag,
        level: line.level,
        message: line.message,
        time: line.time,
        lines: [line],
        count: 1,
        repeated: false
      }));
      return {
        filtered: nextFiltered,
        folded: {
          groups,
          aggregate: aggregate(nextFiltered),
          crashes: [] as LogCrash[],
          crashAt: {} as Record<number, LogCrash>
        }
      };
    }
    return { filtered: nextFiltered, folded: foldLog(nextFiltered) };
  }, [props.lines, props.level, props.query, props.fold]);

  useEffect(() => {
    if (props.lines.length === 0) {
      heightsRef.current.clear();
      pinnedRef.current = true;
      setScrollTop(0);
    }
  }, [props.lines.length]);

  useEffect(() => {
    const el = containerRef.current;
    if (!el) return;
    const updateSize = () => {
      const h = el.clientHeight;
      if (h > 0) setViewportHeight((prev) => (Math.abs(prev - h) > 1 ? h : prev));
    };
    updateSize();
    if (typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(updateSize);
    ro.observe(el);
    return () => ro.disconnect();
  }, [filtered.length === 0]);

  useEffect(() => {
    return () => {
      if (rafRef.current) cancelAnimationFrame(rafRef.current);
    };
  }, []);

  const handleScroll = useCallback((event: UIEvent<HTMLDivElement>) => {
    const el = event.currentTarget;
    const nextTop = el.scrollTop;
    const distFromBottom = el.scrollHeight - nextTop - el.clientHeight;
    pinnedRef.current = distFromBottom <= PIN_BOTTOM_THRESHOLD;
    if (rafRef.current) return;
    rafRef.current = requestAnimationFrame(() => {
      rafRef.current = 0;
      if (containerRef.current) {
        setScrollTop(containerRef.current.scrollTop);
      }
    });
  }, []);

  const offsets = useMemo(() => {
    const count = folded.groups.length;
    const out = new Float64Array(count + 1);
    const map = heightsRef.current;
    let sum = 0;
    for (let i = 0; i < count; i += 1) {
      out[i] = sum;
      const g = folded.groups[i];
      const key = `${i}-${g.key}`;
      const fallback = folded.crashAt[i] ? EST_CRASH_ROW_HEIGHT : EST_ROW_HEIGHT;
      sum += map.get(key) ?? fallback;
    }
    out[count] = sum;
    return out;
  }, [folded, open, measureTick]);

  const totalGroups = folded.groups.length;
  const firstVisible = totalGroups > 0 ? findIndexAtOffset(offsets, scrollTop) : 0;
  const lastVisible = totalGroups > 0 ? findIndexAtOffset(offsets, scrollTop + viewportHeight) : 0;
  const startIndex = Math.max(0, firstVisible - OVERSCAN);
  const endIndex = Math.min(totalGroups, lastVisible + 1 + OVERSCAN);
  const topSpacer = offsets[startIndex] ?? 0;
  const bottomSpacer = Math.max(0, (offsets[totalGroups] ?? 0) - (offsets[endIndex] ?? 0));

  useLayoutEffect(() => {
    const wrap = sliceRef.current;
    if (!wrap) return;
    let changed = false;
    const map = heightsRef.current;
    const children = wrap.children;
    for (let i = 0; i < children.length; i += 1) {
      const node = children[i] as HTMLElement;
      const gkey = node.dataset.gkey;
      if (!gkey) continue;
      const h = node.offsetHeight;
      if (h > 0) {
        const prev = map.get(gkey);
        if (prev === undefined || Math.abs(prev - h) > 1) {
          map.set(gkey, h);
          changed = true;
        }
      }
    }
    if (changed) {
      setMeasureTick((v) => v + 1);
    }
  }, [startIndex, endIndex, folded, open, props.clock]);

  useLayoutEffect(() => {
    const el = containerRef.current;
    if (!el || !pinnedRef.current || totalGroups === 0) return;
    const target = el.scrollHeight - el.clientHeight;
    if (target > 0 && Math.abs(el.scrollTop - target) > 2) {
      el.scrollTop = el.scrollHeight;
      setScrollTop(el.scrollTop);
    }
  }, [totalGroups, folded.aggregate?.text]);

  if (filtered.length === 0) {
    /* "Waiting for the device" only makes sense while the stream runs; when
       it is stopped an empty list means there is nothing coming, so say so. */
    const empty = props.lines.length === 0
      ? props.streaming === false
        ? t('Stream stopped.')
        : t('No lines yet.')
      : t('No lines match the filter.');
    const showStart = props.lines.length === 0 && props.streaming === false;
    return (
      <div className="log-stream" ref={containerRef}>
        <div className="log-empty">
          <p className="empty">{empty}</p>
          {showStart || props.emptyAction ? props.emptyAction : null}
        </div>
      </div>
    );
  }

  const visibleGroups = folded.groups.slice(startIndex, endIndex);

  return (
    <div className="log-stream" ref={containerRef} onScroll={handleScroll} onMouseLeave={() => setHoveredKey(null)}>
      {folded.aggregate ? (
        <div className="log-agg">
          <TriangleAlert size={13} />
          <span className="mono">{folded.aggregate.text}</span>
        </div>
      ) : null}
      {topSpacer > 0 ? <div aria-hidden="true" style={{ height: topSpacer }} /> : null}
      <div ref={sliceRef}>
        {visibleGroups.map((group, offset) => {
          const index = startIndex + offset;
          const crash = folded.crashAt[index];
          const key = `${index}-${group.key}`;
          const expanded = open[key] ?? false;
          const isHovered = hoveredKey === key;
          return (
            <div
              key={key}
              data-gkey={key}
              className={crash ? 'log-group crash' : 'log-group'}
              onMouseEnter={() => setHoveredKey(key)}
              onMouseLeave={() => setHoveredKey((current) => (current === key ? null : current))}
              onFocus={() => setHoveredKey(key)}
              onBlur={(event) => {
                if (!event.currentTarget.contains(event.relatedTarget as Node | null)) {
                  setHoveredKey((current) => (current === key ? null : current));
                }
              }}
            >
              <div
                className={`log-row ${group.level}${isHovered ? ' is-hovered' : ''}`}
                tabIndex={0}
                aria-label={`${group.time} ${group.level} ${group.tag ? `${group.tag}: ` : ''}${group.message}`}
              >
                <span className="t mono">{props.clock === 'clock' ? group.time.slice(0, 8) : group.time}</span>
                <span className="l mono">{group.level}</span>
                <span className="m">
                  {group.tag ? <b className="tag">{group.tag}</b> : null}
                  <span className="msg">{group.message}</span>
                  {group.repeated ? (
                    <button
                      type="button"
                      className="log-count"
                      onClick={() => setOpen((prev) => ({ ...prev, [key]: !expanded }))}
                    >
                      x{group.count}
                    </button>
                  ) : null}
                </span>
                {isHovered ? (
                  <span className="log-row-copy">
                    <CopyButton
                      size="sm"
                      value={() => group.lines.map((line) => line.raw).join('\n')}
                      tip={t('Copy line')}
                    />
                  </span>
                ) : null}
              </div>
              {crash ? (
                <div className="log-stack">
                  <header>
                    <button type="button" onClick={() => setOpen((prev) => ({ ...prev, [key]: !expanded }))}>
                      {expanded ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
                      <b>{crash.exception}</b>
                      <small>
                        {t('{frames} frames at {time}', { frames: crash.frames, time: crash.time })}
                      </small>
                    </button>
                  </header>
                  {expanded ? (
                    <pre className="mono">
                      {crash.stack.map((frame) => frame.raw).join('\n')}
                    </pre>
                  ) : null}
                </div>
              ) : null}
              {group.repeated && expanded ? (
                <ul className="log-stack">
                  {group.lines.slice(1).map((line, lineIndex) => (
                    <li key={`${key}-${lineIndex}`} className="mono">
                      {line.time} {line.message}
                    </li>
                  ))}
                </ul>
              ) : null}
            </div>
          );
        })}
      </div>
      {bottomSpacer > 0 ? <div aria-hidden="true" style={{ height: bottomSpacer }} /> : null}
    </div>
  );
}
