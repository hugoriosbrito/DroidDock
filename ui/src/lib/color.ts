/* Colour + bitmap primitives shared by the accessibility auditor and the
   design comparison modes. Kept dependency-free and pure so the same code
   runs in the browser and under `node --test`. */

export type RGB = { r: number; g: number; b: number };
export type RGBA = RGB & { a: number };
/** Structural twin of the browser ImageData, so tests can build fixtures. */
export type ImageDataLike = { width: number; height: number; data: Uint8ClampedArray | number[] };
export type Bounds = { x1: number; y1: number; x2: number; y2: number; width: number; height: number; cx: number; cy: number };

const HEX = /^#?([0-9a-f]{3}|[0-9a-f]{6})$/i;

export function hexToRgb(hex: string): RGB | null {
  const match = HEX.exec(hex.trim());
  if (!match) return null;
  let body = match[1];
  if (body.length === 3) body = body.split('').map((c) => c + c).join('');
  return {
    r: parseInt(body.slice(0, 2), 16),
    g: parseInt(body.slice(2, 4), 16),
    b: parseInt(body.slice(4, 6), 16)
  };
}

export function rgbToHex({ r, g, b }: RGB): string {
  const part = (value: number) => Math.max(0, Math.min(255, Math.round(value))).toString(16).padStart(2, '0');
  return `#${part(r)}${part(g)}${part(b)}`;
}

export function rgbaToCss({ r, g, b, a }: RGBA): string {
  const alpha = a >= 1 ? '' : ` / ${Math.round((a / 255) * 100)}%`;
  return `rgb(${Math.round(r)} ${Math.round(g)} ${Math.round(b)}${alpha})`;
}

/** WCAG 2.x relative luminance. */
export function relativeLuminance({ r, g, b }: RGB): number {
  const channel = (raw: number) => {
    const value = raw / 255;
    return value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b);
}

/** WCAG 2.x contrast ratio, always >= 1 and <= 21. */
export function contrastRatio(a: RGB, b: RGB): number {
  const la = relativeLuminance(a);
  const lb = relativeLuminance(b);
  const light = Math.max(la, lb);
  const dark = Math.min(la, lb);
  return (light + 0.05) / (dark + 0.05);
}

/** Thresholds from WCAG 2.0 SC 1.4.3 (AA) and 1.4.6 (AAA). `large` text is
    >= 18.66px bold or >= 24px regular. */
export function meetsContrast(ratio: number, level: 'A' | 'AA' | 'AAA', large = false): boolean {
  if (level === 'A') return true;
  if (level === 'AA') return ratio >= (large ? 3 : 4.5);
  return ratio >= (large ? 4.5 : 7);
}

export function pixelAt(img: ImageDataLike, x: number, y: number): RGBA {
  const cx = Math.max(0, Math.min(img.width - 1, Math.round(x)));
  const cy = Math.max(0, Math.min(img.height - 1, Math.round(y)));
  const offset = (cy * img.width + cx) * 4;
  return {
    r: img.data[offset] ?? 0,
    g: img.data[offset + 1] ?? 0,
    b: img.data[offset + 2] ?? 0,
    a: img.data[offset + 3] ?? 255
  };
}

/** Mean colour of an inclusive rectangle, ignoring fully transparent pixels. */
export function averageRect(img: ImageDataLike, x0: number, y0: number, x1: number, y1: number): RGBA {
  const left = Math.max(0, Math.min(x0, x1));
  const right = Math.min(img.width - 1, Math.max(x0, x1));
  const top = Math.max(0, Math.min(y0, y1));
  const bottom = Math.min(img.height - 1, Math.max(y0, y1));
  let r = 0; let g = 0; let b = 0; let a = 0; let count = 0;
  for (let y = top; y <= bottom; y += 1) {
    for (let x = left; x <= right; x += 1) {
      const px = pixelAt(img, x, y);
      if (px.a === 0) continue;
      r += px.r; g += px.g; b += px.b; a += px.a; count += 1;
    }
  }
  if (count === 0) return { r: 0, g: 0, b: 0, a: 0 };
  return { r: r / count, g: g / count, b: b / count, a: a / count };
}

/** Buckets a colour so neighbouring pixels collapse into one cluster key. */
export function quantize({ r, g, b }: RGBA, step = 24): string {
  const bucket = (value: number) => Math.round(value / step) * step;
  return `${bucket(r)},${bucket(g)},${bucket(b)}`;
}

/** The `max` most frequent colours inside a rectangle, most frequent first. */
export function dominantColors(
  img: ImageDataLike, x0: number, y0: number, x1: number, y1: number, max = 6
): { color: RGBA; count: number }[] {
  const left = Math.max(0, Math.min(x0, x1));
  const right = Math.min(img.width - 1, Math.max(x0, x1));
  const top = Math.max(0, Math.min(y0, y1));
  const bottom = Math.min(img.height - 1, Math.max(y0, y1));
  const buckets = new Map<string, { color: RGBA; count: number }>();
  for (let y = top; y <= bottom; y += 1) {
    for (let x = left; x <= right; x += 1) {
      const px = pixelAt(img, x, y);
      if (px.a === 0) continue;
      const key = quantize(px);
      const found = buckets.get(key);
      if (found) { found.count += 1; continue; }
      buckets.set(key, { color: px, count: 1 });
    }
  }
  return [...buckets.values()].sort((a, b) => b.count - a.count).slice(0, max);
}

/** Parses uiautomator's `[x1,y1][x2,y2]` attribute. */
export function parseBounds(raw: string): Bounds | null {
  const match = /\[(-?\d+),(-?\d+)\]\[(-?\d+),(-?\d+)\]/.exec(raw ?? '');
  if (!match) return null;
  const x1 = Number(match[1]); const y1 = Number(match[2]);
  const x2 = Number(match[3]); const y2 = Number(match[4]);
  const width = Math.abs(x2 - x1);
  const height = Math.abs(y2 - y1);
  return { x1, y1, x2, y2, width, height, cx: Math.round((x1 + x2) / 2), cy: Math.round((y1 + y2) / 2) };
}

/** Simple perceptual distance, used to decide whether two pixels differ. */
export function colorDistance(a: RGBA, b: RGBA): number {
  const dr = a.r - b.r; const dg = a.g - b.g; const db = a.b - b.b; const da = a.a - b.a;
  return Math.sqrt(dr * dr + dg * dg + db * db + da * da);
}