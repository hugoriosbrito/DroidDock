'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const logcat = require('../ui/src/lib/logcat.ts');

const REPEATED = [
  '07-04 10:00:00.001  1234  1234 I ActivityManager: Start proc 4321:com.example/u0a1',
  '07-04 10:00:00.500  1234  1234 D FrameMetrics: frame 16.7ms',
  '07-04 10:00:00.600  1234  1234 D FrameMetrics: frame 12.5ms',
  '07-04 10:00:00.700  1234  1234 D FrameMetrics: frame 9.9ms',
  '07-04 10:00:01.000  4321  4321 I DroidDock: tick',
  '07-04 10:00:01.100  4321  4321 I DroidDock: tick',
  '07-04 10:00:01.200  4321  4321 I DroidDock: tick'
];

const CRASH = [
  '07-04 10:01:00.000  4321  4321 E AndroidRuntime: FATAL EXCEPTION: main',
  '07-04 10:01:00.001  4321  4321 E AndroidRuntime: Process: com.example, PID: 4321',
  '07-04 10:01:00.002  4321  4321 E AndroidRuntime: java.lang.NullPointerException: boom',
  '07-04 10:01:00.003  4321  4321 E AndroidRuntime: \tat com.example.Main.onCreate(Main.java:42)',
  '07-04 10:01:00.004  4321  4321 E AndroidRuntime: \tat android.app.Activity.performCreate(Activity.java:8000)',
  '07-04 10:01:00.005  4321  4321 E AndroidRuntime: \t... 11 more',
  '07-04 10:01:01.000  4321  4321 I DroidDock: recovered'
];

test('parseLogLine splits threadtime columns', () => {
  const line = logcat.parseLogLine(REPEATED[0]);
  assert.equal(line.date, '07-04');
  assert.equal(line.time, '10:00:00.001');
  assert.equal(line.pid, '1234');
  assert.equal(line.tid, '1234');
  assert.equal(line.level, 'I');
  assert.equal(line.tag, 'ActivityManager');
  assert.equal(line.message, 'Start proc 4321:com.example/u0a1');
});

test('parseLogLine tolerates non-threadtime lines', () => {
  const line = logcat.parseLogLine('--------- beginning of main');
  assert.equal(line.level, '?');
  assert.equal(line.message, '--------- beginning of main');
});

test('groupRepeats folds identical consecutive lines with a counter', () => {
  const groups = logcat.groupRepeats(logcat.parseLogcat(REPEATED));
  const ticks = groups.find((group) => group.message === 'tick');
  assert.ok(ticks, 'tick group exists');
  assert.equal(ticks.count, 3);
  assert.equal(ticks.repeated, true);
  assert.equal(ticks.time, '10:00:01.000');
  assert.equal(groups.filter((group) => group.message === 'Start proc 4321:com.example/u0a1').length, 1);
});

test('aggregate reports avg min max count for the busiest unit bucket', () => {
  const agg = logcat.aggregate(logcat.parseLogcat(REPEATED));
  assert.ok(agg, 'aggregate exists');
  assert.equal(agg.tag, 'FrameMetrics');
  assert.equal(agg.unit, 'ms');
  assert.equal(agg.count, 3);
  assert.equal(agg.min, 9.9);
  assert.equal(agg.max, 16.7);
  assert.equal(agg.avg, 13.03);
  assert.match(agg.text, /avg=13\.03ms  min=9\.9ms  max=16\.7ms  count=3/);
});

test('aggregate returns null when there is nothing numeric to average', () => {
  assert.equal(logcat.aggregate(logcat.parseLogcat(['07-04 10:00:00.001  1  1 I Tag: hello'])), null);
});

test('findCrashes detects the throwable and folds the stack', () => {
  const crashes = logcat.findCrashes(logcat.parseLogcat(CRASH));
  assert.equal(crashes.length, 1);
  assert.equal(crashes[0].exception, 'java.lang.NullPointerException');
  assert.equal(crashes[0].frames, 2);
  assert.equal(crashes[0].stack.length, 5);
  assert.match(crashes[0].stack[0].raw, /Process: com\.example, PID: 4321/);
});

test('findCrashes stays quiet on a clean log', () => {
  assert.equal(logcat.findCrashes(logcat.parseLogcat(REPEATED)).length, 0);
});

test('foldLog combines grouping, aggregation and crash folding', () => {
  const folded = logcat.foldLog(logcat.parseLogcat(REPEATED.concat(CRASH)));
  assert.ok(folded.groups.length > 0);
  assert.ok(folded.aggregate);
  assert.equal(folded.crashes.length, 1);
  const indexes = Object.keys(folded.crashAt).map(Number);
  assert.equal(indexes.length, 1);
  const start = folded.groups[indexes[0]];
  assert.equal(start.level, 'E');
});

test('level and text filters narrow the stream', () => {
  const lines = logcat.parseLogcat(REPEATED);
  // The measure is absolute, not relative: no line changed here, only the
  // filter. The toolbar says "Debug (D+)", so D keeps D and every severity
  // above it — 3 D + 4 I — and "Verbose (V+)" keeps everything.
  assert.equal(lines.filter((line) => logcat.matchesLevel(line, 'D')).length, 7);
  assert.equal(lines.filter((line) => logcat.matchesLevel(line, 'I')).length, 4);
  assert.equal(lines.filter((line) => logcat.matchesLevel(line, 'W')).length, 0);
  assert.equal(lines.filter((line) => logcat.matchesLevel(line, 'V')).length, lines.length);
  assert.equal(lines.filter((line) => logcat.matchesLevel(line, '')).length, lines.length);
  assert.equal(lines.filter((line) => logcat.matchesText(line, 'framemetrics')).length, 3);
});

test('Error (E+) keeps fatals, Fatal keeps only fatals', () => {
  const withFatal = logcat.parseLogcat(
    REPEATED.concat(CRASH, ['07-04 10:02:00.000  4321  4321 F libc: Fatal signal 11 (SIGSEGV)'])
  );
  // 6 E lines in the crash fixture plus the single F line above.
  assert.equal(withFatal.filter((line) => logcat.matchesLevel(line, 'E')).length, 7);
  assert.equal(withFatal.filter((line) => logcat.matchesLevel(line, 'F')).length, 1);
  assert.equal(withFatal.filter((line) => logcat.matchesLevel(line, 'W')).length, 7);
});