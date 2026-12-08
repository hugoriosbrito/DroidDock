/* HAR 1.2 export + cURL rendering for the Network inspector.
   `ProxyRequest` comes straight from the Rust capture buffer; these helpers only
   reshape it, they never talk to the device. */

import type { ProxyRequest } from './types';

export type HarHeader = { name: string; value: string };
export type HarQuery = { name: string; value: string };

export type HarEntry = {
  startedDateTime: string;
  time: number;
  request: {
    method: string;
    url: string;
    httpVersion: string;
    cookies: unknown[];
    headers: HarHeader[];
    queryString: HarQuery[];
    postData?: { mimeType: string; text: string };
    headersSize: number;
    bodySize: number;
  };
  response: {
    status: number;
    statusText: string;
    httpVersion: string;
    cookies: unknown[];
    headers: HarHeader[];
    content: { size: number; mimeType: string; text?: string; comment?: string };
    redirectURL: string;
    headersSize: number;
    bodySize: number;
  };
  cache: Record<string, unknown>;
  timings: { send: number; wait: number; receive: number };
  comment?: string;
  serverIPAddress?: string;
};

export type HarFile = {
  log: { version: '1.2'; creator: { name: string; version: string }; entries: HarEntry[] };
};

const DEFAULT_CREATOR = { name: 'DroidDock', version: '0.2.0' };

/** Headers that describe a single connection and must not be replayed. */
const HOP_BY_HOP = ['content-length', 'connection', 'host', 'accept-encoding', 'proxy-connection'];

export function headerValue(headers: HarHeader[], name: string): string {
  const wanted = name.toLowerCase();
  const found = headers.find((header) => header.name.toLowerCase() === wanted);
  return found ? found.value : '';
}

/** Captured URLs can hold a stray `%`; one bad escape must not kill the export. */
function safeDecode(value: string): string {
  try {
    return decodeURIComponent(value);
  } catch {
    return value;
  }
}

export function parseQueryString(url: string): HarQuery[] {
  const index = url.indexOf('?');
  if (index < 0) return [];
  const query = url.slice(index + 1).split('#')[0];
  if (!query) return [];
  return query.split('&').filter(Boolean).map((pair) => {
    const split = pair.indexOf('=');
    if (split < 0) return { name: safeDecode(pair), value: '' };
    return { name: safeDecode(pair.slice(0, split)), value: safeDecode(pair.slice(split + 1)) };
  });
}

const MIME_BY_EXTENSION: Record<string, string> = {
  json: 'application/json',
  html: 'text/html',
  htm: 'text/html',
  xml: 'application/xml',
  txt: 'text/plain',
  js: 'application/javascript',
  css: 'text/css',
  png: 'image/png',
  jpg: 'image/jpeg',
  jpeg: 'image/jpeg',
  gif: 'image/gif',
  webp: 'image/webp',
  svg: 'image/svg+xml',
  pb: 'application/x-protobuf',
  jpg_: 'image/jpeg'
};

/** Content-Type wins; otherwise the extension is a best-effort guess. */
export function guessMime(headers: HarHeader[], url: string): string {
  const declared = headerValue(headers, 'content-type');
  if (declared) return declared.split(';')[0].trim();
  const path = url.split('?')[0].split('#')[0];
  const dot = path.lastIndexOf('.');
  if (dot < 0) return 'application/octet-stream';
  const extension = path.slice(dot + 1).toLowerCase();
  return MIME_BY_EXTENSION[extension] ?? 'application/octet-stream';
}

export function toHarEntry(entry: ProxyRequest): HarEntry {
  const requestHeaders: HarHeader[] = entry.requestHeaders.map(([name, value]) => ({ name, value }));
  const responseHeaders: HarHeader[] = entry.responseHeaders.map(([name, value]) => ({ name, value }));
  const compressed = (entry as { bodyCompressed?: boolean }).bodyCompressed === true;
  const mimeType = guessMime(responseHeaders, entry.url);
  const hasRequestBody = entry.requestBody.length > 0 && entry.method !== 'GET' && entry.method !== 'HEAD';
  const out: HarEntry = {
    startedDateTime: entry.startedAt,
    time: entry.durationMs,
    request: {
      method: entry.method,
      url: entry.url,
      httpVersion: 'HTTP/1.1',
      cookies: [],
      headers: requestHeaders,
      queryString: parseQueryString(entry.url),
      headersSize: -1,
      bodySize: entry.requestBytes
    },
    response: {
      status: entry.status,
      statusText: entry.statusText,
      httpVersion: 'HTTP/1.1',
      cookies: [],
      headers: responseHeaders,
      content: { size: entry.responseBytes, mimeType },
      redirectURL: headerValue(responseHeaders, 'location'),
      headersSize: -1,
      bodySize: entry.responseBytes
    },
    cache: {},
    timings: { send: 0, wait: entry.durationMs, receive: 0 }
  };
  if (hasRequestBody) out.request.postData = { mimeType: guessMime(requestHeaders, entry.url), text: entry.requestBody };
  if (compressed) {
    // A compressed body is stored verbatim; saying "text" here would hand the
    // reader bytes that are not what the header promised.
    out.response.content.comment = 'body stored compressed (no inflation on capture)';
  } else if (entry.responseBody.length > 0) {
    out.response.content.text = entry.responseBody;
  }
  if (entry.tlsError) out.comment = `TLS interception failed: ${entry.tlsError}`;
  if (entry.host) out.serverIPAddress = entry.host;
  return out;
}

export function toHar(entries: ProxyRequest[], creator = DEFAULT_CREATOR): HarFile {
  return {
    log: {
      version: '1.2',
      creator: { name: creator.name, version: creator.version },
      entries: entries.map(toHarEntry)
    }
  };
}

/** Structural check used by the export path and the tests; never throws. */
export function validateHar(value: unknown): string[] {
  const problems: string[] = [];
  if (typeof value !== 'object' || value === null) return ['value is not an object'];
  const log = (value as { log?: unknown }).log;
  if (typeof log !== 'object' || log === null) return ['missing log'];
  const record = log as Record<string, unknown>;
  if (record.version !== '1.2') problems.push('log.version is not 1.2');
  const creator = record.creator as { name?: unknown; version?: unknown } | undefined;
  if (!creator || typeof creator.name !== 'string' || typeof creator.version !== 'string') {
    problems.push('log.creator is incomplete');
  }
  const entries = record.entries;
  if (!Array.isArray(entries)) {
    problems.push('log.entries is not an array');
    return problems;
  }
  entries.forEach((raw, index) => {
    const where = `entries[${index}]`;
    if (typeof raw !== 'object' || raw === null) {
      problems.push(`${where} is not an object`);
      return;
    }
    const entry = raw as Record<string, unknown>;
    if (typeof entry.startedDateTime !== 'string') problems.push(`${where}.startedDateTime missing`);
    if (typeof entry.time !== 'number') problems.push(`${where}.time is not a number`);
    const request = entry.request as Record<string, unknown> | undefined;
    if (!request || typeof request.url !== 'string' || typeof request.method !== 'string') {
      problems.push(`${where}.request is incomplete`);
    }
    const response = entry.response as Record<string, unknown> | undefined;
    if (!response || typeof response.status !== 'number') problems.push(`${where}.response.status missing`);
    const timings = entry.timings as Record<string, unknown> | undefined;
    if (!timings || typeof timings.wait !== 'number') problems.push(`${where}.timings.wait missing`);
  });
  return problems;
}

/** POSIX single-quote escaping, so a body with an apostrophe still replays. */
function shellQuote(value: string): string {
  return `'${value.split("'").join("'\\''")}'`;
}

export function toCurl(entry: HarEntry): string {
  const parts = ['curl', `--request ${entry.request.method}`, shellQuote(entry.request.url)];
  for (const header of entry.request.headers) {
    if (HOP_BY_HOP.includes(header.name.toLowerCase())) continue;
    parts.push(`--header ${shellQuote(`${header.name}: ${header.value}`)}`);
  }
  const post = entry.request.postData;
  if (post && entry.request.method !== 'GET' && entry.request.method !== 'HEAD') {
    parts.push(`--data-raw ${shellQuote(post.text)}`);
  }
  return parts.join(' \\\n  ');
}