/* Logcat post-processing: threadtime parsing, repeat folding, numeric
   aggregation and crash-stack detection. Pure functions only, so
   tests/logcat.test.js can feed a synthetic log with no device attached. */

export type LogLevel = 'V' | 'D' | 'I' | 'W' | 'E' | 'F';

export type LogLine = {
  raw: string;
  /** MM-DD half of the threadtime stamp. */
  date: string;
  /** HH:MM:SS.mmm clock shown in the TIME column. */
  time: string;
  pid: string;
  tid: string;
  /** Single letter; '?' when the line does not follow threadtime. */
  level: string;
  tag: string;
  message: string;
};

const THREADTIME = /^(\d{2}-\d{2})\s+(\d{2}:\d{2}:\d{2}\.\d{3})\s+(\d+)\s+(\d+)\s+([VDIWEFAS])\s+(.*)$/;
const CLOCK = /\b(\d{2}:\d{2}:\d{2}\.\d{3})\b/;

/** A level is "known" when the backend emitted a threadtime line. */
export function isKnownLevel(level: string): boolean {
  return level.length === 1 && 'VDIWEF'.includes(level);
}

export function parseLogLine(raw: string): LogLine {
  const line = raw.replace(/\r$/, '');
  const match = THREADTIME.exec(line);
  if (!match) {
    const clock = CLOCK.exec(line);
    return {
      raw: line,
      date: '',
      time: clock ? clock[1] : '',
      pid: '',
      tid: '',
      level: '?',
      tag: '',
      message: line
    };
  }
  const rest = match[6];
  const split = rest.indexOf(': ');
  const tag = split >= 0 ? rest.slice(0, split) : rest.replace(/:$/, '');
  const message = split >= 0 ? rest.slice(split + 2) : '';
  return {
    raw: line,
    date: match[1],
    time: match[2],
    pid: match[3],
    tid: match[4],
    level: match[5],
    tag: tag.trim(),
    message
  };
}

export function parseLogcat(lines: string[]): LogLine[] {
  return lines.map(parseLogLine);
}

export type LogGroup = {
  key: string;
  tag: string;
  level: string;
  message: string;
  time: string;
  lines: LogLine[];
  /** How many identical consecutive lines were folded into this row. */
  count: number;
  repeated: boolean;
};

function groupKey(line: LogLine): string {
  return `${line.level}\u0000${line.tag}\u0000${line.message}`;
}

/** Folds runs of identical consecutive lines, the way Emu's log view does. */
export function groupRepeats(lines: LogLine[]): LogGroup[] {
  const groups: LogGroup[] = [];
  for (const line of lines) {
    const key = groupKey(line);
    const last = groups[groups.length - 1];
    if (last && last.key === key) {
      last.lines.push(line);
      last.count += 1;
      continue;
    }
    groups.push({
      key,
      tag: line.tag,
      level: line.level,
      message: line.message,
      time: line.time,
      lines: [line],
      count: 1,
      repeated: false
    });
  }
  for (const group of groups) group.repeated = group.count > 1;
  return groups;
}

export type LogAggregate = {
  /** `tag:unit` bucket the numbers were collected from. */
  key: string;
  tag: string;
  unit: string;
  avg: number;
  min: number;
  max: number;
  count: number;
  /** Ready-to-render `avg=… min=… max=… count=…` string. */
  text: string;
};

const NUMBER = /(-?\d+(?:\.\d+)?)\s*(ms|us|ns|fps|kb|mb|gb|b|%|px)?/gi;

type Sample = { value: number; unit: string; tag: string };

function collectSamples(lines: LogLine[]): Sample[] {
  const samples: Sample[] = [];
  for (const line of lines) {
    NUMBER.lastIndex = 0;
    let match = NUMBER.exec(line.message);
    while (match !== null) {
      const unit = (match[2] ?? '').toLowerCase();
      // Bare numbers are noise (pids, versions); only unit-carrying values are
      // aggregated, which keeps `avg=` meaningful instead of an average of ids.
      if (unit !== '') samples.push({ value: Number(match[1]), unit, tag: line.tag || '—' });
      match = NUMBER.exec(line.message);
    }
  }
  return samples;
}

function round(value: number): number {
  return Math.abs(value) >= 100 ? Math.round(value) : Math.round(value * 100) / 100;
}

export function formatAggregate(tag: string, unit: string, values: number[]): LogAggregate {
  const sum = values.reduce((total, value) => total + value, 0);
  const avg = sum / values.length;
  const min = Math.min(...values);
  const max = Math.max(...values);
  const text = `${tag}  avg=${round(avg)}${unit}  min=${round(min)}${unit}  max=${round(max)}${unit}  count=${values.length}`;
  return { key: `${tag}:${unit}`, tag, unit, avg: round(avg), min: round(min), max: round(max), count: values.length, text };
}

/** Aggregates the most populated `tag:unit` bucket. Null when nothing to add. */
export function aggregate(lines: LogLine[]): LogAggregate | null {
  const samples = collectSamples(lines);
  if (samples.length < 2) return null;
  const buckets = new Map<string, number[]>();
  for (const sample of samples) {
    const key = `${sample.tag}:${sample.unit}`;
    const bucket = buckets.get(key);
    if (bucket) bucket.push(sample.value);
    else buckets.set(key, [sample.value]);
  }
  let best: { key: string; values: number[] } | null = null;
  for (const [key, values] of buckets) {
    if (!best || values.length > best.values.length) best = { key, values };
  }
  if (!best) return null;
  const split = best.key.lastIndexOf(':');
  return formatAggregate(best.key.slice(0, split), best.key.slice(split + 1), best.values);
}

export type LogCrash = {
  id: string;
  /** Index of the group that starts the throwable. */
  index: number;
  time: string;
  tag: string;
  exception: string;
  /** Consumed frames, blank lines removed. */
  stack: LogLine[];
  frames: number;
};

/** Dotted class name, so a bare `EXCEPTION` banner word is not a class. */
const THROWABLE = /\b((?:[A-Za-z_$][\w$]*\.)*[A-Za-z_$][\w$]*(?:Exception|Error|Throwable))\b/;
const FATAL = /\bFATAL EXCEPTION\b/;
const FRAME = /^\s+(at\s|\.\.\.\s*\d+\s+more|Caused by:)/;
const MAX_STACK = 200;

/** Finds throwables and folds the following frames into a collapsed stack. */
export function findCrashes(lines: LogLine[]): LogCrash[] {
  const crashes: LogCrash[] = [];
  let index = 0;
  while (index < lines.length) {
    const line = lines[index];
    if (!isKnownLevel(line.level) || (line.level !== 'E' && line.level !== 'F')) {
      index += 1;
      continue;
    }
    const head = line.message || line.raw;
    const fatal = FATAL.test(head);
    const named = THROWABLE.exec(head);
    if (!fatal && !named) {
      index += 1;
      continue;
    }
    // A dump keeps the tag of its header line (AndroidRuntime, the app tag…),
    // so the fold follows the tag and stops at the first foreign line or at the
    // next banner. That is what keeps the NPE below inside the same crash
    // instead of being reported as a second one.
    const stack: LogLine[] = [];
    let cursor = index + 1;
    while (cursor < lines.length && stack.length < MAX_STACK) {
      const next = lines[cursor];
      if (next.tag !== line.tag || FATAL.test(next.message || next.raw)) break;
      stack.push(next);
      cursor += 1;
    }
    let exception = named ? named[1] : '';
    if (!exception) {
      for (const frame of stack) {
        const inner = THROWABLE.exec(frame.message || frame.raw);
        if (inner) {
          exception = inner[1];
          break;
        }
      }
    }
    if (!exception) exception = head.replace(/\s+/g, ' ').trim().slice(0, 120);
    crashes.push({
      id: `crash-${index}`,
      index,
      time: line.time,
      tag: line.tag,
      exception,
      stack,
      frames: stack.filter((frame) => /^\s+at\s/.test(frame.raw) || /^\s+at\s/.test(frame.message)).length
    });
    index = cursor;
  }
  return crashes;
}

export type FoldedLog = {
  groups: LogGroup[];
  aggregate: LogAggregate | null;
  crashes: LogCrash[];
  /** Group indexes that start a throwable, so the UI can collapse them. */
  crashAt: Record<number, LogCrash>;
};

export function foldLog(lines: LogLine[]): FoldedLog {
  const groups = groupRepeats(lines);
  const crashes = findCrashes(lines);
  const crashAt: Record<number, LogCrash> = {};
  for (const crash of crashes) {
    let index = 0;
    for (let i = 0; i < groups.length; i += 1) {
      index += groups[i].count;
      if (index > crash.index) {
        crashAt[i] = crash;
        break;
      }
    }
  }
  return { groups, aggregate: aggregate(lines), crashes, crashAt };
}

/** Severity rank; the toolbar presets read "Verbose (V+)", "Debug (D+)", …
    so a selection keeps itself and everything more severe, exactly like
    `adb logcat *:I`. Fatal outranks Error, which is why "Error (E+)" has to
    keep both E and F lines. */
const LEVEL_RANK: Record<string, number> = { V: 0, D: 1, I: 2, W: 3, E: 4, F: 5 };

/** Level filter used by the toolbar; '' means "all levels". */
export function matchesLevel(line: LogLine, level: string): boolean {
  if (!level) return true;
  const wanted = LEVEL_RANK[level];
  if (wanted === undefined) return line.level === level;
  const actual = LEVEL_RANK[line.level];
  return actual === undefined ? true : actual >= wanted;
}

export function matchesText(line: LogLine, query: string): boolean {
  if (!query) return true;
  const needle = query.toLowerCase();
  return (
    line.message.toLowerCase().includes(needle) ||
    line.tag.toLowerCase().includes(needle) ||
    line.raw.toLowerCase().includes(needle)
  );
}