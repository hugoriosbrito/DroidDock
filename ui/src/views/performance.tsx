/* Performance tab: real FPS / jank / CPU / memory readings taken from the
   device with `perf_sample` on a guarded cadence. Nothing on this page is guessed:
   a failed reading surfaces as an error line instead of a filled-in number. */

import { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import type { PointerEvent as ReactPointerEvent } from 'react';
import { Activity, ArrowDown, ArrowUp, ChartLine, Cpu, Gauge, HardDrive, Pause, Pin, Play, RefreshCw } from 'lucide-react';
import { Bar, Empty, Panel, SegmentedControl, SpotlightSurface, Toolbar, bytes, text } from '../components/kit';
import { api } from '../lib/api';
import { useT } from '../lib/i18n';
import type { PerfSample, ViewProps } from '../lib/types';

export type PerformanceProps = ViewProps & { onAction: (text: string) => void };

/** How many samples are kept in memory (the rolling history). */
const HISTORY = 120;
/** Guarded pause between consecutive `perf_sample` completions (ms). */
const POLL_MS = 4000;
/** Windows the user can plot; only the display shrinks, the history does not. */
const WINDOWS = [10, 20, 40, 80, 120] as const;
const SPARK_W = 320;
const SPARK_H = 56;
const PAD = 4;

type SparkPoint = { x: number; y: number; value: number };

function buildSparkGeometry(values: number[], width: number, height: number): {
  line: string;
  area: string;
  points: SparkPoint[];
  min: number;
  max: number;
} {
  if (values.length === 0) return { line: '', area: '', points: [], min: 0, max: 0 };
  const innerH = Math.max(4, height - PAD * 2);
  const min = Math.min(...values);
  const max = Math.max(...values);
  const span = max - min;

  if (values.length === 1) {
    const y = height / 2;
    return { line: `0,${y} ${width},${y}`, area: `M 0,${height} L 0,${y} L ${width},${y} L ${width},${height} Z`, points: [{ x: 0, y, value: values[0] }], min, max };
  }

  const step = width / (values.length - 1);
  const points: SparkPoint[] = values.map((value, index) => ({
    x: index * step,
    y: span > 0 ? PAD + innerH - ((value - min) / span) * innerH : height / 2,
    value
  }));
  const line = points.map((p) => `${p.x.toFixed(2)},${p.y.toFixed(2)}`).join(' ');
  const last = points[points.length - 1];
  const segments = points.map((p) => `L ${p.x.toFixed(2)},${p.y.toFixed(2)}`).join(' ');
  const area = `M 0,${height} ${segments} L ${last.x.toFixed(2)},${height} Z`;
  return { line, area, points, min, max };
}

/**
 * Sparkline with min/max scale rails and a pointer-follow readout.
 * `format` renders a sample value (e.g. "58.9 fps").
 */
function SparkChart(props: {
  values: number[];
  color?: string;
  format: (value: number) => string;
  label: string;
  height?: number;
}) {
  const rawId = useId().replace(/[^a-zA-Z0-9_-]/g, '');
  const gradId = `perf-spark-${rawId}`;
  const height = props.height ?? SPARK_H;
  const strokeColor = props.color ?? 'var(--accent-2)';
  const [active, setActive] = useState<number | null>(null);
  const geo = useMemo(() => buildSparkGeometry(props.values, SPARK_W, height), [props.values, height]);

  if (!geo.line) return null;

  const minLabel = props.format(geo.min);
  const maxLabel = props.format(geo.max);
  const activeValue = active !== null ? props.values[active] : null;
  const activePoint = active !== null ? geo.points[active] : null;

  const onMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    const rect = event.currentTarget.getBoundingClientRect();
    if (rect.width <= 0) return;
    const ratio = Math.max(0, Math.min(1, (event.clientX - rect.left) / rect.width));
    setActive(Math.round(ratio * (props.values.length - 1)));
  };

  return (
    <div
      className="vw-spark-wrap"
      onPointerMove={onMove}
      onPointerLeave={() => setActive(null)}
      role="img"
      aria-label={`${props.label} min ${minLabel} max ${maxLabel} last ${props.format(props.values[props.values.length - 1])}`}
    >
      <div className="vw-spark-rail" aria-hidden="true">
        <span>{maxLabel}</span>
        <span>{minLabel}</span>
      </div>
      <div className="vw-spark-plot">
        <svg
          className="vw-spark"
          width="100%"
          height={height}
          viewBox={`0 0 ${SPARK_W} ${height}`}
          preserveAspectRatio="none"
          aria-hidden="true"
          style={{ color: strokeColor, display: 'block' }}
        >
          <defs>
            <linearGradient id={gradId} x1="0" y1="0" x2="0" y2="1">
              <stop offset="0%" stopColor={strokeColor} stopOpacity="0.30" />
              <stop offset="100%" stopColor={strokeColor} stopOpacity="0.0" />
            </linearGradient>
          </defs>
          <path d={geo.area} fill={`url(#${gradId})`} />
          <polyline points={geo.line} fill="none" stroke={strokeColor} strokeWidth={1.75} vectorEffect="non-scaling-stroke" />
          {activePoint ? (
            <line
              x1={activePoint.x}
              y1={0}
              x2={activePoint.x}
              y2={height}
              stroke="var(--fg)"
              strokeOpacity={0.35}
              strokeWidth={1}
              vectorEffect="non-scaling-stroke"
            />
          ) : null}
        </svg>
        {activePoint && activeValue !== null ? (
          <>
            <i className="vw-spark-dot" style={{ left: `${(activePoint.x / SPARK_W) * 100}%`, top: `${activePoint.y}px`, background: strokeColor }} />
            <span className="vw-spark-readout mono" style={{ left: `${(activePoint.x / SPARK_W) * 100}%` }}>
              {props.format(activeValue)}
            </span>
          </>
        ) : null}
      </div>
    </div>
  );
}

/** Nearest-rank percentile over a sorted copy of the values. */
function percentile(values: number[], fraction: number): number {
  if (values.length === 0) return 0;
  const sorted = [...values].sort((a, b) => a - b);
  return sorted[Math.min(sorted.length - 1, Math.floor(fraction * sorted.length))];
}

function numberFrom(value: string): number {
  const parsed = Number.parseFloat(value.replace(/[^0-9.+-]/g, ''));
  return Number.isFinite(parsed) ? parsed : 0;
}

type ProcSort = 'cpu' | 'mem' | 'name';

export function PerformanceView(props: PerformanceProps) {
  const t = useT();
  const { serial, notify, onAction } = props;
  const isActive = props.isActive !== false;

  const [samples, setSamples] = useState<PerfSample[]>([]);
  const [windowSize, setWindowSize] = useState<number>(20);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [sampling, setSampling] = useState(true);
  const [procSort, setProcSort] = useState<ProcSort>('cpu');
  const [procAsc, setProcAsc] = useState(false);
  const [procQuery, setProcQuery] = useState('');

  /** Live serial, so a read that resolves late can tell it became stale. */
  const serialRef = useRef(serial);
  serialRef.current = serial;
  /** Guards against overlapping `perf_sample` ADB shells. */
  const inFlightRef = useRef(false);
  /** Last failure already toasted; a dead device must not re-toast every poll. */
  const lastError = useRef('');

  useEffect(() => {
    lastError.current = '';
    setSamples([]);
    setError('');
    setSampling(true);
  }, [serial]);

  /** One real read of the device; failures never overwrite the history. */
  const read = useCallback(async () => {
    if (!serial || inFlightRef.current) return;
    inFlightRef.current = true;
    setBusy(true);
    try {
      const next = await api.perfSample(serial);
      if (serial !== serialRef.current) return;
      setSamples((current) => [...current, next].slice(-HISTORY));
      setError('');
      lastError.current = '';
    } catch (issue) {
      if (serial !== serialRef.current) return;
      const message = String(issue);
      setError(message);
      if (message !== lastError.current) {
        lastError.current = message;
        notify('error', message);
      }
    } finally {
      inFlightRef.current = false;
      if (serial === serialRef.current) setBusy(false);
    }
  }, [serial, notify]);

  /* In-flight-guarded setTimeout loop that pauses when inactive or not sampling. */
  useEffect(() => {
    if (!serial || !isActive || !sampling) return;
    let cancelled = false;
    let timer = 0;
    const loop = async () => {
      await read();
      if (!cancelled) {
        timer = window.setTimeout(() => void loop(), POLL_MS);
      }
    };
    void loop();
    return () => {
      cancelled = true;
      if (timer) window.clearTimeout(timer);
    };
  }, [serial, isActive, sampling, read]);

  const shown = useMemo(() => samples.slice(-windowSize), [samples, windowSize]);
  const latest = samples.length > 0 ? samples[samples.length - 1] : null;

  const fpsSeries = useMemo(() => shown.map((item) => item.fps), [shown]);
  const jankSeries = useMemo(
    () => shown.map((item) => (item.totalFrames > 0 ? (item.jankyFrames / item.totalFrames) * 100 : 0)),
    [shown]
  );
  const cpuSeries = useMemo(() => shown.map((item) => item.cpuPercent), [shown]);
  const memSeries = useMemo(
    () =>
      shown.map((item) =>
        item.memTotalKb > 0 ? Math.max(0, ((item.memTotalKb - item.memFreeKb) / item.memTotalKb) * 100) : 0
      ),
    [shown]
  );

  const jankyFrames = useMemo(() => shown.reduce((total, item) => total + item.jankyFrames, 0), [shown]);
  const totalFrames = useMemo(() => shown.reduce((total, item) => total + item.totalFrames, 0), [shown]);

  const p50 = percentile(fpsSeries, 0.5);
  const p90 = percentile(fpsSeries, 0.9);
  const p99 = percentile(fpsSeries, 0.99);
  const jankRatio = totalFrames ? (jankyFrames / totalFrames) * 100 : 0;

  const memTotal = latest ? latest.memTotalKb * 1024 : 0;
  const memFree = latest ? latest.memFreeKb * 1024 : 0;
  const memUsed = Math.max(0, memTotal - memFree);
  const memRatio = memTotal > 0 ? (memUsed / memTotal) * 100 : 0;

  const procs = useMemo(() => {
    if (!latest) return [];
    const needle = procQuery.trim().toLowerCase();
    const list = needle ? latest.top.filter((row) => row.name.toLowerCase().includes(needle)) : [...latest.top];
    const mul = procAsc ? 1 : -1;
    list.sort((a, b) => {
      const cmp =
        procSort === 'name'
          ? a.name.localeCompare(b.name)
          : procSort === 'mem'
            ? numberFrom(a.mem) - numberFrom(b.mem)
            : numberFrom(a.cpu) - numberFrom(b.cpu);
      return cmp * mul;
    });
    return list;
  }, [latest, procSort, procAsc, procQuery]);

  const cpuCeiling = useMemo(() => Math.max(1, ...(latest ? latest.top.map((row) => numberFrom(row.cpu)) : [1])), [latest]);

  const hasSamples = samples.length > 0;

  if (!serial) {
    return (
      <div className="vw-grid vd-fit">
        <Panel title={t('Performance')} icon={<Gauge size={15} />} className="vd-grow">
          <div className="dd-inset-frame">
            <Empty text={t('Select a device to measure performance.')} />
          </div>
        </Panel>
      </div>
    );
  }

  if (!latest || samples.length === 0) {
    return (
      <div className="vd-page-scroll">
        <Toolbar>
          <button
            type="button"
            className={sampling ? 'emu-btn' : 'emu-btn primary'}
            disabled={!isActive}
            onClick={() => setSampling((value) => !value)}
          >
            {sampling ? <Pause size={13} /> : <Play size={13} />} {sampling ? t('Pause sampling') : t('Resume sampling')}
          </button>
          <button type="button" className="emu-btn ghost" disabled={busy} onClick={() => void read()}>
            <RefreshCw size={13} /> {t('Refresh')}
          </button>
          <span className="vw-toolbar-sep" aria-hidden="true" />
          <span className={sampling && isActive && !error ? 'vw-status live' : error ? 'vw-status warn' : 'vw-status'}>
            {!isActive ? t('paused') : !sampling ? t('Sampling paused') : error ? t('Read failed') : t('Waiting for first sample')}
          </span>
        </Toolbar>
        {error ? <p className="vw-error">{error}</p> : null}
        <Panel title={t('Performance')} icon={<Gauge size={15} />} className="vd-grow">
          <div className="dd-inset-frame">
            <Empty text={sampling ? t('Collecting samples') : t('Sampling is paused.')} />
          </div>
        </Panel>
      </div>
    );
  }

  const register = () => {
    if (!latest) return;
    const summary = `fps=${latest.fps.toFixed(1)} jank=${jankyFrames}/${totalFrames} p90=${p90.toFixed(1)} cpu=${latest.cpuPercent.toFixed(1)}% mem=${bytes(memUsed)}`;
    onAction(summary);
  };

  const fpsFormat = (value: number) => `${value.toFixed(1)} fps`;
  const pctFormat = (value: number) => `${value.toFixed(1)}%`;

  const fpsHealth =
    latest.fps >= 45 ? { tone: 'live' as const, label: t('Smooth') } : latest.fps >= 25 ? { tone: 'cyan' as const, label: t('Fair') } : { tone: 'warn' as const, label: t('Laggy') };

  return (
    <div className="vd-page-scroll">
      <Toolbar>
        <button
          type="button"
          className={sampling ? 'emu-btn' : 'emu-btn primary'}
          disabled={!isActive}
          onClick={() => setSampling((value) => !value)}
        >
          {sampling ? <Pause size={13} /> : <Play size={13} />} {sampling ? t('Pause sampling') : t('Resume sampling')}
        </button>
        <button type="button" className="emu-btn ghost" disabled={busy} onClick={() => void read()}>
          <RefreshCw size={13} /> {t('Refresh')}
        </button>
        <button type="button" className="emu-btn ghost" disabled={!latest} data-tip={t('Copy the current summary to the action log')} onClick={register}>
          <Pin size={13} /> {t('Snapshot')}
        </button>
        <span className="vw-toolbar-sep" aria-hidden="true" />
        <span className={sampling && isActive && !error ? 'vw-status live' : error ? 'vw-status warn' : 'vw-status'}>
          {!isActive ? t('paused') : !sampling ? t('Sampling paused') : error ? t('Read failed') : hasSamples ? t('Sampling') : t('Waiting for first sample')}
        </span>
        <span className="vw-note mono vw-tabular">
          {hasSamples ? `${samples.length}/${HISTORY}` : `0/${HISTORY}`} {t('samples, every')} {POLL_MS / 1000} s
        </span>
        <div className="vw-toolbar-spacer" />
        <span className="vw-note">{t('Shown window')}</span>
        <SegmentedControl<string>
          size="sm"
          ariaLabel={t('Shown window')}
          value={String(windowSize)}
          onChange={(v) => setWindowSize(Number(v))}
          options={WINDOWS.map((size) => ({ value: String(size), label: String(size) }))}
        />
      </Toolbar>

      {error ? <p className="vw-error">{error}</p> : null}

      <div className="vw-kpis">
            <SpotlightSurface active className="bento-card">
              <div className="vw-kpi-head">
                <span className="vw-subhead flat">
                  <Activity size={13} /> {t('Current FPS')}
                </span>
                <span className={`vw-status ${fpsHealth.tone === 'live' ? 'live' : fpsHealth.tone === 'warn' ? 'warn' : ''}`}>
                  {fpsHealth.label}
                </span>
              </div>
              <div className="vw-kpi-value mono">
                {latest.fps.toFixed(1)}
                <small>fps</small>
              </div>
              <div className="vw-kpi-meta">
                <span>p50 <b>{p50.toFixed(1)}</b></span>
                <span>p90 <b>{p90.toFixed(1)}</b></span>
                <span>p99 <b>{p99.toFixed(1)}</b></span>
              </div>
            </SpotlightSurface>

            <SpotlightSurface className="bento-card">
              <div className="vw-kpi-head">
                <span className="vw-subhead flat">
                  <ChartLine size={13} /> {t('Jank')}
                </span>
                <span className={jankRatio > 5 ? 'vw-status warn' : 'vw-status'}>
                  {jankRatio > 5 ? t('High') : t('Low')}
                </span>
              </div>
              <div className="vw-kpi-value mono">
                {jankRatio.toFixed(1)}
                <small>%</small>
              </div>
              <div className="vw-kpi-meta">
                <span>{jankyFrames} / {totalFrames} {t('frames')}</span>
              </div>
            </SpotlightSurface>

            <SpotlightSurface className="bento-card">
              <div className="vw-kpi-head">
                <span className="vw-subhead flat">
                  <Cpu size={13} /> {t('CPU')}
                </span>
                <span className="vw-status">{latest.top.length} {t('processes')}</span>
              </div>
              <div className="vw-kpi-value mono">
                {latest.cpuPercent.toFixed(1)}
                <small>%</small>
              </div>
              <Bar percent={Math.min(100, latest.cpuPercent)} tone={latest.cpuPercent > 85 ? 'warn' : 'ok'} />
            </SpotlightSurface>

            <SpotlightSurface className="bento-card">
              <div className="vw-kpi-head">
                <span className="vw-subhead flat">
                  <HardDrive size={13} /> {t('Memory')}
                </span>
                <span className={memRatio > 90 ? 'vw-status warn' : 'vw-status'}>{memRatio.toFixed(0)}%</span>
              </div>
              <div className="vw-kpi-value mono">{bytes(memUsed)}</div>
              <div className="vw-kpi-meta">
                <span>{t('of')} {bytes(memTotal)}</span>
                <span>{t('free')} {bytes(memFree)}</span>
              </div>
            </SpotlightSurface>
          </div>

          <Panel
            title={t('FPS in window')}
            icon={<ChartLine size={15} />}
            className="vd-panel"
            actions={
              <span className="vw-inline-counts">
                <span className="vw-inline-count"><b>{hasSamples ? Math.min(...fpsSeries).toFixed(1) : '-'}</b> {t('min')}</span>
                <span className="vw-inline-count"><b>{hasSamples ? Math.max(...fpsSeries).toFixed(1) : '-'}</b> {t('max')}</span>
                <span className="vw-inline-count"><b>{latest.fps.toFixed(1)}</b> {t('last')}</span>
              </span>
            }
          >
            <div className="vd-body vw-scroll">
              <SparkChart
                values={fpsSeries}
                format={fpsFormat}
                label={t('FPS series')}
                height={112}
              />
              <div className="vw-perf-split">
                <div className="vw-perf-block">
                  <span className="vw-subhead flat">{t('Jank per sample')}</span>
                  <div className="vw-mini-bars" aria-hidden="true">
                    {jankSeries.map((value, index) => (
                      <i key={index} style={{ height: `${Math.max(3, Math.min(100, value * 4))}%` }} className={value > 5 ? 'warn' : undefined} />
                    ))}
                  </div>
                  <p className="vw-note mono vw-tabular">
                    {jankRatio.toFixed(2)}% {t('of window frames janky')}
                  </p>
                </div>
                <div className="vw-perf-block">
                  <span className="vw-subhead flat">{t('Jank series')}</span>
                  <SparkChart values={jankSeries} format={pctFormat} label={t('Jank series')} height={56} color={jankRatio > 5 ? 'var(--warn)' : 'var(--accent-2)'} />
                </div>
              </div>
              {latest.note ? <p className="vw-note">{latest.note}</p> : null}
            </div>
          </Panel>

          <Panel
            title={t('Top processes')}
            icon={<Gauge size={15} />}
            className="vd-panel"
            actions={
              <span className="vw-input-icon vw-input-icon-sm">
                <input
                  aria-label={t('Filter processes')}
                  placeholder={t('Filter processes…')}
                  value={procQuery}
                  onChange={(event) => setProcQuery(event.target.value)}
                />
              </span>
            }
          >
            {latest.top.length === 0 ? (
              <Empty text={t('No processes in this sample.')} />
            ) : (
              <div className="vw-table-wrap">
                <table className="nice-table vw-proc-table">
                  <thead>
                    <tr>
                      <th scope="col" aria-sort={procSort === 'name' ? (procAsc ? 'ascending' : 'descending') : 'none'}>
                        <button type="button" className="vw-sort" onClick={() => { if (procSort === 'name') setProcAsc((v) => !v); else { setProcSort('name'); setProcAsc(true); } }}>
                          {t('Process')}
                          {procSort === 'name' ? procAsc ? <ArrowUp size={11} /> : <ArrowDown size={11} /> : null}
                        </button>
                      </th>
                      <th scope="col" aria-sort={procSort === 'cpu' ? (procAsc ? 'ascending' : 'descending') : 'none'}>
                        <button type="button" className="vw-sort" onClick={() => { if (procSort === 'cpu') setProcAsc((v) => !v); else { setProcSort('cpu'); setProcAsc(false); } }}>
                          {t('CPU')}
                          {procSort === 'cpu' ? procAsc ? <ArrowUp size={11} /> : <ArrowDown size={11} /> : null}
                        </button>
                      </th>
                      <th scope="col" aria-sort={procSort === 'mem' ? (procAsc ? 'ascending' : 'descending') : 'none'}>
                        <button type="button" className="vw-sort" onClick={() => { if (procSort === 'mem') setProcAsc((v) => !v); else { setProcSort('mem'); setProcAsc(false); } }}>
                          {t('Memory')}
                          {procSort === 'mem' ? procAsc ? <ArrowUp size={11} /> : <ArrowDown size={11} /> : null}
                        </button>
                      </th>
                    </tr>
                  </thead>
                  <tbody>
                    {procs.map((row, index) => {
                      const cpu = numberFrom(row.cpu);
                      return (
                        <tr key={`${row.name}-${index}`}>
                          <td className="mono vw-proc-name">{row.name}</td>
                          <td className="mono vw-tabular vw-proc-cpu">
                            <span className="vw-mini-bar" aria-hidden="true">
                              <i style={{ width: `${Math.min(100, (cpu / cpuCeiling) * 100)}%` }} />
                            </span>
                            {text(row.cpu, '-')}
                          </td>
                          <td className="mono vw-tabular vw-num">{text(row.mem, '-')}</td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
                {procs.length === 0 ? <Empty text={t('No process matches the filter.')} /> : null}
              </div>
            )}
          </Panel>
    </div>
  );
}