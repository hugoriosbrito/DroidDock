/* Reference-overlay maths for the Design tab: the five comparison modes plus the
   measuring tools. Every function is pure and never throws, so the view can call
   them on whatever it has and still render something. */

import { pixelAt, rgbToHex, rgbaToCss, type ImageDataLike } from './color.ts';

export type DesignMode = 'overlay' | 'diff' | 'side' | 'slider' | 'hover';

export const DESIGN_MODES: { id: DesignMode; label: string; hint: string }[] = [
  { id: 'overlay', label: 'Overlay', hint: 'Reference over the device, with opacity' },
  { id: 'diff', label: 'Diff', hint: 'Divergent pixels in red' },
  { id: 'side', label: 'Side-by-side', hint: 'Reference and device side by side' },
  { id: 'slider', label: 'Slider', hint: 'Draggable divider between the two' },
  { id: 'hover', label: 'Hover', hint: 'Loupe over the pixel under the cursor' }
];

export const DESIGN_MODE_COUNT = DESIGN_MODES.length;

export type Fit = { x: number; y: number; width: number; height: number; scale: number };

/** Letterboxed fit of `image` inside `frame`, preserving the aspect ratio. */
export function computeFit(
  image: { width: number; height: number },
  frame: { width: number; height: number }
): Fit {
  const iw = Math.max(1, image.width || 1);
  const ih = Math.max(1, image.height || 1);
  const fw = Math.max(1, frame.width || 1);
  const fh = Math.max(1, frame.height || 1);
  const scale = Math.min(fw / iw, fh / ih);
  const width = iw * scale;
  const height = ih * scale;
  return { x: (fw - width) / 2, y: (fh - height) / 2, width, height, scale };
}

/** Colour under a point; pixelAt clamps to the frame edges. */
export function colorAt(image: ImageDataLike, x: number, y: number): { hex: string; css: string } | null {
  if (image.width <= 0 || image.height <= 0) return null;
  const color = pixelAt(image, x, y);
  return { hex: rgbToHex(color), css: rgbaToCss(color) };
}

export type PixelDiff = {
  data: Uint8ClampedArray;
  width: number;
  height: number;
  total: number;
  changed: number;
  ratio: number;
  max: number;
  note: string;
};

/** Pixels that differ above `threshold` are painted red, the rest are dimmed. */
export function pixelDiff(a: ImageDataLike, b: ImageDataLike, threshold = 12): PixelDiff {
  const width = Math.min(a.width, b.width);
  const height = Math.min(a.height, b.height);
  const total = Math.max(0, width * height);
  const data = new Uint8ClampedArray(Math.max(1, total) * 4);
  let changed = 0;
  let max = 0;
  for (let y = 0; y < height; y += 1) {
    for (let x = 0; x < width; x += 1) {
      const left = pixelAt(a, x, y);
      const right = pixelAt(b, x, y);
      const offset = (y * width + x) * 4;
      const delta = Math.max(Math.abs(left.r - right.r), Math.abs(left.g - right.g), Math.abs(left.b - right.b));
      if (delta > max) max = delta;
      /* Strictly greater: threshold 0 must mean "any difference", otherwise
         identical pixels (delta 0) would count as divergent. */
      if (delta > threshold) {
        changed += 1;
        data[offset] = 255;
        data[offset + 1] = 0;
        data[offset + 2] = 0;
        data[offset + 3] = 255;
      } else {
        const grey = Math.round((left.r + left.g + left.b) / 3);
        data[offset] = grey;
        data[offset + 1] = grey;
        data[offset + 2] = grey;
        data[offset + 3] = 60;
      }
    }
  }
  const ratio = total > 0 ? changed / total : 0;
  return {
    data,
    width,
    height,
    total,
    changed,
    ratio,
    max,
    note: `${changed} of ${total} pixels diverge (${(ratio * 100).toFixed(1)}%)`
  };
}

export type DimensionLines = {
  length: number;
  label: string;
  horizontal: boolean;
  midX: number;
  midY: number;
  dx: number;
  dy: number;
};

export function dimensionLines(bounds: { x1: number; y1: number; x2: number; y2: number }): DimensionLines {
  const dx = Math.abs(bounds.x2 - bounds.x1);
  const dy = Math.abs(bounds.y2 - bounds.y1);
  const horizontal = dx >= dy;
  const length = horizontal ? dx : dy;
  return {
    length,
    label: `${Math.round(length)} px`,
    horizontal,
    midX: (bounds.x1 + bounds.x2) / 2,
    midY: (bounds.y1 + bounds.y2) / 2,
    dx,
    dy
  };
}

export type RulerTick = { position: number; label: string; major: boolean };

export function rulerTicks(length: number, spacing = 50, maxTicks = 400): RulerTick[] {
  const step = spacing > 0 ? spacing : 50;
  const ticks: RulerTick[] = [];
  for (let index = 0; index * step <= length + 0.001 && ticks.length < maxTicks; index += 1) {
    const position = index * step;
    const major = index % 5 === 0;
    ticks.push({ position, label: major ? `${Math.round(position)} px` : '', major });
  }
  return ticks;
}

export type GridLines = { vertical: number[]; horizontal: number[]; step: number };

export function gridLines(width: number, height: number, step = 20, maxLines = 400): GridLines {
  const size = step > 0 ? step : 20;
  const vertical: number[] = [];
  const horizontal: number[] = [];
  for (let x = size; x < width && vertical.length < maxLines; x += size) vertical.push(x);
  for (let y = size; y < height && horizontal.length < maxLines; y += size) horizontal.push(y);
  return { vertical, horizontal, step: size };
}

export function sliderSplit(width: number, position: number): { percent: number; x: number } {
  const safeWidth = Math.max(1, width || 1);
  const clamped = Math.max(0, Math.min(safeWidth, position));
  return { percent: (clamped / safeWidth) * 100, x: clamped };
}

export type Magnifier = {
  image: ImageDataLike;
  center: { hex: string; css: string } | null;
  x: number;
  y: number;
  zoom: number;
};

/** Nearest-neighbour magnification around (x, y); the centre pixel is reported. */
export function hoverMagnifier(image: ImageDataLike, x: number, y: number, radius = 40, zoom = 4): Magnifier {
  const r = Math.max(1, Math.floor(radius));
  const factor = Math.max(1, Math.floor(zoom));
  const width = r * 2;
  const height = r * 2;
  const data = new Uint8ClampedArray(width * factor * height * factor * 4);
  const sourceX = Math.round(x);
  const sourceY = Math.round(y);
  for (let ty = 0; ty < height * factor; ty += 1) {
    for (let tx = 0; tx < width * factor; tx += 1) {
      const sx = sourceX - r + Math.floor(tx / factor);
      const sy = sourceY - r + Math.floor(ty / factor);
      const pixel = pixelAt(image, sx, sy);
      const offset = (ty * width * factor + tx) * 4;
      data[offset] = pixel.r;
      data[offset + 1] = pixel.g;
      data[offset + 2] = pixel.b;
      data[offset + 3] = 255;
    }
  }
  return {
    image: { width: width * factor, height: height * factor, data },
    center: colorAt(image, sourceX, sourceY),
    x: sourceX,
    y: sourceY,
    zoom: factor
  };
}

export type MagnifierBlit = {
  sx: number;
  sy: number;
  sw: number;
  sh: number;
  dx: number;
  dy: number;
  dw: number;
  dh: number;
  reticleX: number;
  reticleY: number;
  reticleSize: number;
};

/** Computes clamped source/destination rectangles for zero-allocation GPU canvas magnification. */
export function magnifierBlitRects(
  imageWidth: number,
  imageHeight: number,
  x: number,
  y: number,
  radius = 40,
  zoom = 4,
  destSize = 156
): MagnifierBlit | null {
  if (imageWidth <= 0 || imageHeight <= 0 || destSize <= 0) return null;
  const r = Math.max(1, Math.floor(radius));
  const factor = Math.max(1, zoom);
  const patch = Math.max(4, Math.round((r * 2) / Math.max(0.5, factor / 4)));
  const sourceX = Math.max(0, Math.min(imageWidth - 1, Math.round(x)));
  const sourceY = Math.max(0, Math.min(imageHeight - 1, Math.round(y)));
  const sx0 = sourceX - Math.floor(patch / 2);
  const sy0 = sourceY - Math.floor(patch / 2);
  const sx = Math.max(0, sx0);
  const sy = Math.max(0, sy0);
  const ex = Math.min(imageWidth, sx0 + patch);
  const ey = Math.min(imageHeight, sy0 + patch);
  const sw = Math.max(0, ex - sx);
  const sh = Math.max(0, ey - sy);
  const scale = destSize / patch;
  return {
    sx,
    sy,
    sw,
    sh,
    dx: (sx - sx0) * scale,
    dy: (sy - sy0) * scale,
    dw: sw * scale,
    dh: sh * scale,
    reticleX: (sourceX - sx0) * scale,
    reticleY: (sourceY - sy0) * scale,
    reticleSize: Math.max(2, scale)
  };
}