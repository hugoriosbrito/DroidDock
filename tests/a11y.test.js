'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const a11y = require('../ui/src/lib/a11y.ts');

const DUMP = [
  "<?xml version='1.0' encoding='UTF-8' standalone='yes' ?>",
  '<hierarchy rotation="0">',
  '  <node index="0" text="" resource-id="" class="android.widget.FrameLayout" package="com.example" content-desc="" checkable="false" checked="false" clickable="false" enabled="true" focusable="false" scrollable="false" selected="false" bounds="[0,0][1080,2400]" />',
  '  <node index="1" text="Entrar" resource-id="com.example:id/login" class="android.widget.Button" package="com.example" content-desc="" clickable="true" enabled="true" focusable="true" bounds="[40,300][400,400]" />',
  '  <node index="2" text="" resource-id="" class="android.widget.ImageView" package="com.example" content-desc="" clickable="false" enabled="true" focusable="false" bounds="[500,300][600,400]" />',
  '  <node index="3" text="Conta &amp; perfil" resource-id="" class="android.widget.TextView" package="com.example" content-desc="" clickable="false" focusable="true" bounds="[40,600][700,680]" />',
  '</hierarchy>'
].join('\n');

function node(overrides) {
  return Object.assign({
    id: 'n1',
    text: '',
    contentDesc: '',
    className: 'android.widget.FrameLayout',
    package: 'com.example',
    resourceId: '',
    bounds: '[0,0][100,100]',
    clickable: false,
    enabled: true,
    focusable: false,
    checkable: false,
    checked: false,
    scrollable: false,
    editable: false,
    selected: false,
    important: false,
    depth: 0
  }, overrides || {});
}

/** Solid screenshot so the pixel-level detectors have something to sample. */
function screenshot(width, height, base, patches) {
  const data = new Uint8ClampedArray(width * height * 4);
  for (let i = 0; i < width * height; i += 1) {
    data[i * 4] = base[0];
    data[i * 4 + 1] = base[1];
    data[i * 4 + 2] = base[2];
    data[i * 4 + 3] = 255;
  }
  for (const patch of patches || []) {
    for (let y = patch.y1; y < patch.y2; y += 1) {
      for (let x = patch.x1; x < patch.x2; x += 1) {
        const offset = (y * width + x) * 4;
        data[offset] = patch.color[0];
        data[offset + 1] = patch.color[1];
        data[offset + 2] = patch.color[2];
        data[offset + 3] = 255;
      }
    }
  }
  return { width, height, data };
}

test('parseA11yXml reads attributes, decodes entities and derives depth', () => {
  const nodes = a11y.parseA11yXml(DUMP);
  assert.equal(nodes.length, 4);
  assert.equal(nodes[1].text, 'Entrar');
  assert.equal(nodes[1].resourceId, 'com.example:id/login');
  assert.equal(nodes[1].clickable, true);
  assert.equal(nodes[2].className, 'android.widget.ImageView');
  assert.equal(nodes[2].contentDesc, '');
  assert.equal(nodes[3].text, 'Conta & perfil');
  assert.equal(nodes[0].depth, 0);
  assert.ok(nodes[1].depth >= 1);
});

test('parseA11yXml survives a truncated dump', () => {
  const nodes = a11y.parseA11yXml(DUMP.split('\n').slice(0, 4).join('\n'));
  assert.equal(nodes.length, 2);
});

test('at least fifteen detectors with the mandated ids and 46+ WCAG checks', () => {
  assert.ok(a11y.DETECTOR_COUNT >= 15, `detectors: ${a11y.DETECTOR_COUNT}`);
  assert.ok(a11y.CHECK_COUNT >= 46, `checks: ${a11y.CHECK_COUNT}`);
  const required = [
    'image-missing-alt', 'clickable-no-label', 'touch-target-small', 'contrast-low', 'duplicate-content-desc',
    'edittext-no-label', 'overlapping-targets', 'checkable-no-state', 'collection-without-count', 'heading-hierarchy',
    'text-truncated', 'nested-interactive', 'no-accessible-name', 'disabled-control-contrast', 'focus-not-visible',
    'label-not-associated'
  ];
  const ids = a11y.DETECTORS.map((detector) => detector.id);
  for (const id of required) assert.ok(ids.includes(id), `missing detector ${id}`);
  for (const detector of a11y.DETECTORS) {
    assert.equal(typeof detector.run, 'function');
    assert.ok(detector.criteria.length >= 3, `${detector.id} needs criteria`);
    for (const criterion of detector.criteria) {
      assert.match(criterion, /^[1-4]\.\d+\.\d+$/, `${detector.id} has invalid criterion ${criterion}`);
    }
  }
});

test('image-missing-alt flags an ImageView without a description', () => {
  const nodes = a11y.parseA11yXml(DUMP);
  const report = a11y.runAudit(nodes, { density: 2.75 });
  const found = report.findings.filter((item) => item.detector === 'image-missing-alt');
  assert.equal(found.length, 1);
  assert.equal(found[0].severity, 'serious');
  assert.equal(found[0].wcag, 'A');
  assert.match(found[0].snippet, /ImageView/);
});

test('clickable-no-label flags an anonymous clickable node', () => {
  const nodes = [node({ id: 'a', clickable: true, bounds: '[0,0][200,200]' })];
  const report = a11y.runAudit(nodes, { density: 2.75 });
  assert.equal(report.findings.filter((item) => item.detector === 'clickable-no-label').length, 1);
});

test('touch-target-small converts pixels to dp before judging', () => {
  const small = node({ id: 'a', clickable: true, text: 'ok', bounds: '[0,0][20,20]' });
  const ok = node({ id: 'b', clickable: true, text: 'ok', bounds: '[0,0][200,200]' });
  const report = a11y.runAudit([small, ok], { density: 2.75 });
  const found = report.findings.filter((item) => item.detector === 'touch-target-small');
  assert.equal(found.length, 1);
  assert.match(found[0].value, /20×20px/);
});

test('contrast-low samples the screenshot and reports the estimated ratio', () => {
  const text = node({ id: 'a', text: 'Texto cinza escuro', className: 'android.widget.TextView', bounds: '[40,600][700,680]' });
  const image = screenshot(1080, 2400, [16, 16, 16], [{ x1: 40, y1: 600, x2: 300, y2: 680, color: [32, 32, 32] }]);
  const sampled = a11y.sampleContrast(image, text.bounds);
  assert.ok(sampled, 'contrast sample exists');
  assert.match(sampled.value, /^\d+\.\d\d:1 \(AA needs 4\.5:1\)$/);
  assert.match(sampled.note, /estimated/);
  const report = a11y.runAudit([text], { density: 2.75, image });
  const found = report.findings.filter((item) => item.detector === 'contrast-low');
  assert.equal(found.length, 1);
  assert.ok(report.contrastSamples >= 1);
});

test('contrast-low stays quiet when there is no bitmap', () => {
  const text = node({ id: 'a', text: 'Texto', className: 'android.widget.TextView' });
  const report = a11y.runAudit([text], { density: 2.75 });
  assert.equal(report.findings.filter((item) => item.detector === 'contrast-low').length, 0);
  assert.match(report.note, /No screenshot/);
});

test('duplicate-content-desc reports the repeated descriptions', () => {
  const nodes = [
    node({ id: 'a', contentDesc: 'Fechar', bounds: '[0,0][80,80]' }),
    node({ id: 'b', contentDesc: 'Fechar', bounds: '[200,0][280,80]' }),
    node({ id: 'c', contentDesc: 'Fechar', bounds: '[400,0][480,80]' })
  ];
  const found = a11y.runAudit(nodes, { density: 2.75 }).findings.filter((item) => item.detector === 'duplicate-content-desc');
  assert.equal(found.length, 2);
});

test('nested-interactive and overlapping-targets look at geometry', () => {
  const outer = node({ id: 'outer', clickable: true, text: 'Cartão', bounds: '[0,0][400,400]' });
  const inner = node({ id: 'inner', clickable: true, text: 'Abrir', bounds: '[50,50][150,150]' });
  const report = a11y.runAudit([outer, inner], { density: 2.75 });
  assert.ok(report.findings.some((item) => item.detector === 'nested-interactive'));
  const twin = node({ id: 'twin', clickable: true, text: 'Abrir', bounds: '[52,52][152,152]' });
  const overlapReport = a11y.runAudit([inner, twin], { density: 2.75 });
  assert.ok(overlapReport.findings.some((item) => item.detector === 'overlapping-targets'));
});

test('runAudit reports counts, sorts by severity and never throws', () => {
  const nodes = a11y.parseA11yXml(DUMP).concat([
    node({ id: 'x', clickable: true, enabled: false, bounds: '[0,1000][300,1100]' }),
    node({ id: 'y', editable: true, bounds: '[0,1200][300,1260]' })
  ]);
  const report = a11y.runAudit(nodes, { density: 2.75, serial: 'emulator-5554', screen: 'Compose' });
  assert.equal(report.detectors, a11y.DETECTOR_COUNT);
  assert.equal(report.checks, a11y.CHECK_COUNT);
  assert.equal(report.nodeCount, nodes.length);
  assert.equal(report.serial, 'emulator-5554');
  assert.ok(report.generatedAt.length > 0);
  const order = ['critical', 'serious', 'moderate', 'minor', 'info'];
  const indexes = report.findings.map((item) => order.indexOf(item.severity));
  for (let i = 1; i < indexes.length; i += 1) assert.ok(indexes[i] >= indexes[i - 1]);
  const summary = a11y.summarize(report);
  assert.equal(summary.total, report.findings.length);
  assert.equal(
    summary.bySeverity.critical + summary.bySeverity.serious + summary.bySeverity.moderate + summary.bySeverity.minor + summary.bySeverity.info,
    report.findings.length
  );
  assert.ok(summary.passed >= 0);
});

test('a detector that explodes does not take the audit down', () => {
  const broken = { ...node({ id: 'z' }), bounds: 'not-a-bounds-string' };
  const report = a11y.runAudit([broken], { density: 0 });
  assert.ok(Array.isArray(report.findings));
});

test('hitTest prefers the smallest node that contains the point', () => {
  const nodes = [
    node({ id: 'outer', bounds: '[0,0][400,400]' }),
    node({ id: 'inner', bounds: '[100,100][200,200]' })
  ];
  assert.equal(a11y.hitTest(nodes, 150, 150).id, 'inner');
  assert.equal(a11y.hitTest(nodes, 380, 20).id, 'outer');
  assert.equal(a11y.hitTest(nodes, 900, 900), null);
});