'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const design = require('../ui/src/lib/design.ts');

function image(width, height, fill) {
  const data = new Uint8ClampedArray(width * height * 4);
  for (let i = 0; i < width * height; i += 1) {
    const px = fill(i);
    data[i * 4] = px[0];
    data[i * 4 + 1] = px[1];
    data[i * 4 + 2] = px[2];
    data[i * 4 + 3] = 255;
  }
  return { width, height, data };
}

test('the five Emu comparison modes are declared exactly once', () => {
  assert.equal(design.DESIGN_MODE_COUNT, 5);
  assert.deepEqual(design.DESIGN_MODES.map((mode) => mode.id), ['overlay', 'diff', 'side', 'slider', 'hover']);
  assert.deepEqual(design.DESIGN_MODES.map((mode) => mode.label), ['Overlay', 'Diff', 'Side-by-side', 'Slider', 'Hover']);
});

test('computeFit letterboxes without distorting the aspect ratio', () => {
  const fit = design.computeFit({ width: 1080, height: 2400 }, { width: 540, height: 600 });
  assert.equal(fit.scale, 0.25);
  assert.equal(fit.height, 600);
  assert.equal(fit.width, 270);
  assert.equal(fit.x, 135);
  assert.equal(fit.y, 0);
});

test('colorAt reports hex and css for a sampled pixel', () => {
  const img = image(2, 2, () => [201, 100, 66]);
  assert.deepEqual(design.colorAt(img, 0, 0), { hex: '#c96442', css: 'rgb(201 100 66)' });
});

test('pixelDiff paints changed pixels red and dims the rest', () => {
  const left = image(2, 1, () => [0, 0, 0]);
  const right = image(2, 1, (i) => (i === 1 ? [255, 255, 255] : [0, 0, 0]));
  const diff = design.pixelDiff(left, right, 12);
  assert.equal(diff.total, 2);
  assert.equal(diff.changed, 1);
  assert.equal(diff.ratio, 0.5);
  assert.equal(diff.max, 255);
  assert.deepEqual([...diff.data.slice(0, 4)], [0, 0, 0, 60]);
  assert.deepEqual([...diff.data.slice(4, 8)], [255, 0, 0, 255]);
  assert.match(diff.note, /1 of 2 pixels diverge \(50\.0%\)/);
});

test('pixelDiff treats a sub-threshold delta as unchanged', () => {
  const left = image(1, 1, () => [100, 100, 100]);
  const right = image(1, 1, () => [104, 100, 100]);
  assert.equal(design.pixelDiff(left, right, 12).changed, 0);
});

test('dimensionLines measures the dominant axis', () => {
  const wide = design.dimensionLines({ x1: 10, y1: 20, x2: 130, y2: 60 });
  assert.equal(wide.length, 120);
  assert.equal(wide.label, '120 px');
  assert.equal(wide.horizontal, true);
  assert.equal(wide.midX, 70);
  const tall = design.dimensionLines({ x1: 0, y1: 0, x2: 4, y2: 90 });
  assert.equal(tall.horizontal, false);
  assert.equal(tall.length, 90);
});

test('rulerTicks labels every fifth tick', () => {
  const ticks = design.rulerTicks(260, 10);
  assert.equal(ticks.length, 27);
  assert.equal(ticks[0].major, true);
  assert.equal(ticks[0].label, '0 px');
  assert.equal(ticks[1].major, false);
  assert.equal(ticks[1].label, '');
  assert.equal(ticks[5].label, '50 px');
});

test('gridLines steps across the frame and stops at the edge', () => {
  const grid = design.gridLines(100, 60, 20);
  assert.deepEqual(grid.vertical, [20, 40, 60, 80]);
  assert.deepEqual(grid.horizontal, [20, 40]);
  assert.equal(grid.step, 20);
});

test('sliderSplit clamps the divider to the frame', () => {
  assert.deepEqual(design.sliderSplit(200, 50), { percent: 25, x: 50 });
  assert.deepEqual(design.sliderSplit(200, 900), { percent: 100, x: 200 });
  assert.deepEqual(design.sliderSplit(200, -5), { percent: 0, x: 0 });
});

test('hoverMagnifier upscales around the point and reports its colour', () => {
  const img = image(8, 8, (i) => (i === 0 ? [255, 0, 0] : [10, 20, 30]));
  const lens = design.hoverMagnifier(img, 0, 0, 2, 4);
  assert.equal(lens.image.width, 16);
  assert.equal(lens.image.height, 16);
  assert.equal(lens.zoom, 4);
  assert.deepEqual(lens.center, { hex: '#ff0000', css: 'rgb(255 0 0)' });
  assert.deepEqual([...lens.image.data.slice(0, 4)], [255, 0, 0, 255]);
});