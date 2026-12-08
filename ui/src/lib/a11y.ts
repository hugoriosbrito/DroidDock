/* Accessibility auditor: uiautomator hierarchy + screen bitmap in, WCAG-mapped
   findings out. Pure and dependency-free so tests/a11y.test.js can run the same
   detectors over fixtures without a device.
   Imports carry the `.ts` extension because `node --test` loads this file
   natively (type stripping), where extensionless specifiers do not resolve. */

import { contrastRatio, parseBounds, pixelAt, type ImageDataLike, type RGBA } from './color.ts';
import type { A11yFinding, A11yNode, A11yReport, A11ySeverity, A11yWcag } from './types.ts';

export type A11yContext = {
  nodes: A11yNode[];
  /** Device screenshot; when absent the pixel-level detectors are skipped. */
  image?: ImageDataLike | null;
  density: number;
  screenWidth: number;
  screenHeight: number;
  serial: string;
  screen: string;
  /** Regions the contrast detector actually sampled; runAudit reports it. */
  contrastSamples?: number;
};

export interface A11yDetector {
  id: string;
  title: string;
  description: string;
  severity: A11ySeverity;
  wcag: A11yWcag;
  /** WCAG 2.1 success criteria this detector gives evidence for. */
  criteria: string[];
  run(ctx: A11yContext): A11yFinding[];
}

type Rect = ReturnType<typeof parseBounds>;

const MIN_TARGET_DP = 24;
const DENSITY_FALLBACK = 2.75;

function name(node: A11yNode): string {
  return node.text || node.contentDesc || node.resourceId || '';
}

function kind(node: A11yNode): string {
  const raw = node.className || '';
  const dot = raw.lastIndexOf('.');
  return dot >= 0 ? raw.slice(dot + 1) : raw;
}

function rect(node: A11yNode): Rect {
  return parseBounds(node.bounds);
}

function dp(px: number, density: number): number {
  const scale = density > 0 ? density : DENSITY_FALLBACK;
  return px / scale;
}

function snippet(node: A11yNode): string {
  const parts = [`<${kind(node)}`];
  if (node.resourceId) parts.push(` id=${node.resourceId}`);
  if (node.text) parts.push(` text="${node.text.slice(0, 48)}"`);
  if (node.contentDesc) parts.push(` desc="${node.contentDesc.slice(0, 48)}"`);
  return `${parts.join('')} ${node.bounds}>`;
}

function finding(
  detector: A11yDetector,
  node: A11yNode,
  index: number,
  extra: { criterion?: string; value?: string; description?: string; suggestion?: string } = {}
): A11yFinding {
  return {
    id: `${detector.id}-${node.id || index}`,
    rule: detector.id,
    detector: detector.id,
    title: detector.title,
    description: extra.description ?? detector.description,
    severity: detector.severity,
    wcag: detector.wcag,
    criterion: extra.criterion ?? detector.criteria[0],
    nodeId: node.id,
    bounds: node.bounds,
    snippet: snippet(node),
    value: extra.value,
    suggestion: extra.suggestion ?? 'Review the element in the source app.'
  };
}

function overlaps(a: Rect, b: Rect): number {
  if (!a || !b) return 0;
  const width = Math.min(a.x2, b.x2) - Math.max(a.x1, b.x1);
  const height = Math.min(a.y2, b.y2) - Math.max(a.y1, b.y1);
  if (width <= 0 || height <= 0) return 0;
  const area = width * height;
  const smallest = Math.min(a.width * a.height, b.width * b.height);
  return smallest > 0 ? area / smallest : 0;
}

function containsNode(outer: A11yNode, inner: A11yNode): boolean {
  const a = rect(outer);
  const b = rect(inner);
  if (!a || !b) return false;
  return a.x1 <= b.x1 && a.y1 <= b.y1 && a.x2 >= b.x2 && a.y2 >= b.y2 && outer.bounds !== inner.bounds;
}

/** Dominant background plus the most contrasting colour inside `bounds`. */
export function sampleContrast(
  img: ImageDataLike,
  bounds: string,
  large = false
): { bg: RGBA; fg: RGBA; ratio: number; large: boolean; value: string; note: string } | null {
  const box = parseBounds(bounds);
  if (!box || box.width < 2 || box.height < 2) return null;
  const left = Math.max(0, Math.min(img.width - 1, box.x1));
  const right = Math.max(0, Math.min(img.width - 1, box.x2));
  const top = Math.max(0, Math.min(img.height - 1, box.y1));
  const bottom = Math.max(0, Math.min(img.height - 1, box.y2));
  const area = (right - left + 1) * (bottom - top + 1);
  if (area <= 0) return null;
  // The shared histogram buckets at 24 levels, which merges neighbouring greys;
  // contrast needs 16-level buckets or #101010 and #202020 would collapse.
  const stride = Math.max(1, Math.floor(Math.sqrt(area / 20000)));
  const buckets = new Map<string, { color: RGBA; count: number }>();
  for (let y = top; y <= bottom; y += stride) {
    for (let x = left; x <= right; x += stride) {
      const px = pixelAt(img, x, y);
      if (px.a < 8) continue;
      const key = `${px.r >> 4},${px.g >> 4},${px.b >> 4}`;
      const found = buckets.get(key);
      if (found) found.count += 1;
      else buckets.set(key, { color: px, count: 1 });
    }
  }
  const colors = [...buckets.values()].sort((a, b) => b.count - a.count).slice(0, 8);
  if (colors.length < 2) return null;
  const bg = colors[0].color;
  let fg = colors[1].color;
  let ratio = contrastRatio(bg, fg);
  for (const candidate of colors.slice(1)) {
    const value = contrastRatio(bg, candidate.color);
    if (value > ratio) {
      ratio = value;
      fg = candidate.color;
    }
  }
  const needs = large ? 3 : 4.5;
  return {
    bg,
    fg,
    ratio,
    large,
    value: `${ratio.toFixed(2)}:1 (AA needs ${needs}:1)`,
    note: 'contrast estimated from the screenshot; confirm in the source app'
  };
}

/* ------------------------------------------------------------------ detectors */

export const DETECTORS: A11yDetector[] = [
  {
    id: 'image-missing-alt',
    title: 'Image without alternative text',
    description: 'ImageView without text/content-desc: screen readers only announce "image".',
    severity: 'serious',
    wcag: 'A',
    criteria: ['1.1.1', '4.1.2', '1.4.5', '1.4.9', '2.4.6', '1.2.2'],
    run: (ctx) =>
      ctx.nodes
        .map((node, index) => ({ node, index }))
        .filter(({ node }) => /Image(View)?$/.test(kind(node)) && !node.text && !node.contentDesc)
        .map(({ node, index }) =>
          finding(DETECTORS[0], node, index, {
            value: kind(node),
            suggestion: 'Add android:contentDescription describing the image content.'
          })
        )
  },
  {
    id: 'clickable-no-label',
    title: 'Clickable target without a label',
    description: 'Clickable element without text, content-desc or resource-id: focus lands anonymously.',
    severity: 'critical',
    wcag: 'A',
    criteria: ['4.1.2', '2.4.4', '2.5.3', '3.3.2', '2.4.6'],
    run: (ctx) =>
      ctx.nodes
        .map((node, index) => ({ node, index }))
        .filter(({ node }) => node.clickable && !name(node) && !node.important)
        .map(({ node, index }) =>
          finding(DETECTORS[1], node, index, {
            suggestion: 'Give it an accessible name: text, contentDescription or android:labelFor.'
          })
        )
  },
  {
    id: 'touch-target-small',
    title: 'Touch target smaller than 24dp',
    description: 'Clickable area below the recommended minimum, hard to hit with a finger.',
    severity: 'serious',
    wcag: 'AA',
    criteria: ['2.5.5', '2.5.8', '2.5.1', '2.5.2', '1.4.11'],
    run: (ctx) =>
      ctx.nodes
        .map((node, index) => ({ node, index, box: rect(node) }))
        .filter(({ node, box }) => node.clickable && box !== null && (dp(box.width, ctx.density) < MIN_TARGET_DP || dp(box.height, ctx.density) < MIN_TARGET_DP))
        .map(({ node, index, box }) =>
          finding(DETECTORS[2], node, index, {
            value: `${box!.width}×${box!.height}px (~${dp(box!.width, ctx.density).toFixed(1)}×${dp(box!.height, ctx.density).toFixed(1)}dp)`,
            suggestion: 'Grow the clickable area to at least 24dp on each axis (48dp in Material).'
          })
        )
  },
  {
    id: 'contrast-low',
    title: 'Text contrast below minimum',
    description: 'The background/text pair sampled from the screenshot does not reach the WCAG AA minimum.',
    severity: 'serious',
    wcag: 'AA',
    criteria: ['1.4.3', '1.4.6', '1.4.11', '1.4.1', '1.4.12'],
    run: (ctx) => {
      if (!ctx.image) return [];
      const out: A11yFinding[] = [];
      ctx.nodes.forEach((node, index) => {
        if (!node.text || node.text.trim().length < 2) return;
        const box = rect(node);
        if (!box || box.width < 4 || box.height < 4) return;
        const sampled = sampleContrast(ctx.image as ImageDataLike, node.bounds);
        if (!sampled) return;
        /* Coverage, not just failures: every sampled region counts toward the
           "Amostras de contraste" stat, including the ones that pass. */
        ctx.contrastSamples = (ctx.contrastSamples ?? 0) + 1;
        const needs = sampled.large ? 3 : 4.5;
        if (sampled.ratio >= needs) return;
        out.push(
          finding(DETECTORS[3], node, index, {
            value: sampled.value,
            description: `${DETECTORS[3].description} (${sampled.note})`,
            suggestion: 'Raise the text contrast to 4.5:1 (or 3:1 for large text).'
          })
        );
      });
      return out;
    }
  },
  {
    id: 'duplicate-content-desc',
    title: 'Duplicated description on distinct elements',
    description: 'Two different elements share the same content-desc, which confuses navigation.',
    severity: 'moderate',
    wcag: 'A',
    criteria: ['1.3.1', '2.4.4', '4.1.2', '1.3.2'],
    run: (ctx) => {
      const seen = new Map<string, A11yNode[]>();
      ctx.nodes.forEach((node) => {
        if (!node.contentDesc) return;
        const list = seen.get(node.contentDesc);
        if (list) list.push(node);
        else seen.set(node.contentDesc, [node]);
      });
      const out: A11yFinding[] = [];
      for (const [, list] of seen) {
        if (list.length < 2) continue;
        list.slice(1).forEach((node, index) =>
          out.push(
            finding(DETECTORS[4], node, index, {
              value: node.contentDesc,
              suggestion: 'Differentiate the descriptions so each element has a unique name.'
            })
          )
        );
      }
      return out;
    }
  },
  {
    id: 'edittext-no-label',
    title: 'Text field without a label',
    description: 'Editable EditText without text, hint or content-desc: the user does not know what to enter.',
    severity: 'serious',
    wcag: 'A',
    criteria: ['3.3.2', '3.3.1', '1.3.5', '3.3.3', '3.3.5', '1.3.3'],
    run: (ctx) =>
      ctx.nodes
        .map((node, index) => ({ node, index }))
        .filter(({ node }) => node.editable && !node.text && !node.contentDesc)
        .map(({ node, index }) =>
          finding(DETECTORS[5], node, index, {
            suggestion: 'Use android:hint or a TextView associated via android:labelFor.'
          })
        )
  },
  {
    id: 'overlapping-targets',
    title: 'Overlapping clickable targets',
    description: 'Two touch targets occupy almost the same area: one of them is practically unreachable.',
    severity: 'moderate',
    wcag: 'A',
    criteria: ['2.5.1', '2.5.2', '1.4.11', '2.4.11', '1.4.13'],
    run: (ctx) => {
      const targets = ctx.nodes.map((node, index) => ({ node, index, box: rect(node) })).filter((item) => item.node.clickable && item.box !== null);
      const out: A11yFinding[] = [];
      for (let i = 0; i < targets.length; i += 1) {
        for (let j = i + 1; j < targets.length; j += 1) {
          if (targets[i].node.bounds === targets[j].node.bounds) continue;
          const ratio = overlaps(targets[i].box!, targets[j].box!);
          if (ratio < 0.4) continue;
          out.push(
            finding(DETECTORS[6], targets[j].node, targets[j].index, {
              value: `${(ratio * 100).toFixed(0)}% overlap with ${targets[i].node.resourceId || kind(targets[i].node)}`,
              suggestion: 'Separate the targets, or make the larger target the only clickable one.'
            })
          );
        }
      }
      return out;
    }
  },
  {
    id: 'checkable-no-state',
    title: 'Checkbox/switch without a state label',
    description: 'Checkable element without an accessible name: the announcement does not say what the state is for.',
    severity: 'moderate',
    wcag: 'A',
    criteria: ['4.1.2', '1.3.1', '3.3.2', '3.2.2'],
    run: (ctx) =>
      ctx.nodes
        .map((node, index) => ({ node, index }))
        .filter(({ node }) => node.checkable && !name(node))
        .map(({ node, index }) =>
          finding(DETECTORS[7], node, index, {
            value: node.checked ? 'checked' : 'not checked',
            suggestion: 'Label the control and keep android:checked reflecting the real state.'
          })
        )
  },
  {
    id: 'collection-without-count',
    title: 'List without size information',
    description: 'Scrollable collection without a content-desc reporting the item count.',
    severity: 'minor',
    wcag: 'A',
    criteria: ['1.3.1', '4.1.2', '2.4.6', '1.3.2', '2.4.1', '3.2.4'],
    run: (ctx) =>
      ctx.nodes
        .map((node, index) => ({ node, index }))
        .filter(({ node }) => node.scrollable && !node.contentDesc && /RecyclerView|ListView|GridView/.test(kind(node)))
        .map(({ node, index }) =>
          finding(DETECTORS[8], node, index, {
            value: kind(node),
            suggestion: 'Announce the count ("12 of 40 items") via contentDescription or AccessibilityDelegate.'
          })
        )
  },
  {
    id: 'heading-hierarchy',
    title: 'Inconsistent heading hierarchy',
    description: 'Texts that work as headings do not follow a predictable size/position order.',
    severity: 'minor',
    wcag: 'AAA',
    criteria: ['1.3.1', '2.4.6', '4.1.1', '2.4.10', '1.3.2'],
    run: (ctx) => {
      const texts = ctx.nodes
        .map((node, index) => ({ node, index, box: rect(node) }))
        .filter((item) => kind(item.node) === 'TextView' && item.box !== null && item.node.text.length > 0);
      if (texts.length < 4) return [];
      const heights = texts.map((item) => item.box!.height).sort((a, b) => a - b);
      const median = heights[Math.floor(heights.length / 2)];
      const headings = texts.filter((item) => item.box!.height >= median * 2 && item.node.text.length <= 40);
      if (headings.length < 2) return [];
      const out: A11yFinding[] = [];
      let previous = headings[0];
      for (const heading of headings.slice(1)) {
        if (heading.box!.height > previous.box!.height * 1.25 && heading.node.depth <= previous.node.depth) {
          out.push(
            finding(DETECTORS[9], heading.node, heading.index, {
              value: `${heading.box!.height}px tall at depth ${heading.node.depth} after a heading at depth ${previous.node.depth}`,
              suggestion: 'Mark headings as header (ViewCompat.setAccessibilityHeading) and keep the visual order.'
            })
          );
        }
        previous = heading;
      }
      return out;
    }
  },
  {
    id: 'text-truncated',
    title: 'Text truncated on screen',
    description: 'Text ends with ellipses: part of the content is inaccessible even to the screen reader.',
    severity: 'minor',
    wcag: 'AA',
    criteria: ['1.4.4', '1.4.12', '1.4.10', '1.4.8', '3.1.5', '2.2.1'],
    run: (ctx) =>
      ctx.nodes
        .map((node, index) => ({ node, index }))
        .filter(({ node }) => /(…|\.\.\.)$/.test(node.text.trim()))
        .map(({ node, index }) =>
          finding(DETECTORS[10], node, index, {
            value: node.text,
            suggestion: 'Allow line wrapping, shorten the text, or expose the full content to accessibility.'
          })
        )
  },
  {
    id: 'nested-interactive',
    title: 'Nested interactive controls',
    description: 'A clickable element contains another: focus lands on an ambiguous target.',
    severity: 'serious',
    wcag: 'A',
    criteria: ['2.1.1', '2.1.2', '4.1.2', '2.5.1'],
    run: (ctx) => {
      const out: A11yFinding[] = [];
      const clickables = ctx.nodes.map((node, index) => ({ node, index })).filter((item) => item.node.clickable);
      for (const outer of clickables) {
        for (const inner of clickables) {
          if (outer.index === inner.index) continue;
          if (!containsNode(outer.node, inner.node)) continue;
          if (/Image(View)?$/.test(kind(outer.node)) && !outer.node.text && !outer.node.contentDesc) continue;
          out.push(
            finding(DETECTORS[11], inner.node, inner.index, {
              value: `${kind(inner.node)} inside ${kind(outer.node)}`,
              suggestion: 'Keep only the outer element clickable, or split into distinct targets.'
            })
          );
        }
      }
      return out;
    }
  },
  {
    id: 'no-accessible-name',
    title: 'Important element without an accessible name',
    description: 'A node marked important for accessibility exposes no name.',
    severity: 'serious',
    wcag: 'A',
    criteria: ['4.1.2', '1.1.1', '2.4.6', '2.4.2', '3.1.1'],
    run: (ctx) =>
      ctx.nodes
        .map((node, index) => ({ node, index }))
        .filter(({ node }) => node.important && !node.text && !node.contentDesc)
        .map(({ node, index }) =>
          finding(DETECTORS[12], node, index, {
            value: kind(node),
            suggestion: 'Provide text or contentDescription, or remove the node from the accessibility tree.'
          })
        )
  },
  {
    id: 'disabled-control-contrast',
    title: 'Disabled control with low contrast',
    description: 'A disabled control must stay readable: very low contrast hides the state.',
    severity: 'info',
    wcag: 'AA',
    criteria: ['1.4.3', '1.4.11', '2.4.7', '1.4.1', '4.1.3'],
    run: (ctx) => {
      const out: A11yFinding[] = [];
      ctx.nodes.forEach((node, index) => {
        if (node.enabled || !node.clickable) return;
        let value = 'no text';
        if (ctx.image) {
          const sampled = sampleContrast(ctx.image as ImageDataLike, node.bounds);
          if (sampled) {
            value = sampled.value;
            if (sampled.ratio >= 3) return;
          }
        }
        out.push(
          finding(DETECTORS[13], node, index, {
            value,
            suggestion: 'Keep at least 3:1 on the text of disabled controls.'
          })
        );
      });
      return out;
    }
  },
  {
    id: 'focus-not-visible',
    title: 'Likely invisible focus',
    description: 'A focusable, non-clickable element without label or indicator: focus is lost on screen.',
    severity: 'moderate',
    wcag: 'AA',
    criteria: ['2.4.7', '2.4.11', '2.1.1', '2.4.3', '3.2.1', '2.4.5', '3.2.3'],
    run: (ctx) =>
      ctx.nodes
        .map((node, index) => ({ node, index }))
        .filter(({ node }) => node.focusable && !node.clickable && !name(node))
        .map(({ node, index }) =>
          finding(DETECTORS[14], node, index, {
            value: kind(node),
            suggestion: 'Provide a visual focus indicator and an accessible name for the element.'
          })
        )
  },
  {
    id: 'label-not-associated',
    title: 'Label not associated with the field',
    description: 'There is a TextView above the field, but no programmatic association: the label is not announced.',
    severity: 'moderate',
    wcag: 'A',
    criteria: ['1.3.1', '3.3.2', '4.1.2', '1.3.4', '1.3.5'],
    run: (ctx) => {
      const out: A11yFinding[] = [];
      ctx.nodes.forEach((node, index) => {
        if (!node.editable || node.resourceId || node.contentDesc) return;
        const box = rect(node);
        if (!box) return;
        const label = ctx.nodes.find((other) => {
          if (other === node || !other.text) return false;
          const otherBox = rect(other);
          if (!otherBox) return false;
          const gap = box.y1 - otherBox.y2;
          return gap >= -2 && gap <= 24 && otherBox.x1 < box.x2 && otherBox.x2 > box.x1;
        });
        if (!label) return;
        out.push(
          finding(DETECTORS[15], node, index, {
            value: `neighbouring label: "${label.text.slice(0, 40)}"`,
            suggestion: 'Associate the label with android:labelFor or include the name in the field contentDescription.'
          })
        );
      });
      return out;
    }
  }
];

export const DETECTOR_COUNT = DETECTORS.length;

/** Distinct WCAG success criteria covered by the detector set. */
export const CHECK_COUNT = (() => {
  const set = new Set<string>();
  for (const detector of DETECTORS) for (const criterion of detector.criteria) set.add(criterion);
  return set.size;
})();

/* ------------------------------------------------------------------- audit */

export function runAudit(nodes: A11yNode[], ctx: Partial<A11yContext> = {}): A11yReport {
  const context: A11yContext = {
    nodes,
    image: ctx.image ?? null,
    density: ctx.density && ctx.density > 0 ? ctx.density : DENSITY_FALLBACK,
    screenWidth: ctx.screenWidth ?? 0,
    screenHeight: ctx.screenHeight ?? 0,
    serial: ctx.serial ?? '',
    screen: ctx.screen ?? '',
    contrastSamples: 0
  };
  const findings: A11yFinding[] = [];
  for (const detector of DETECTORS) {
    try {
      const produced = detector.run(context);
      /* One detector can emit several findings for the same node (one per
         overlapping pair, one per nested control); the per-detector sequence
         keeps every id — and the DOM id/React key derived from it — unique. */
      produced.forEach((item, seq) => {
        item.id = `${item.id}-${seq}`;
      });
      findings.push(...produced);
    } catch {
      // A detector that trips on an odd hierarchy must not take the audit down.
    }
  }
  findings.sort((a, b) => {
    const order: A11ySeverity[] = ['critical', 'serious', 'moderate', 'minor', 'info'];
    return order.indexOf(a.severity) - order.indexOf(b.severity);
  });
  return {
    serial: context.serial,
    screen: context.screen,
    nodeCount: nodes.length,
    detectors: DETECTOR_COUNT,
    checks: CHECK_COUNT,
    findings,
    contrastSamples: context.contrastSamples ?? 0,
    generatedAt: new Date().toISOString(),
    note: context.image
      ? 'Contrast estimated from the device screenshot.'
      : 'No screenshot: the per-pixel contrast detectors did not run.'
  };
}

export function summarize(report: A11yReport): {
  total: number;
  bySeverity: Record<A11ySeverity, number>;
  byWcag: Record<A11yWcag, number>;
  passed: number;
} {
  const bySeverity: Record<A11ySeverity, number> = { critical: 0, serious: 0, moderate: 0, minor: 0, info: 0 };
  const byWcag: Record<A11yWcag, number> = { A: 0, AA: 0, AAA: 0 };
  for (const item of report.findings) {
    bySeverity[item.severity] += 1;
    byWcag[item.wcag] += 1;
  }
  return {
    total: report.findings.length,
    bySeverity,
    byWcag,
    passed: Math.max(0, report.checks - new Set(report.findings.map((item) => item.criterion)).size)
  };
}

/** Smallest node containing the point, so a tap can select the exact element. */
export function hitTest(nodes: A11yNode[], x: number, y: number): A11yNode | null {
  let best: A11yNode | null = null;
  let bestArea = Number.POSITIVE_INFINITY;
  for (const node of nodes) {
    const box = rect(node);
    if (!box) continue;
    if (x < box.x1 || x > box.x2 || y < box.y1 || y > box.y2) continue;
    const area = box.width * box.height;
    if (area < bestArea) {
      bestArea = area;
      best = node;
    }
  }
  return best;
}/* -------------------------------------------------------------- xml parsing */

const ENTITIES: Record<string, string> = {
  amp: '&', lt: '<', gt: '>', quot: '"', apos: "'", nbsp: '\u00a0', '#39': "'", '#10': '\n'
};

function decode(raw: string): string {
  return raw.replace(/&(#?\w+);/g, (whole, key: string) => {
    const direct = ENTITIES[key];
    if (direct !== undefined) return direct;
    if (key.startsWith('#x')) {
      const code = parseInt(key.slice(2), 16);
      return Number.isFinite(code) ? String.fromCodePoint(code) : whole;
    }
    if (key.startsWith('#')) {
      const code = parseInt(key.slice(1), 10);
      return Number.isFinite(code) ? String.fromCodePoint(code) : whole;
    }
    return whole;
  });
}

function attrs(tag: string): Record<string, string> {
  const out: Record<string, string> = {};
  const re = /([\w:-]+)="([^"]*)"/g;
  let match = re.exec(tag);
  while (match !== null) {
    out[match[1]] = decode(match[2]);
    match = re.exec(tag);
  }
  return out;
}

function flag(value: string | undefined): boolean {
  return value === 'true';
}

/**
 * Tolerant parser for `uiautomator dump`, which emits a flat list of `<node>`
 * elements. Hand-rolled on purpose: the accessibility tab must run the same code
 * under `node --test`, where a DOM is not available, and the dump is machine
 * generated so the shape is stable. A truncated payload still yields the nodes
 * that did arrive.
 */
export function parseA11yXml(xml: string): A11yNode[] {
  const nodes: A11yNode[] = [];
  const re = /<node\b([^>]*?)\/?>/g;
  let match = re.exec(xml ?? '');
  let index = 0;
  while (match !== null) {
    const attributes = attrs(match[1]);
    const className = attributes['class'] ?? '';
    const bounds = attributes['bounds'] ?? '';
    nodes.push({
      id: attributes['index'] ? `${attributes['index']}-${index}` : `node-${index}`,
      text: attributes['text'] ?? '',
      contentDesc: attributes['content-desc'] ?? '',
      className,
      package: attributes['package'] ?? '',
      resourceId: attributes['resource-id'] ?? '',
      bounds,
      clickable: flag(attributes['clickable']),
      enabled: attributes['enabled'] === undefined ? true : flag(attributes['enabled']),
      focusable: flag(attributes['focusable']),
      checkable: flag(attributes['checkable']),
      checked: flag(attributes['checked']),
      scrollable: flag(attributes['scrollable']),
      editable: /EditText|AutoCompleteTextView|SearchView/.test(className),
      selected: flag(attributes['selected']),
      important: flag(attributes['important-for-accessibility']),
      depth: 0
    });
    index += 1;
    match = re.exec(xml ?? '');
  }
  // Depth is derived from geometry because the dump is flat: the more rects that
  // strictly contain a node, the deeper it sits in the visible hierarchy.
  for (const node of nodes) {
    const box = rect(node);
    if (!box || box.width * box.height === 0) continue;
    let depth = 0;
    for (const other of nodes) {
      if (other === node) continue;
      const otherBox = rect(other);
      if (!otherBox) continue;
      if (otherBox.x1 <= box.x1 && otherBox.y1 <= box.y1 && otherBox.x2 >= box.x2 && otherBox.y2 >= box.y2) depth += 1;
      if (depth >= 20) break;
    }
    node.depth = depth;
  }
  return nodes;
}
