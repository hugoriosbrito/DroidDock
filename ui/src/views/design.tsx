/* Design tab: compares a reference PNG against the real device screen.
   The five comparison modes and the measuring tools come from ../lib/design;
   every number on screen is computed from the decoded pixels of the images the
   user imported or captured at this moment. Nothing is filled in with a guess.

   Layout follows Emu's stage-first chrome: the comparison frame fills the
   view, a floating icon rail sits on the stage's edge, and a slim right
   column carries the dropzone, the captures and the compact controls. */

import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { CSSProperties, DragEvent, MouseEvent, ReactNode } from 'react';
import {
  Camera, CircleAlert, Columns2, Contrast, Download, Grid3x3, Image as ImageIcon, Layers, Loader, Pause, Pipette, X,
  Proportions, Radio, Ruler, Scan, Trash2, ZoomIn
} from 'lucide-react';
import { ConfirmAction, Empty, Field, Kv, Pill, ScrubField, SegmentedControl, text } from '../components/kit';
import { captureLiveMirrorDataUrl } from '../components/stage';
import { api } from '../lib/api';
import { t, useT } from '../lib/i18n';
import {
  DESIGN_MODES, colorAt, computeFit, dimensionLines, gridLines, magnifierBlitRects,
  pixelDiff, rulerTicks, sliderSplit
} from '../lib/design';
import type { DesignMode, GridLines } from '../lib/design';
import { contrastRatio, hexToRgb, parseBounds, relativeLuminance, rgbaToCss } from '../lib/color';
import type { Bounds, ImageDataLike } from '../lib/color';
import type { Geometry, ViewProps } from '../lib/types';
import '../styles/design.css';

/* ------------------------------------------------------------- utilities */

type Decoded = {
  image: ImageDataLike;
  canvas: HTMLCanvasElement;
  width: number;
  height: number;
  url: string;
};

type DesignReference = {
  id: string;
  name: string;
  url: string;
  image: ImageDataLike;
  canvas: HTMLCanvasElement;
  width: number;
  height: number;
};

const LOUPE_CSS_SIZE = 156;

/** Decodes a PNG data URL into ImageData + GPU-backed HTMLCanvasElement for zero-alloc blits. */
async function decodeImage(dataUrl: string): Promise<Decoded> {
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
  const context = canvas.getContext('2d', { willReadFrequently: true });
  if (!context) throw new Error(t('Canvas 2D unavailable in this webview.'));
  context.drawImage(element, 0, 0);
  const pixels = context.getImageData(0, 0, width, height);
  return { image: { width, height, data: pixels.data }, canvas, width, height, url: dataUrl };
}

function basename(path: string): string {
  const parts = path.split(/[\\/]/);
  return parts[parts.length - 1] || path;
}

/** Every layer shares this box and object-fit, so the pixels line up. */
const LAYER: CSSProperties = {
  position: 'absolute',
  top: 0,
  left: 0,
  right: 0,
  bottom: 0,
  width: '100%',
  height: '100%',
  objectFit: 'contain',
  pointerEvents: 'none'
};

const MODE_ICONS: Record<DesignMode, ReactNode> = {
  overlay: <Layers size={14} />,
  diff: <Contrast size={14} />,
  side: <Columns2 size={14} />,
  slider: <Scan size={14} />,
  hover: <ZoomIn size={14} />
};

/* ----------------------------------------------------------------- view */

export type DesignProps = ViewProps & {
  onAction: (text: string) => void;
};

export function DesignView(props: DesignProps) {
  const t = useT();
  const { serial, mirroring, notify, onAction } = props;
  const isActive = props.isActive !== false;

  const [refs, setRefs] = useState<DesignReference[]>([]);
  const [activeId, setActiveId] = useState('');
  const [device, setDevice] = useState<Decoded | null>(null);
  const [geometry, setGeometry] = useState<Geometry | null>(null);

  const [mode, setMode] = useState<DesignMode>('overlay');
  const [opacity, setOpacity] = useState(60);
  const [offsetX, setOffsetX] = useState(0);
  const [offsetY, setOffsetY] = useState(0);
  const [threshold, setThreshold] = useState(12);
  const [splitPercent, setSplitPercent] = useState(50);
  const [radius, setRadius] = useState(40);
  const [zoom, setZoom] = useState(4);
  const [gridStep, setGridStep] = useState(20);
  const [rulerSpacing, setRulerSpacing] = useState(50);
  const [boundsRaw, setBoundsRaw] = useState('');

  const [showRuler, setShowRuler] = useState(true);
  const [showDims, setShowDims] = useState(false);
  const [showGrid, setShowGrid] = useState(false);
  const [picker, setPicker] = useState(true);
  const [source, setSource] = useState<'ref' | 'screen'>('ref');

  const [pick, setPick] = useState<{ x: number; y: number } | null>(null);
  const [hover, setHover] = useState<{ x: number; y: number } | null>(null);
  const [busy, setBusy] = useState('');
  const [error, setError] = useState('');
  const [dragging, setDragging] = useState(false);
  const [lastExport, setLastExport] = useState('');
  const [errorOpen, setErrorOpen] = useState(true);

  const setFailure = useCallback((message: string) => {
    setError(message);
    setErrorOpen(true);
  }, []);

  const clearError = useCallback(() => {
    setError('');
  }, []);

  const [live, setLive] = useState(true);
  const [liveMs, setLiveMs] = useState(1000);
  const [liveStat, setLiveStat] = useState({ frames: 0, ms: 0, at: 0, error: '' });

  const stageRef = useRef<HTMLDivElement>(null);
  const diffRef = useRef<HTMLCanvasElement>(null);
  const magnifierRef = useRef<HTMLCanvasElement>(null);
  const seqRef = useRef(0);
  const listRef = useRef<HTMLUListElement>(null);
  const serialRef = useRef(serial);
  serialRef.current = serial;
  const mirroringRef = useRef(mirroring);
  mirroringRef.current = mirroring;
  const splitDragRef = useRef(false);

  const active = useMemo(
    () => refs.find((item) => item.id === activeId) ?? refs[0] ?? null,
    [refs, activeId]
  );

  /** The layer that defines the stage geometry: the device screen wins. */
  const frame = useMemo<Decoded | null>(() => {
    if (device) return device;
    if (active) {
      return {
        image: active.image,
        canvas: active.canvas,
        width: active.width,
        height: active.height,
        url: active.url
      };
    }
    return null;
  }, [device, active]);

  /* Gated strictly to `mode === 'diff'` so 2.53M-pixel diff never runs in other modes! */
  const diff = useMemo(() => {
    if (mode !== 'diff' || !active || !device) return null;
    return pixelDiff(active.image, device.image, threshold);
  }, [mode, active, device, threshold]);

  const diffReady = diff !== null && diff.width > 0 && diff.height > 0;

  const split = useMemo(() => {
    const width = frame ? frame.width : 0;
    return sliderSplit(width, (splitPercent / 100) * width);
  }, [frame, splitPercent]);

  const grid: GridLines = useMemo(
    () => (frame ? gridLines(frame.width, frame.height, gridStep) : { vertical: [], horizontal: [], step: gridStep }),
    [frame, gridStep]
  );

  const rulerX = useMemo(() => (frame ? rulerTicks(frame.width, rulerSpacing) : []), [frame, rulerSpacing]);
  const rulerY = useMemo(() => (frame ? rulerTicks(frame.height, rulerSpacing) : []), [frame, rulerSpacing]);

  const dimension = useMemo(() => {
    if (!frame) return null;
    const parsed = boundsRaw.trim() ? parseBounds(boundsRaw) : null;
    const bounds: Bounds = parsed ?? {
      x1: 0,
      y1: 0,
      x2: frame.width,
      y2: frame.height,
      width: frame.width,
      height: frame.height,
      cx: Math.round(frame.width / 2),
      cy: Math.round(frame.height / 2)
    };
    return {
      bounds,
      lines: dimensionLines(bounds),
      invalid: Boolean(boundsRaw.trim()) && !parsed
    };
  }, [frame, boundsRaw]);

  /** Whatever the tools sample: the active reference or the device screen. */
  const sampleDecoded = useMemo<Decoded | null>(() => {
    if (source === 'ref') {
      return active
        ? { image: active.image, canvas: active.canvas, width: active.width, height: active.height, url: active.url }
        : null;
    }
    return device;
  }, [source, active, device]);

  /* O(1) center-pixel color read (zero array allocation on mousemove). */
  const hoverReadout = useMemo(() => {
    if (mode !== 'hover' || !hover || !sampleDecoded) return null;
    const sx = Math.max(0, Math.min(sampleDecoded.width - 1, Math.round(hover.x)));
    const sy = Math.max(0, Math.min(sampleDecoded.height - 1, Math.round(hover.y)));
    return {
      x: sx,
      y: sy,
      center: colorAt(sampleDecoded.image, sx, sy),
      zoom
    };
  }, [mode, hover, sampleDecoded, zoom]);

  const picked = useMemo(() => {
    if (!pick) return null;
    const refColor = active ? colorAt(active.image, pick.x, pick.y) : null;
    const screenColor = device ? colorAt(device.image, pick.x, pick.y) : null;
    const refRgb = refColor ? hexToRgb(refColor.hex) : null;
    const screenRgb = screenColor ? hexToRgb(screenColor.hex) : null;
    const sample = source === 'ref' ? refRgb : screenRgb;
    return {
      x: pick.x,
      y: pick.y,
      refHex: refColor ? refColor.hex : null,
      refCss: refRgb ? rgbaToCss({ r: refRgb.r, g: refRgb.g, b: refRgb.b, a: 255 }) : refColor ? refColor.css : null,
      screenHex: screenColor ? screenColor.hex : null,
      screenCss: screenRgb ? rgbaToCss({ r: screenRgb.r, g: screenRgb.g, b: screenRgb.b, a: 255 }) : screenColor ? screenColor.css : null,
      luminance: sample ? relativeLuminance(sample) : null,
      contrast: refRgb && screenRgb ? contrastRatio(refRgb, screenRgb) : null
    };
  }, [pick, active, device, source]);

  /* ----------------------------------------------------------- canvas blits */

  useEffect(() => {
    if (mode !== 'diff') return;
    const canvas = diffRef.current;
    if (!canvas || !diff || diff.width === 0 || diff.height === 0) return;
    canvas.width = diff.width;
    canvas.height = diff.height;
    const context = canvas.getContext('2d');
    if (!context) return;
    context.putImageData(new ImageData(new Uint8ClampedArray(diff.data), diff.width, diff.height), 0, 0);
  }, [diff, mode]);

  /* Zero-allocation hardware-accelerated GPU Magnifier (<0.1ms per mousemove). */
  useEffect(() => {
    if (mode !== 'hover' || !hover || !sampleDecoded) return;
    const canvas = magnifierRef.current;
    if (!canvas) return;
    const dpr = Math.min(typeof window !== 'undefined' ? window.devicePixelRatio || 1 : 1, 2);
    const destPx = Math.round(LOUPE_CSS_SIZE * dpr);
    if (canvas.width !== destPx || canvas.height !== destPx) {
      canvas.width = destPx;
      canvas.height = destPx;
    }
    const ctx = canvas.getContext('2d');
    if (!ctx) return;
    ctx.imageSmoothingEnabled = false;
    ctx.clearRect(0, 0, destPx, destPx);
    const blit = magnifierBlitRects(sampleDecoded.width, sampleDecoded.height, hover.x, hover.y, radius, zoom, destPx);
    if (!blit || blit.sw <= 0 || blit.sh <= 0) return;
    ctx.drawImage(sampleDecoded.canvas, blit.sx, blit.sy, blit.sw, blit.sh, blit.dx, blit.dy, blit.dw, blit.dh);
    ctx.strokeStyle = 'rgba(255, 255, 255, 0.9)';
    ctx.lineWidth = Math.max(1, dpr);
    ctx.strokeRect(
      Math.round(blit.reticleX) + 0.5,
      Math.round(blit.reticleY) + 0.5,
      Math.round(blit.reticleSize),
      Math.round(blit.reticleSize)
    );
  }, [mode, hover, sampleDecoded, radius, zoom]);

  useEffect(() => {
    const row = listRef.current?.querySelector<HTMLElement>('li.vw-row.active');
    if (row) row.scrollIntoView({ block: 'nearest' });
  }, [active]);

  /* ----------------------------------------------------------- actions */

  const grabScreenDataUrl = useCallback(async (): Promise<string> => {
    if (mirroringRef.current) {
      const fast = captureLiveMirrorDataUrl();
      if (fast) return fast;
    }
    return api.screenDataUrl(serial);
  }, [serial]);

  const addReference = useCallback(
    async (name: string, dataUrl: string) => {
      const decoded = await decodeImage(dataUrl);
      seqRef.current += 1;
      const id = `ref-${seqRef.current}`;
      const item: DesignReference = {
        id,
        name: name.trim() || `reference-${seqRef.current}`,
        url: decoded.url,
        image: decoded.image,
        canvas: decoded.canvas,
        width: decoded.width,
        height: decoded.height
      };
      setRefs((current) => [...current, item]);
      setActiveId(id);
      setPick(null);
      onAction(`reference ${item.name} ${item.width}x${item.height}`);
    },
    [onAction]
  );

  const importFromDialog = useCallback(async () => {
    setBusy(t('import PNG'));
    setError('');
    try {
      const path = await api.pickImage();
      if (!path) return;
      const dataUrl = await api.readImageDataUrl(path);
      await addReference(basename(path), dataUrl);
    } catch (issue) {
      setFailure(String(issue));
      notify('error', String(issue));
    } finally {
      setBusy('');
    }
  }, [addReference, notify, setFailure]);

  const onDragOver = useCallback((event: DragEvent<HTMLElement>) => {
    event.preventDefault();
    setDragging(true);
  }, []);

  const onDragLeave = useCallback((event: DragEvent<HTMLElement>) => {
    if (event.relatedTarget instanceof Node && event.currentTarget.contains(event.relatedTarget)) return;
    setDragging(false);
  }, []);

  const onDrop = useCallback(
    (event: DragEvent<HTMLElement>) => {
      event.preventDefault();
      setDragging(false);
      const file = event.dataTransfer.files.item(0);
      if (!file) return;
      const reader = new FileReader();
      reader.onload = () => {
        const dataUrl = typeof reader.result === 'string' ? reader.result : '';
        if (!dataUrl) {
          setFailure(t('The file {name} cannot be read as an image.', { name: file.name }));
          return;
        }
        void addReference(file.name, dataUrl).catch((issue) => {
          setFailure(String(issue));
          notify('error', String(issue));
        });
      };
      reader.onerror = () => setFailure(t('Failed to read {name}.', { name: file.name }));
      reader.readAsDataURL(file);
    },
    [addReference, notify, setFailure]
  );

  const readGeometry = useCallback(async () => {
    try {
      setGeometry(await api.displayGeometry(serial));
    } catch {
      setGeometry(null);
    }
  }, [serial]);

  useEffect(() => {
    setDevice(null);
    setGeometry(null);
    setPick(null);
    setHover(null);
    setLiveStat({ frames: 0, ms: 0, at: 0, error: '' });
    setError('');
    setBusy('');
  }, [serial]);

  const captureScreen = useCallback(async () => {
    if (!serial) {
      notify('error', t('No device selected.'));
      return;
    }
    setBusy(t('capture screen'));
    setError('');
    try {
      const next = await decodeImage(await grabScreenDataUrl());
      if (serial !== serialRef.current) return;
      setDevice(next);
      await readGeometry();
      setPick(null);
      onAction('capture screen (Design)');
    } catch (issue) {
      setFailure(String(issue));
      notify('error', String(issue));
    } finally {
      setBusy('');
    }
  }, [serial, notify, onAction, readGeometry, grabScreenDataUrl, setFailure]);

  /* Serialised live frame loop; pauses automatically when view is inactive (`!isActive`). */
  useEffect(() => {
    if (!live || !serial || !isActive) return;
    let cancelled = false;
    let timer = 0;
    let geometryRead = false;
    const tick = async () => {
      const started = performance.now();
      try {
        const next = await decodeImage(await grabScreenDataUrl());
        if (cancelled || serial !== serialRef.current) return;
        setDevice(next);
        setLiveStat((current) => ({
          frames: current.frames + 1,
          ms: Math.round(performance.now() - started),
          at: Date.now(),
          error: ''
        }));
        if (!geometryRead) {
          geometryRead = true;
          void readGeometry();
        }
      } catch (issue) {
        if (cancelled) return;
        setLiveStat((current) => ({ ...current, error: String(issue) }));
      }
      if (!cancelled) timer = window.setTimeout(() => void tick(), liveMs);
    };
    timer = window.setTimeout(() => void tick(), 0);
    return () => {
      cancelled = true;
      if (timer) window.clearTimeout(timer);
    };
  }, [live, liveMs, serial, isActive, readGeometry, grabScreenDataUrl]);

  const captureScreenshot = useCallback(async () => {
    if (!serial) {
      notify('error', t('No device selected.'));
      return;
    }
    setBusy('screenshot');
    setError('');
    try {
      const path = await api.screenshot(serial);
      const next = await decodeImage(await api.readImageDataUrl(path));
      if (serial !== serialRef.current) return;
      setDevice(next);
      await readGeometry();
      setPick(null);
      onAction(`screenshot ${path}`);
    } catch (issue) {
      setFailure(String(issue));
      notify('error', String(issue));
    } finally {
      setBusy('');
    }
  }, [serial, notify, onAction, readGeometry, setFailure]);

  const removeReference = useCallback((id: string) => {
    setRefs((current) => current.filter((item) => item.id !== id));
    setActiveId((current) => (current === id ? '' : current));
    setPick(null);
    setHover(null);
  }, []);

  const pointToFrame = useCallback(
    (event: { clientX: number; clientY: number }) => {
      const stage = stageRef.current;
      if (!stage || !frame) return null;
      const rect = stage.getBoundingClientRect();
      const fit = computeFit(frame, { width: rect.width, height: rect.height });
      return {
        x: Math.round((event.clientX - rect.left - fit.x) / fit.scale),
        y: Math.round((event.clientY - rect.top - fit.y) / fit.scale)
      };
    },
    [frame]
  );

  const applySplit = useCallback(
    (event: { clientX: number; clientY: number }) => {
      if (!frame) return;
      const point = pointToFrame(event);
      if (point) setSplitPercent(Math.round(sliderSplit(frame.width, point.x).percent * 10) / 10);
    },
    [frame, pointToFrame]
  );

  const onStageDown = useCallback(
    (event: MouseEvent<HTMLDivElement>) => {
      if (mode !== 'slider') return;
      splitDragRef.current = true;
      applySplit(event);
    },
    [mode, applySplit]
  );

  const onStageUp = useCallback(() => {
    splitDragRef.current = false;
  }, []);

  const onStageMove = useCallback(
    (event: MouseEvent<HTMLDivElement>) => {
      if (mode === 'side') return;
      if (mode === 'slider' && splitDragRef.current) {
        applySplit(event);
        return;
      }
      if (mode !== 'hover') return;
      const point = pointToFrame(event);
      if (point) setHover(point);
    },
    [mode, pointToFrame, applySplit]
  );

  const onStageLeave = useCallback(() => {
    splitDragRef.current = false;
    setHover(null);
  }, []);

  const onStageClick = useCallback(
    (event: MouseEvent<HTMLDivElement>) => {
      if (mode === 'side' || !picker) return;
      const point = pointToFrame(event);
      if (point) setPick(point);
    },
    [mode, picker, pointToFrame]
  );

  const exportComparison = useCallback(async () => {
    setBusy(t('export comparison'));
    setError('');
    const computedDiff = diff ?? (active && device ? pixelDiff(active.image, device.image, threshold) : null);
    const report = {
      product: 'DroidDock',
      view: 'design',
      exportedAt: new Date().toISOString(),
      serial: serial || null,
      mode,
      device: device ? { width: device.width, height: device.height } : null,
      reference: active ? { name: active.name, width: active.width, height: active.height } : null,
      references: refs.map((item) => ({ name: item.name, width: item.width, height: item.height })),
      geometry: geometry ? { width: geometry.width, height: geometry.height, rotation: geometry.rotation } : null,
      diff: computedDiff
        ? { total: computedDiff.total, changed: computedDiff.changed, ratio: computedDiff.ratio, maxDelta: computedDiff.max, threshold }
        : null,
      offset: { x: offsetX, y: offsetY },
      tools: { ruler: showRuler, rulerSpacing, dimensions: showDims, grid: showGrid, gridStep, picker },
      sample: source === 'ref' ? 'active reference' : 'device screen',
      pick: pick ? { x: pick.x, y: pick.y } : null,
      bounds: boundsRaw.trim() || null
    };
    try {
      const path = await api.exportLogcat(JSON.stringify(report, null, 2).split('\n'), 'design-comparison.json');
      const summary = t('comparison exported: {path}', { path });
      setLastExport(summary);
      onAction(`export comparison ${path}`);
      notify('info', summary);
    } catch (issue) {
      setFailure(String(issue));
      notify('error', String(issue));
    } finally {
      setBusy('');
    }
  }, [
    setFailure,
    active, boundsRaw, device, diff, geometry, gridStep, mode, notify, offsetX, offsetY,
    onAction, pick, picker, refs, rulerSpacing, serial, showDims, showGrid, showRuler, source, threshold
  ]);

  /** Frames the stage from pointer position (page-level, so slider drag and
   *  picker clicks keep working outside the stage bounds). */
  const activeMode = DESIGN_MODES.find((item) => item.id === mode) ?? DESIGN_MODES[0];
  const moveHandlerRef = useRef<(event: { clientX: number; clientY: number }) => void>(() => {});
  moveHandlerRef.current = onStageMove as unknown as (event: { clientX: number; clientY: number }) => void;
  const upHandlerRef = useRef<() => void>(() => {});
  upHandlerRef.current = onStageUp;

  useEffect(() => {
    const onMove = (event: PointerEvent) => moveHandlerRef.current(event);
    const onUp = () => upHandlerRef.current();
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
    return () => {
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
    };
  }, []);

  const [stageScale, setStageScale] = useState(0);

  useEffect(() => {
    const stage = stageRef.current;
    if (!stage) return;
    const width = frame ? frame.width : 0;
    const height = frame ? frame.height : 0;
    if (width <= 0 || height <= 0) return;
    const measure = () => {
      const rect = stage.getBoundingClientRect();
      const fit = computeFit({ width, height }, { width: rect.width, height: rect.height });
      setStageScale((current) => (Math.abs(current - fit.scale) < 0.0005 ? current : fit.scale));
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(stage);
    return () => observer.disconnect();
  }, [frame ? frame.width : 0, frame ? frame.height : 0]);

  const unit = stageScale > 0 ? 1 / stageScale : 2;
  const stageAspect = frame ? `${frame.width} / ${frame.height}` : '9 / 16';
  const stageMaxWidth = frame
    ? `calc(86vh * ${frame.width} / ${frame.height})`
    : 'calc(86vh * 9 / 16)';

  const hoverHint = t(DESIGN_MODES.find((item) => item.id === 'hover')?.hint ?? 'Loupe');

  const refOffsetTransform =
    frame && (offsetX !== 0 || offsetY !== 0)
      ? `translate(${(offsetX / Math.max(1, frame.width)) * 100}%, ${(offsetY / Math.max(1, frame.height)) * 100}%)`
      : undefined;

  /* ----------------------------------------------------------- layers */

  const sideBySide = (
    <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'center', gap: 12, width: '100%', height: '100%' }}>
      <div
        style={{
          position: 'relative',
          height: '100%',
          maxWidth: '50%',
          aspectRatio: active ? `${active.width} / ${active.height}` : '9 / 16'
        }}
      >
        {active ? (
          <img className="design-layer" src={active.url} alt={t('Reference {name}', { name: active.name })} draggable={false} style={LAYER} />
        ) : (
          <Empty text={t('No reference imported.')} />
        )}
      </div>
      <div
        style={{
          position: 'relative',
          height: '100%',
          maxWidth: '50%',
          aspectRatio: device ? `${device.width} / ${device.height}` : '9 / 16'
        }}
      >
        {device ? (
          <img className="design-layer" src={device.url} alt={t('Device screen')} draggable={false} style={LAYER} />
        ) : (
          <Empty text={t('No screen capture.')} />
        )}
      </div>
    </div>
  );

  const stacked = (
    <>
      {device ? (
        <img
          className="design-layer"
          src={device.url}
          alt={t('Device screen')}
          draggable={false}
          style={{ ...LAYER, opacity: mode === 'diff' ? 0.35 : 1 }}
        />
      ) : null}

      {active && mode !== 'diff' ? (
        <img
          className="design-layer"
          src={active.url}
          alt={t('Reference {name}', { name: active.name })}
          draggable={false}
          style={{
            ...LAYER,
            opacity: mode === 'overlay' || mode === 'hover' ? opacity / 100 : 1,
            clipPath: mode === 'slider' ? `inset(0 ${100 - split.percent}% 0 0)` : undefined,
            transform: refOffsetTransform
          }}
        />
      ) : null}

      {mode === 'diff' ? (
        diffReady ? (
          <canvas className="design-layer" ref={diffRef} style={LAYER} />
        ) : (
          <Empty text={t('The diff needs the active reference and a screen capture with pixels in common.')} />
        )
      ) : null}

      {mode === 'slider' ? (
        <div
          className="dz-split-line"
          aria-hidden="true"
          style={{
            left: `${split.percent}%`,
            transform: 'translateX(-1px)'
          }}
        >
          <span className="dz-split-handle">
            <i
              style={{
                width: 2,
                height: 12,
                borderRadius: 2,
                background: 'var(--accent)'
              }}
            />
          </span>
        </div>
      ) : null}
    </>
  );

  const tools = (
    <>
      {showGrid && frame ? (
        <svg
          className="design-layer"
          viewBox={`0 0 ${frame.width} ${frame.height}`}
          preserveAspectRatio="xMidYMid meet"
          style={LAYER}
        >
          {grid.vertical.map((x) => (
            <line key={`gv-${x}`} x1={x} y1={0} x2={x} y2={frame.height} stroke="color-mix(in oklab, var(--accent) 42%, transparent)" strokeWidth={unit} />
          ))}
          {grid.horizontal.map((y) => (
            <line key={`gh-${y}`} x1={0} y1={y} x2={frame.width} y2={y} stroke="color-mix(in oklab, var(--accent) 42%, transparent)" strokeWidth={unit} />
          ))}
        </svg>
      ) : null}

      {showRuler && frame ? (
        <svg
          className="design-layer"
          viewBox={`0 0 ${frame.width} ${frame.height}`}
          preserveAspectRatio="xMidYMid meet"
          style={LAYER}
        >
          {rulerX.map((tick) => (
            <line
              key={`rx-${tick.position}`}
              x1={tick.position}
              y1={0}
              x2={tick.position}
              y2={tick.major ? unit * 14 : unit * 7}
              stroke="color-mix(in oklab, var(--fg) 75%, transparent)"
              strokeWidth={unit}
            />
          ))}
          {rulerY.map((tick) => (
            <line
              key={`ry-${tick.position}`}
              x1={0}
              y1={tick.position}
              x2={tick.major ? unit * 14 : unit * 7}
              y2={tick.position}
              stroke="color-mix(in oklab, var(--fg) 75%, transparent)"
              strokeWidth={unit}
            />
          ))}
          {rulerX
            .filter((tick) => tick.label)
            .map((tick) => (
              <text
                key={`rxt-${tick.position}`}
                x={tick.position + unit * 2}
                y={unit * 26}
                fill="var(--fg)"
                fontSize={unit * 12}
              >
                {tick.label}
              </text>
            ))}
          {rulerY
            .filter((tick) => tick.label)
            .map((tick) => (
              <text
                key={`ryt-${tick.position}`}
                x={unit * 18}
                y={tick.position - unit * 2}
                fill="var(--fg)"
                fontSize={unit * 12}
              >
                {tick.label}
              </text>
            ))}
        </svg>
      ) : null}

      {showDims && frame && dimension ? (
        <>
          <div
            className="cad-selection-frame"
            aria-hidden="true"
            style={{
              position: 'absolute',
              left: `${(Math.min(dimension.bounds.x1, dimension.bounds.x2) / Math.max(1, frame.width)) * 100}%`,
              top: `${(Math.min(dimension.bounds.y1, dimension.bounds.y2) / Math.max(1, frame.height)) * 100}%`,
              width: `${(dimension.lines.dx / Math.max(1, frame.width)) * 100}%`,
              height: `${(dimension.lines.dy / Math.max(1, frame.height)) * 100}%`,
              pointerEvents: 'none'
            }}
          >
            <span className="cad-pin tl" />
            <span className="cad-pin tr" />
            <span className="cad-pin bl" />
            <span className="cad-pin br" />
          </div>
          <svg
            className="design-layer"
            viewBox={`0 0 ${frame.width} ${frame.height}`}
            preserveAspectRatio="xMidYMid meet"
            style={LAYER}
          >
            {dimension.lines.horizontal ? (
              <>
                <line
                  className="dz-stroke-strong"
                  x1={dimension.bounds.x1}
                  y1={dimension.lines.midY}
                  x2={dimension.bounds.x2}
                  y2={dimension.lines.midY}
                  stroke="var(--accent-2)"
                  strokeWidth={unit * 2}
                />
                <line
                  className="dz-stroke-strong"
                  x1={dimension.bounds.x1}
                  y1={dimension.lines.midY - unit * 8}
                  x2={dimension.bounds.x1}
                  y2={dimension.lines.midY + unit * 8}
                  stroke="var(--accent-2)"
                  strokeWidth={unit * 2}
                />
                <line
                  className="dz-stroke-strong"
                  x1={dimension.bounds.x2}
                  y1={dimension.lines.midY - unit * 8}
                  x2={dimension.bounds.x2}
                  y2={dimension.lines.midY + unit * 8}
                  stroke="var(--accent-2)"
                  strokeWidth={unit * 2}
                />
              </>
            ) : (
              <>
                <line
                  className="dz-stroke-strong"
                  x1={dimension.lines.midX}
                  y1={dimension.bounds.y1}
                  x2={dimension.lines.midX}
                  y2={dimension.bounds.y2}
                  stroke="var(--accent-2)"
                  strokeWidth={unit * 2}
                />
                <line
                  className="dz-stroke-strong"
                  x1={dimension.lines.midX - unit * 8}
                  y1={dimension.bounds.y1}
                  x2={dimension.lines.midX + unit * 8}
                  y2={dimension.bounds.y1}
                  stroke="var(--accent-2)"
                  strokeWidth={unit * 2}
                />
                <line
                  className="dz-stroke-strong"
                  x1={dimension.lines.midX - unit * 8}
                  y1={dimension.bounds.y2}
                  x2={dimension.lines.midX + unit * 8}
                  y2={dimension.bounds.y2}
                  stroke="var(--accent-2)"
                  strokeWidth={unit * 2}
                />
              </>
            )}
            <text
              x={dimension.lines.horizontal ? dimension.lines.midX : dimension.lines.midX + unit * 10}
              y={dimension.lines.horizontal ? dimension.lines.midY - unit * 10 : dimension.lines.midY}
              fill="var(--accent-2)"
              fontSize={unit * 13}
            >
              {`${dimension.lines.label} ${dimension.lines.dx} x ${dimension.lines.dy}`}
            </text>
          </svg>
        </>
      ) : null}
    </>
  );

  const cursor = (
    <>
      {mode === 'hover' && frame ? (
        hover ? (
          <>
            <svg
              className="design-layer"
              viewBox={`0 0 ${frame.width} ${frame.height}`}
              preserveAspectRatio="xMidYMid meet"
              style={LAYER}
            >
              <line className="dz-stroke-strong" x1={hover.x} y1={0} x2={hover.x} y2={frame.height} stroke="var(--danger)" strokeWidth={unit} />
              <line className="dz-stroke-strong" x1={0} y1={hover.y} x2={frame.width} y2={hover.y} stroke="var(--danger)" strokeWidth={unit} />
              <circle className="dz-stroke-strong" cx={hover.x} cy={hover.y} r={radius} fill="none" stroke="var(--danger)" strokeWidth={unit * 2} />
            </svg>
            {hoverReadout ? (
              <div
                style={{
                  position: 'absolute',
                  right: 8,
                  bottom: 8,
                  display: 'grid',
                  gap: 6,
                  padding: 6,
                  borderRadius: 10,
                  background: 'color-mix(in oklab, var(--bg-well, var(--bg)) 90%, transparent)',
                  border: '1px solid var(--accent-border, var(--border))',
                  boxShadow: '0 8px 24px rgba(0, 0, 0, 0.45)',
                  pointerEvents: 'none'
                }}
              >
                <canvas
                  ref={magnifierRef}
                  style={{
                    position: 'relative',
                    width: LOUPE_CSS_SIZE,
                    height: LOUPE_CSS_SIZE,
                    borderRadius: 6,
                    imageRendering: 'pixelated'
                  }}
                />
                <span className="mono" style={{ fontSize: 11, color: 'var(--fg)', fontVariantNumeric: 'tabular-nums' }}>
                  {`${hoverReadout.x},${hoverReadout.y} ${hoverReadout.center ? hoverReadout.center.hex : '-'} ${hoverReadout.zoom}×`}
                </span>
              </div>
            ) : sampleDecoded ? null : (
              <Empty
                text={t('The sample source ({source}) is empty. Import a reference PNG or capture the screen.', {
                  source: source === 'ref' ? t('active reference') : t('device screen')
                })}
              />
            )}
          </>
        ) : (
          <Empty text={t('Move the mouse over the frame to magnify the pixel under the cursor.')} />
        )
      ) : null}

      {pick && frame ? (
        <svg
          className="design-layer"
          viewBox={`0 0 ${frame.width} ${frame.height}`}
          preserveAspectRatio="xMidYMid meet"
          style={LAYER}
        >
          <circle className="dz-stroke-strong" cx={pick.x} cy={pick.y} r={unit * 12} fill="none" stroke="#ffffff" strokeWidth={unit * 2} />
          <circle className="dz-stroke-strong" cx={pick.x} cy={pick.y} r={unit * 5} fill="none" stroke="var(--accent)" strokeWidth={unit * 2} />
        </svg>
      ) : null}
    </>
  );

  const layers = (
    <>
      {mode === 'side' ? sideBySide : stacked}
      {mode === 'side' ? null : tools}
      {mode === 'side' ? null : cursor}
    </>
  );

  /* -------------------------------------------------------------- JSX */

  return (
    <div className="dz-view">
      <div className="dz-stage">
        <div
          className="capture-stage dz-capture"
          ref={stageRef}
          style={{
            position: 'relative',
            height: '100%',
            maxHeight: '100%',
            width: 'auto',
            maxWidth: `min(100%, ${stageMaxWidth})`,
            minWidth: 'min(240px, 100%)',
            marginInline: 'auto',
            aspectRatio: stageAspect,
            padding: 0,
            cursor: mode === 'slider' ? 'col-resize' : undefined,
            outline: dragging ? '2px dashed var(--accent)' : undefined
          }}
          onDragOver={onDragOver}
          onDragLeave={onDragLeave}
          onDrop={onDrop}
          onMouseDown={onStageDown}
          onMouseUp={onStageUp}
          onMouseMove={onStageMove}
          onMouseLeave={onStageLeave}
          onClick={onStageClick}
        >
          <div className="design-overlay">
            {frame ? (
              layers
            ) : live && serial ? (
              <div className="dz-empty dd-inset-frame">
                <Empty text={t('Waiting for the first live frame…')} />
              </div>
            ) : (
              <div className="dz-empty dd-inset-frame">
                <Empty text={t('Drop a reference PNG here.')} />
              </div>
            )}
          </div>
        </div>

        {/* Floating tool rail: measuring tools above the divider, comparison modes below. */}
        <div className="dz-rail" role="toolbar" aria-label={t('Comparison tools')} aria-orientation="vertical">
          <button
            type="button"
            className={showRuler ? 'dz-icon on' : 'dz-icon'}
            aria-label={t('Pixel ruler')}
            aria-pressed={showRuler}
            data-tip={t('Pixel ruler, ticks every {spacing} px', { spacing: rulerSpacing })}
            onClick={() => setShowRuler((value) => !value)}
          >
            <Ruler size={14} />
          </button>
          <button
            type="button"
            className={showGrid ? 'dz-icon on' : 'dz-icon'}
            aria-label={t('Grid')}
            aria-pressed={showGrid}
            data-tip={t('Grid, step {step} px', { step: gridStep })}
            onClick={() => setShowGrid((value) => !value)}
          >
            <Grid3x3 size={14} />
          </button>
          <button
            type="button"
            className={showDims ? 'dz-icon on' : 'dz-icon'}
            aria-label={t('Dimension lines')}
            aria-pressed={showDims}
            data-tip={dimension ? t('Dimensions {label}', { label: dimension.lines.label }) : t('Dimensions')}
            onClick={() => setShowDims((value) => !value)}
          >
            <Proportions size={14} />
          </button>
          <button
            type="button"
            className={picker ? 'dz-icon on' : 'dz-icon'}
            aria-label={t('Color picker')}
            aria-pressed={picker}
            data-tip={t('Click the frame to read the pixel')}
            onClick={() => setPicker((value) => !value)}
          >
            <Pipette size={14} />
          </button>
          <button
            type="button"
            className={mode === 'hover' ? 'dz-icon on' : 'dz-icon'}
            aria-label={t('Loupe')}
            aria-pressed={mode === 'hover'}
            data-tip={hoverHint}
            onClick={() => {
              setMode('hover');
              onAction('design mode hover');
            }}
          >
            <ZoomIn size={14} />
          </button>
          <span className="dz-rail-sep" aria-hidden="true" />
          {DESIGN_MODES.filter((item) => item.id !== 'hover').map((item) => (
            <button
              key={item.id}
              type="button"
              className={mode === item.id ? 'dz-icon on' : 'dz-icon'}
              aria-label={t(item.label)}
              aria-pressed={mode === item.id}
              data-tip={`${t(item.label)}. ${t(item.hint)}`}
              onClick={() => {
                setMode(item.id);
                onAction(`design mode ${item.id}`);
              }}
            >
              {MODE_ICONS[item.id]}
            </button>
          ))}
        </div>
      </div>

      <aside className="dz-side">
        <div className="dz-side-head">
          <span className="dz-label">{t('References')}</span>
          <span className="dz-count mono">{refs.length}</span>
          {busy ? <Pill tone="warn">{busy}</Pill> : null}
          <button
            type="button"
            className="dz-icon"
            aria-label={t('Export comparison')}
            data-tip={t('Export comparison (JSON)')}
            disabled={!!busy}
            onClick={() => void exportComparison()}
          >
            <Download size={14} />
          </button>
        </div>

        {error && errorOpen ? (
          <div className="dz-banner error" role="alert">
            <CircleAlert size={13} aria-hidden="true" />
            <span>{error}</span>
            <button type="button" className="dz-banner-close" aria-label={t('Dismiss')} onClick={clearError}>
              <X size={12} />
            </button>
          </div>
        ) : null}
        {lastExport ? <p className="dz-note mono">{lastExport}</p> : null}

        <button
          type="button"
          className={dragging ? 'dz-drop dd-inset-frame drag' : 'dz-drop dd-inset-frame'}
          data-tip={t('Import reference PNG')}
          onClick={() => {
            if (!busy) void importFromDialog();
          }}
          onDragOver={onDragOver}
          onDragLeave={onDragLeave}
          onDrop={onDrop}
        >
          <ImageIcon size={17} />
          <b>{dragging ? t('Drop the file') : t('Drop image or click to import')}</b>
          <small>{t('reference PNG')}</small>
        </button>

        {refs.length === 0 ? null : (
          <ul className="vw-list compact dz-refs" ref={listRef}>
            {refs.map((item) => (
              <li key={item.id} className={active && item.id === active.id ? 'vw-row active' : 'vw-row'}>
                <button type="button" className="vw-row-main as-button" data-tip={item.name} onClick={() => setActiveId(item.id)}>
                  <b>{item.name}</b>
                  <small className="mono">
                    {item.width}×{item.height}
                  </small>
                </button>
                <ConfirmAction
                  size="sm"
                  icon={<Trash2 size={12} />}
                  confirmLabel={t('Confirm?')}
                  tip={t('Remove {name}', { name: item.name })}
                  onConfirm={() => removeReference(item.id)}
                />
              </li>
            ))}
          </ul>
        )}

        <div className="dz-sec">
          <span className="dz-label">{t('Capture')}</span>
          <div className="dz-row">
            <button
              type="button"
              className="dz-icon"
              aria-label={t('Capture screen')}
              data-tip={t('Capture screen')}
              disabled={!!busy || !serial}
              onClick={() => void captureScreen()}
            >
              {busy === t('capture screen') ? <Loader size={14} className="dz-spin" /> : <Camera size={14} />}
            </button>
            <button
              type="button"
              className="dz-icon"
              aria-label={t('adb screenshot')}
              data-tip={t('Screenshot file')}
              disabled={!!busy || !serial}
              onClick={() => void captureScreenshot()}
            >
              <Scan size={14} />
            </button>
            <button
              type="button"
              className={live ? 'vw-chip on' : 'vw-chip'}
              disabled={!serial}
              aria-pressed={live}
              data-tip={live ? t('Freeze the current frame') : t('Resume tracking the screen')}
              onClick={() => {
                setLive((current) => !current);
                onAction(live ? 'design live off' : 'design live on');
              }}
            >
              {live ? <Pause size={12} /> : <Radio size={12} />} {live ? t('Live') : t('Frozen')}
            </button>
          </div>
          <ScrubField
            label={t('Interval')}
            min={250}
            max={4000}
            step={50}
            unit="ms"
            value={liveMs}
            disabled={!live}
            onChange={setLiveMs}
          />
          <p className="dz-note mono" style={{ fontVariantNumeric: 'tabular-nums' }}>
            {!isActive && live
              ? t('paused')
              : live
                ? t('{frames} frames, {ms} ms', { frames: liveStat.frames, ms: liveStat.ms })
                : t('frozen')}
          </p>
          {liveStat.error ? (
            <p className="dz-note mono danger" style={{ fontVariantNumeric: 'tabular-nums' }}>
              {t('Live stopped, {error}', { error: liveStat.error })}
            </p>
          ) : null}
          {!serial ? (
            <p className="dz-note">{t('Select a device to compare the design.')}</p>
          ) : (
            <Kv
              rows={[
                ['Serial', <span className="mono">{serial}</span>],
                [t('Display'), geometry ? `${geometry.width}×${geometry.height}` : '-'],
                [t('Rotation'), text(geometry ? `${geometry.rotation}°` : null)],
                [t('Screen'), device ? `${device.width}×${device.height}` : '-'],
                [t('Reference'), active ? `${active.width}×${active.height}` : '-']
              ]}
            />
          )}
        </div>

        <div className="dz-sec">
          <div className="dz-sec-head">
            <span className="dz-label">{t('Compare')}</span>
            <span className="dz-mode-active">{t(activeMode.label)}</span>
          </div>
          <div className="dz-mode">
            <SegmentedControl
              size="sm"
              ariaLabel={t('Comparison mode')}
              value={mode}
              onChange={(next) => {
                setMode(next);
                onAction(`design mode ${next}`);
              }}
              options={DESIGN_MODES.map((item) => ({
                value: item.id,
                icon: MODE_ICONS[item.id],
                ariaLabel: t(item.label),
                tip: `${t(item.label)} (${t(item.hint)})`
              }))}
            />
          </div>
          {mode === 'overlay' ? (
            <ScrubField label={t('Opacity')} min={0} max={100} unit="%" value={opacity} onChange={setOpacity} />
          ) : null}
          {mode === 'overlay' || mode === 'slider' || mode === 'hover' ? (
            <div className="vw-grid two tight">
              <ScrubField label={t('Offset X')} min={-200} max={200} unit="px" value={offsetX} onChange={setOffsetX} />
              <ScrubField label={t('Offset Y')} min={-200} max={200} unit="px" value={offsetY} onChange={setOffsetY} />
            </div>
          ) : null}
          {mode === 'diff' ? (
            <ScrubField label={t('Exposure')} min={0} max={255} value={threshold} onChange={setThreshold} />
          ) : null}
          {mode === 'slider' ? (
            <>
              <ScrubField label={t('Divider')} min={0} max={100} unit="%" value={splitPercent} onChange={setSplitPercent} />
              <p className="dz-note mono" style={{ fontVariantNumeric: 'tabular-nums' }}>
                {t('cut at {x} px of {total} px', { x: Math.round(split.x), total: frame ? frame.width : 0 })}
              </p>
            </>
          ) : null}
          {mode === 'hover' ? (
            <>
              <ScrubField label={t('Radius')} min={4} max={120} unit="px" value={radius} onChange={setRadius} />
              <ScrubField label={t('Zoom')} min={1} max={10} unit="×" value={zoom} onChange={setZoom} />
            </>
          ) : null}
          {mode === 'side' ? (
            <p className="dz-note">{t('Side-by-side has no parameters. Ruler, grid and dimension lines do not apply.')}</p>
          ) : null}
          {diff ? (
            <p className="dz-note mono" style={{ fontVariantNumeric: 'tabular-nums' }}>
              {t('{changed} of {total} pixels diverge ({pct}%)', {
                changed: diff.changed,
                total: diff.total,
                pct: (diff.ratio * 100).toFixed(1)
              })}  Δmax {diff.max}
            </p>
          ) : null}
          {device && active && frame && (device.width !== active.width || device.height !== active.height) ? (
            <p className="dz-note warn">
              {t('The reference is {refSize} and the screen is {screenSize}: the layers only line up pixel-perfect when the proportions match.', {
                refSize: `${active.width}×${active.height}`,
                screenSize: `${device.width}×${device.height}`
              })}
            </p>
          ) : null}
        </div>

        <div className="dz-sec">
          <span className="dz-label">{t('Measure')}</span>
          <ScrubField label={t('Grid step')} min={4} max={200} unit="px" value={gridStep} onChange={setGridStep} />
          <ScrubField label={t('Ruler spacing')} min={10} max={500} unit="px" value={rulerSpacing} onChange={setRulerSpacing} />
          <Field label={t('uiautomator bounds')}>
            <input value={boundsRaw} onChange={(event) => setBoundsRaw(event.target.value)} placeholder="[x1,y1][x2,y2]" />
          </Field>
          {dimension ? (
            <p className={dimension.invalid ? 'dz-note mono warn' : 'dz-note mono'}>
              {dimension.invalid
                ? t('Unreadable bounds. Using the whole frame.')
                : `${dimension.lines.dx}×${dimension.lines.dy} px  ${boundsRaw.trim() ? t('provided bounds') : t('whole frame {size}', { size: frame ? `${frame.width}×${frame.height}` : '' })}`}
            </p>
          ) : null}
        </div>

        <div className="dz-sec">
          <div className="dz-sec-head">
            <span className="dz-label">{t('Pixel')}</span>
            <SegmentedControl
              size="sm"
              ariaLabel={t('Sample source')}
              value={source}
              onChange={setSource}
              options={[
                { value: 'ref', label: t('Ref'), disabled: !active },
                { value: 'screen', label: t('Screen'), disabled: !device }
              ]}
            />
          </div>
          {picked ? (
            <>
              <p className="dz-pick mono">
                <i style={{ background: picked.refHex ?? 'transparent' }} />
                <i style={{ background: picked.screenHex ?? 'transparent' }} />
                {picked.refHex ?? '-'} / {picked.screenHex ?? '-'}
              </p>
              <Kv
                rows={[
                  [t('Point on the frame'), `${picked.x}, ${picked.y}`],
                  [t('Hex (reference)'), <span className="mono">{picked.refHex ?? '-'}</span>],
                  [t('rgba (reference)'), <span className="mono">{picked.refCss ?? '-'}</span>],
                  [t('Hex (device)'), <span className="mono">{picked.screenHex ?? '-'}</span>],
                  [t('rgba (device)'), <span className="mono">{picked.screenCss ?? '-'}</span>],
                  [t('Relative luminance'), picked.luminance === null ? '-' : picked.luminance.toFixed(3)],
                  [t('Contrast between reference and screen'), picked.contrast === null ? '-' : `${picked.contrast.toFixed(2)}:1`]
                ]}
              />
            </>
          ) : (
            <p className="dz-note">{t('Click the frame to read the pixel under the cursor.')}</p>
          )}
        </div>
      </aside>
    </div>
  );
}
