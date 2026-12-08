/* Accessibility auditor tab. Reads the real uiautomator hierarchy plus a device
   screenshot, runs the pure detectors from lib/a11y and maps every finding back
   onto the screen in both directions. Every number shown comes from a reading
   taken at that moment; when a reading is impossible the tab says so instead of
   showing a fabricated report. */

import { memo, useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import type { CSSProperties, MouseEvent as ReactMouseEvent } from 'react';
import {
  Accessibility, ChevronRight, CircleAlert, Download, MousePointerClick, RefreshCw, Scan,
  ShieldCheck, X
} from 'lucide-react';
import { Empty, Kv, Panel, Pill, StatefulButton, Toolbar, text } from '../components/kit';
import { captureLiveMirrorDataUrl } from '../components/stage';
import { api } from '../lib/api';
import { CHECK_COUNT, DETECTOR_COUNT, DETECTORS, hitTest, parseA11yXml, runAudit, summarize } from '../lib/a11y';
import { t, useT } from '../lib/i18n';
import { parseBounds } from '../lib/color';
import type { ImageDataLike } from '../lib/color';
import type { A11yFinding, A11yNode, A11yReport, A11ySeverity, ViewProps } from '../lib/types';

type Busy = string;
type SeverityFilter = 'all' | A11ySeverity;

const SEVERITIES: [A11ySeverity, string][] = [
  ['critical', 'Critical'],
  ['serious', 'Serious'],
  ['moderate', 'Moderate'],
  ['minor', 'Minor'],
  ['info', 'Info']
];

const TONES: Record<A11ySeverity, 'accent' | 'muted' | 'warn' | 'danger'> = {
  critical: 'danger',
  serious: 'warn',
  moderate: 'accent',
  minor: 'muted',
  info: 'muted'
};

type HoverStore = {
  get: () => string;
  set: (id: string) => void;
  subscribe: (cb: () => void) => () => void;
};

function createHoverStore(): HoverStore {
  let value = '';
  const listeners = new Set<() => void>();
  return {
    get: () => value,
    set: (next: string) => {
      if (value === next) return;
      value = next;
      listeners.forEach((cb) => cb());
    },
    subscribe: (cb: () => void) => {
      listeners.add(cb);
      return () => {
        listeners.delete(cb);
      };
    }
  };
}

/** Isolated stage highlight overlay: subscribes to HoverStore so row hover never re-renders the finding cards! */
function A11yStageOverlay(props: {
  hoverStore: HoverStore;
  findingsById: Map<string, A11yFinding>;
  activeBounds: string;
  hitBounds: string;
  capture: { width: number; height: number };
}) {
  const hoverId = useSyncExternalStore(props.hoverStore.subscribe, props.hoverStore.get);
  const hovered = hoverId ? props.findingsById.get(hoverId) ?? null : null;
  const drawnBounds = hovered ? hovered.bounds : props.activeBounds || props.hitBounds;
  const drawnBox = drawnBounds ? parseBounds(drawnBounds) : null;

  if (!drawnBox || props.capture.width <= 0 || props.capture.height <= 0) {
    return null;
  }

  const style: CSSProperties = {
    position: 'absolute',
    left: `${(Math.min(drawnBox.x1, drawnBox.x2) / props.capture.width) * 100}%`,
    top: `${(Math.min(drawnBox.y1, drawnBox.y2) / props.capture.height) * 100}%`,
    width: `${(drawnBox.width / props.capture.width) * 100}%`,
    height: `${(drawnBox.height / props.capture.height) * 100}%`,
    right: 'auto',
    bottom: 'auto',
    pointerEvents: 'none'
  };

  return (
    <div className="design-overlay cad-selection-frame" style={style} aria-hidden="true">
      <span className="cad-pin tl" />
      <span className="cad-pin tr" />
      <span className="cad-pin bl" />
      <span className="cad-pin br" />
    </div>
  );
}

const FindingRow = memo(function FindingRow(props: {
  finding: A11yFinding;
  isSelected: boolean;
  busy: boolean;
  hoverStore: HoverStore;
  onSelect: (id: string) => void;
  onTap: (finding: A11yFinding) => void;
}) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const { finding, isSelected, busy, hoverStore, onSelect, onTap } = props;
  return (
    <li
      id={`a11y-finding-${finding.id}`}
      className={isSelected ? 'vw-row a11y-finding active' : 'vw-row a11y-finding'}
      style={{ contentVisibility: 'auto', containIntrinsicBlockSize: 'auto 3.5rem' } as CSSProperties}
      onMouseEnter={() => hoverStore.set(finding.id)}
      onMouseLeave={() => hoverStore.set('')}
    >
      <button
        type="button"
        className="vw-row-main as-button"
        aria-expanded={open}
        onFocus={() => hoverStore.set(finding.id)}
        onBlur={() => hoverStore.set('')}
        onClick={() => {
          onSelect(finding.id);
          setOpen((value) => !value);
        }}
      >
        <span className="a11y-finding-head">
          <b>{t(finding.title)}</b>
          <small className="mono">{finding.wcag}</small>
        </span>
        <small className="mono a11y-finding-rule">{finding.rule}</small>
        {open ? (
          <>
            <small className="mono">{finding.snippet}</small>
            <small className="vw-note">{t(finding.description)}</small>
            <small className="vw-note">{t(finding.suggestion)}</small>
            {finding.value ? <small className="mono">{finding.value}</small> : null}
          </>
        ) : null}
      </button>
      <Pill tone={TONES[finding.severity]}>{t(finding.severity)}</Pill>
      {isSelected ? (
        <button type="button" className="emu-btn" disabled={busy} onClick={() => onTap(finding)}>
          <MousePointerClick size={12} /> {t('Tap on device')}
        </button>
      ) : null}
    </li>
  );
});

/** Decodes a PNG data URL into the structural ImageData the libs consume. */
async function decodeImage(dataUrl: string): Promise<{ image: ImageDataLike; width: number; height: number; url: string }> {
  const element = await new Promise<HTMLImageElement>((resolve, reject) => {
    const img = new Image();
    img.onload = () => resolve(img);
    img.onerror = () => reject(new Error(t('Could not decode the image.')));
    img.src = dataUrl;
  });
  const width = element.naturalWidth || element.width;
  const height = element.naturalHeight || element.height;
  const canvas = document.createElement('canvas');
  canvas.width = width;
  canvas.height = height;
  const context = canvas.getContext('2d');
  if (!context) throw new Error(t('Canvas 2D unavailable in this webview.'));
  context.drawImage(element, 0, 0);
  const pixels = context.getImageData(0, 0, width, height);
  return { image: { width, height, data: pixels.data }, width, height, url: dataUrl };
}

function describe(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

export type AccessibilityProps = ViewProps & { onAction: (text: string) => void };

export function AccessibilityView(props: AccessibilityProps) {
  const t = useT();
  const { serial, mirroring, notify, onAction } = props;

  const hoverStore = useMemo(() => createHoverStore(), []);
  const [nodes, setNodes] = useState<A11yNode[]>([]);
  const [capture, setCapture] = useState<{ url: string; width: number; height: number } | null>(null);
  const [report, setReport] = useState<A11yReport | null>(null);
  const [filter, setFilter] = useState<SeverityFilter>('all');
  const [activeId, setActiveId] = useState('');
  const [hitNode, setHitNode] = useState<A11yNode | null>(null);
  const [busy, setBusy] = useState<Busy>('');
  const [error, setError] = useState('');
  const imageRef = useRef<HTMLImageElement>(null);
  const serialRef = useRef(serial);
  serialRef.current = serial;
  const mirroringRef = useRef(mirroring);
  mirroringRef.current = mirroring;

  /* A new device invalidates every reading taken from the previous one. */
  useEffect(() => {
    setNodes([]);
    setCapture(null);
    setReport(null);
    setFilter('all');
    setActiveId('');
    hoverStore.set('');
    setHitNode(null);
    setError('');
    setBusy('');
  }, [serial, hoverStore]);

  const audit = useCallback(async () => {
    if (!serial) return;
    setBusy(t('Auditing…'));
    setError('');
    try {
      const xml = await api.a11yDump(serial);
      const parsed = parseA11yXml(xml);
      const liveFrame = mirroringRef.current ? captureLiveMirrorDataUrl() : null;
      const shot = liveFrame || (await api.screenDataUrl(serial));
      const decoded = await decodeImage(shot);
      let density = 0;
      let screen = t('capture {size}', { size: `${decoded.width}×${decoded.height}` });
      try {
        const display = await api.displayState(serial);
        density = display.density;
        screen = `${display.width}×${display.height} @${display.density} dpi`;
      } catch {
        /* keep the capture-derived screen string */
      }
      const next = runAudit(parsed, {
        nodes: parsed,
        image: decoded.image,
        density,
        screenWidth: decoded.width,
        screenHeight: decoded.height,
        serial,
        screen
      });
      if (serial !== serialRef.current) return;
      setNodes(parsed);
      setCapture({ url: decoded.url, width: decoded.width, height: decoded.height });
      setReport(next);
      setActiveId('');
      hoverStore.set('');
      setHitNode(null);
      onAction(t('Run Audit (Accessibility): {findings} findings in {nodes} nodes', { findings: next.findings.length, nodes: parsed.length }));
      notify('info', t('Audit done, {findings} findings in {nodes} nodes', { findings: next.findings.length, nodes: parsed.length }));
    } catch (issue) {
      setError(describe(issue));
      notify('error', `Accessibility: ${describe(issue)}`);
    } finally {
      setBusy('');
    }
  }, [serial, notify, onAction, hoverStore]);

  const exportReport = useCallback(async () => {
    if (!report) return;
    setBusy(t('Exporting…'));
    setError('');
    try {
      const path = await api.exportLogcat(JSON.stringify(report, null, 2).split('\n'), 'a11y-report.json');
      onAction('a11y report -> ' + path);
      notify('info', t('Report saved to {path}', { path }));
    } catch (issue) {
      setError(describe(issue));
      notify('error', `Accessibility export: ${describe(issue)}`);
    } finally {
      setBusy('');
    }
  }, [report, notify, onAction]);

  const tap = useCallback(
    async (finding: A11yFinding) => {
      const box = parseBounds(finding.bounds);
      if (!box) {
        notify('error', t('Finding {id} has no readable bounds ({bounds}).', { id: finding.id, bounds: finding.bounds }));
        return;
      }
      setBusy(t('Sending tap…'));
      setError('');
      try {
        const out = await api.a11yTap(serial, box.cx, box.cy);
        onAction(`a11y tap ${box.cx},${box.cy} -> ${out.trim()}`);
        notify('info', t('Tap sent at {x}×{y}.', { x: box.cx, y: box.cy }));
      } catch (issue) {
        setError(describe(issue));
        notify('error', `a11y tap: ${describe(issue)}`);
      } finally {
        setBusy('');
      }
    },
    [serial, notify, onAction]
  );

  const handleTap = useCallback(
    (finding: A11yFinding) => {
      void tap(finding);
    },
    [tap]
  );

  /** Click on the screenshot: natural pixels come from the rendered ratio. */
  const pickAt = (event: ReactMouseEvent<HTMLImageElement>) => {
    const element = imageRef.current;
    if (!element || !capture) return;
    const rect = element.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return;
    const x = Math.round((event.clientX - rect.left) * (capture.width / rect.width));
    const y = Math.round((event.clientY - rect.top) * (capture.height / rect.height));
    const node = hitTest(nodes, x, y);
    if (!node) {
      setHitNode(null);
      setActiveId('');
      notify('info', t('No accessible node at {x}×{y}.', { x, y }));
      return;
    }
    setHitNode(node);
    const match = report ? report.findings.find((item) => item.nodeId === node.id) ?? null : null;
    if (!match) {
      setActiveId('');
      notify('info', t('Node {id} at {x}×{y} has no associated finding.', { id: node.id, x, y }));
      return;
    }
    setActiveId(match.id);
    window.setTimeout(() => {
      document.getElementById(`a11y-finding-${match.id}`)?.scrollIntoView({ block: 'nearest' });
    }, 0);
  };

  const summary = useMemo(() => (report ? summarize(report) : null), [report]);

  const findingsById = useMemo(() => {
    const map = new Map<string, A11yFinding>();
    if (report) {
      for (const item of report.findings) map.set(item.id, item);
    }
    return map;
  }, [report]);

  const findings = useMemo(() => {
    if (!report) return [];
    return filter === 'all' ? report.findings : report.findings.filter((item) => item.severity === filter);
  }, [report, filter]);

  const active = activeId ? findingsById.get(activeId) ?? null : null;

  if (!serial) {
    return (
      <div className="vw-grid vd-fit">
        <Panel title={t('Accessibility')} icon={<Accessibility size={15} />} className="vd-grow">
          <div className="dd-inset-frame">
            <Empty text={t('Select a device to audit accessibility.')} />
          </div>
        </Panel>
      </div>
    );
  }

  return (
    <div className="vw-grid vd-fit">
      <Toolbar>
        <StatefulButton variant="primary" disabled={!!busy} onAction={() => audit()}>
          <Scan size={13} /> {t('Run Audit')}
        </StatefulButton>
        <StatefulButton variant="ghost" disabled={!!busy || !report} onAction={() => exportReport()}>
          <Download size={13} /> {t('Export report')}
        </StatefulButton>
        <button
          type="button"
          className="emu-btn ghost"
          disabled={!report}
          onClick={() => {
            setActiveId('');
            hoverStore.set('');
            setHitNode(null);
          }}
        >
          <X size={13} /> {t('Clear selection')}
        </button>
        <span className="vw-toolbar-sep" aria-hidden="true" />
        <span className={busy ? 'vw-status warn' : report ? 'vw-status live' : 'vw-status'}>
          {busy ? busy : report ? t('Audit ready') : t('No audit yet')}
        </span>
        {report ? (
          <span className="vw-inline-counts a11y-inline">
            <span className="vw-inline-count"><b>{report.nodeCount}</b> {t('nodes')}</span>
            <span className="vw-inline-count"><b>{report.findings.length}</b> {t('findings')}</span>
            <span className="vw-inline-count"><b>{report.checks}</b> {t('WCAG criteria')}</span>
            <span className="vw-inline-count"><b>{report.contrastSamples}</b> {t('contrast samples')}</span>
          </span>
        ) : null}
        <span className="vw-toolbar-spacer" />
        {report ? <span className="vw-note mono">{text(report.generatedAt, '-')}</span> : null}
      </Toolbar>

      {error ? (
        <p className="vw-error">
          <CircleAlert size={13} /> {error}
        </p>
      ) : null}

      <div className="vw-grid two vd-fill vd-grow">
        <Panel
          title={t('Screen & findings')}
          icon={<Accessibility size={15} />}
          className="vd-panel"
          actions={
            <span className="vw-inline-count">
              <b>{findings.length}</b> / {report ? report.findings.length : 0}
            </span>
          }
        >
          {!capture ? (
            <div className="dd-inset-frame">
              <Empty text={t('Run the audit to capture the screen.')} />
            </div>
          ) : (
            <div className="capture-stage">
              <div style={{ position: 'relative', display: 'inline-block', maxWidth: '100%' }}>
                <img
                  ref={imageRef}
                  className="design-layer"
                  src={capture.url}
                  alt={t('Screenshot of the audited device')}
                  draggable={false}
                  style={{ display: 'block', maxWidth: '100%', maxHeight: '34vh', cursor: 'crosshair' }}
                  onClick={pickAt}
                />
                <A11yStageOverlay
                  hoverStore={hoverStore}
                  findingsById={findingsById}
                  activeBounds={active ? active.bounds : ''}
                  hitBounds={hitNode ? hitNode.bounds : ''}
                  capture={capture}
                />
              </div>
            </div>
          )}

          <div className="vw-chips a11y-chips" role="group" aria-label={t('SEVERITY')}>
            <button type="button" className={filter === 'all' ? 'vw-chip on' : 'vw-chip'} aria-pressed={filter === 'all'} onClick={() => setFilter('all')}>
              {t('all')} <b className="mono">{report ? report.findings.length : 0}</b>
            </button>
            {SEVERITIES.map(([value, label]) => (
              <button
                key={value}
                type="button"
                className={filter === value ? 'vw-chip on' : 'vw-chip'}
                aria-pressed={filter === value}
                onClick={() => setFilter(value)}
              >
                {t(label)} <b className="mono">{summary ? summary.bySeverity[value] : 0}</b>
              </button>
            ))}
          </div>

          {findings.length === 0 ? (
            <div className="dd-inset-frame">
              <Empty text={report ? t('No findings for this filter.') : t('No audit run yet.')} />
            </div>
          ) : (
            <div className="vw-scroll">
              <ul className="vw-list">
                {findings.map((finding) => (
                  <FindingRow
                    key={finding.id}
                    finding={finding}
                    isSelected={finding.id === activeId}
                    busy={!!busy}
                    hoverStore={hoverStore}
                    onSelect={setActiveId}
                    onTap={handleTap}
                  />
                ))}
              </ul>
            </div>
          )}
        </Panel>

        <Panel
          title={t('Detectors')}
          icon={<ShieldCheck size={15} />}
          className="vd-panel"
          actions={
            <button type="button" className="emu-btn ghost" disabled={!!busy} onClick={() => void audit()}>
              <RefreshCw size={13} /> {t('Re-run')}
            </button>
          }
        >
          <div className="vd-body vw-scroll">
            <Kv
              rows={[
                ['Serial', text(serial, '-')],
                [t('Findings'), report ? report.findings.length : '-'],
                [t('Criteria without findings'), summary ? summary.passed : '-'],
                [t('Screenshot'), capture ? `${capture.width}×${capture.height}` : '-'],
                [t('Screen'), report ? text(report.screen, '-') : '-'],
                [t('Detectors run'), report ? report.detectors : '-']
              ]}
            />
            {report?.note ? <p className="vw-note">{t(report.note)}</p> : null}

            <details className="vw-details">
              <summary>
                {t('{count} detectors, {checks} WCAG criteria', { count: DETECTOR_COUNT, checks: CHECK_COUNT })}
                <ChevronRight size={12} aria-hidden="true" />
              </summary>
              <div className="vw-chips">
                {DETECTORS.map((detector) => (
                  <span key={detector.id} className="vw-chip mono">
                    {t(detector.title)} <b>{detector.wcag}</b>
                  </span>
                ))}
              </div>
            </details>

            <h3 className="vw-subhead">{t('Element under the click')}</h3>
            {hitNode ? (
              <pre className="mono vw-out">{`${hitNode.className}\nbounds ${hitNode.bounds}\ntext "${hitNode.text}"\ndesc "${hitNode.contentDesc}"\nid ${hitNode.resourceId || '-'}`}</pre>
            ) : (
              <p className="vw-note">{t('Click the screenshot to inspect a node.')}</p>
            )}
          </div>
        </Panel>
      </div>
    </div>
  );
}
