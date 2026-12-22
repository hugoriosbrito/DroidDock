import { DecodeGate } from '../lib/decodeGate';

export type WorkerInMessage =
  | { type: 'init'; canvas: OffscreenCanvas; wsUrl: string }
  | { type: 'send'; payload: string };

export type WorkerOutMessage =
  | { type: 'geometry'; width: number; height: number }
  | { type: 'fps'; fps: number }
  | { type: 'frame-ready' }
  | { type: 'closed'; code?: number; reason?: string }
  | { type: 'error'; message: string };

type WorkerGlobal = {
  postMessage: (message: WorkerOutMessage) => void;
  onmessage: ((event: MessageEvent<WorkerInMessage>) => void) | null;
  requestAnimationFrame?: (cb: (time: number) => void) => number;
};

const workerSelf = globalThis as unknown as WorkerGlobal;
const KEYFRAME_REQUEST = JSON.stringify({ type: 'keyframe' });
const DEFAULT_CODEC = 'avc1.640028';

type PendingRawFrame = {
  pixelFormat: number;
  width: number;
  height: number;
  buffer: ArrayBuffer;
};

type GlState = {
  gl: WebGL2RenderingContext;
  program: WebGLProgram;
  texture: WebGLTexture;
  texWidth: number;
  texHeight: number;
  texFormat: number;
};

const gate = new DecodeGate();
let canvas: OffscreenCanvas | null = null;
let glState: GlState | null = null;
let ctx2d: OffscreenCanvasRenderingContext2D | null = null;
let ws: WebSocket | null = null;
let decoder: VideoDecoder | null = null;

let streamCodec = DEFAULT_CODEC;
let configuredWidth = 0;
let configuredHeight = 0;
let configAnnexB: Uint8Array<ArrayBuffer> | null = null;

let canvasWidth = 0;
let canvasHeight = 0;
let firstFrameSent = false;
let renderedFrames = 0;

let pendingVideoFrame: VideoFrame | null = null;
let pendingRawFrame: PendingRawFrame | null = null;
let renderScheduled = false;

let rgbExpandScratch: Uint8ClampedArray<ArrayBuffer> | null = null;
let pendingSends: string[] = [];

function initWebGl2(target: OffscreenCanvas): GlState | null {
  try {
    const gl = target.getContext('webgl2', {
      alpha: false,
      antialias: false,
      depth: false,
      stencil: false,
      desynchronized: true,
      preserveDrawingBuffer: false,
      powerPreference: 'high-performance'
    });
    if (!gl) return null;

    const vsSrc = `#version 300 es
      const vec2 POS[4] = vec2[4](
        vec2(-1.0, -1.0),
        vec2( 1.0, -1.0),
        vec2(-1.0,  1.0),
        vec2( 1.0,  1.0)
      );
      const vec2 UV[4] = vec2[4](
        vec2(0.0, 1.0),
        vec2(1.0, 1.0),
        vec2(0.0, 0.0),
        vec2(1.0, 0.0)
      );
      out vec2 vUv;
      void main() {
        vUv = UV[gl_VertexID];
        gl_Position = vec4(POS[gl_VertexID], 0.0, 1.0);
      }`;

    const fsSrc = `#version 300 es
      precision mediump float;
      uniform sampler2D uTex;
      in vec2 vUv;
      out vec4 fragColor;
      void main() {
        fragColor = vec4(texture(uTex, vUv).rgb, 1.0);
      }`;

    const compile = (type: number, source: string): WebGLShader | null => {
      const sh = gl.createShader(type);
      if (!sh) return null;
      gl.shaderSource(sh, source);
      gl.compileShader(sh);
      if (!gl.getShaderParameter(sh, gl.COMPILE_STATUS)) {
        gl.deleteShader(sh);
        return null;
      }
      return sh;
    };

    const vs = compile(gl.VERTEX_SHADER, vsSrc);
    const fs = compile(gl.FRAGMENT_SHADER, fsSrc);
    if (!vs || !fs) {
      if (vs) gl.deleteShader(vs);
      if (fs) gl.deleteShader(fs);
      return null;
    }

    const program = gl.createProgram();
    if (!program) return null;
    gl.attachShader(program, vs);
    gl.attachShader(program, fs);
    gl.linkProgram(program);
    gl.deleteShader(vs);
    gl.deleteShader(fs);
    if (!gl.getProgramParameter(program, gl.LINK_STATUS)) {
      gl.deleteProgram(program);
      return null;
    }

    const texture = gl.createTexture();
    if (!texture) {
      gl.deleteProgram(program);
      return null;
    }

    gl.useProgram(program);
    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D, texture);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
    gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);

    const loc = gl.getUniformLocation(program, 'uTex');
    if (loc) gl.uniform1i(loc, 0);

    return { gl, program, texture, texWidth: 0, texHeight: 0, texFormat: 0 };
  } catch {
    return null;
  }
}

function hexByte(value: number): string {
  return (value & 0xff).toString(16).padStart(2, '0');
}

type AnnexBScan = {
  spsCodec: string | null;
  hasSps: boolean;
  hasIdr: boolean;
  hasSlice: boolean;
};

function scanAnnexB(bytes: Uint8Array): AnnexBScan {
  let spsCodec: string | null = null;
  let hasSps = false;
  let hasIdr = false;
  let hasSlice = false;
  const len = bytes.length;
  let i = 0;

  while (i + 3 < len) {
    let nalStart = -1;
    if (bytes[i] === 0 && bytes[i + 1] === 0) {
      if (bytes[i + 2] === 1) {
        nalStart = i + 3;
      } else if (bytes[i + 2] === 0 && i + 4 <= len && bytes[i + 3] === 1) {
        nalStart = i + 4;
      }
    }
    if (nalStart < 0 || nalStart >= len) {
      i += 1;
      continue;
    }

    const nalType = bytes[nalStart] & 0x1f;
    if (nalType === 7) {
      hasSps = true;
      if (!spsCodec && nalStart + 3 < len) {
        const profile = bytes[nalStart + 1];
        const compat = bytes[nalStart + 2];
        const level = bytes[nalStart + 3];
        spsCodec = `avc1.${hexByte(profile)}${hexByte(compat)}${hexByte(level)}`;
      }
    } else if (nalType === 5) {
      hasIdr = true;
      hasSlice = true;
    } else if (nalType === 1) {
      hasSlice = true;
    }

    i = nalStart + 1;
  }

  return { spsCodec, hasSps, hasIdr, hasSlice };
}

function updateCanvasGeometry(width: number, height: number): void {
  if (!canvas || width < 1 || height < 1) return;
  if (canvasWidth === width && canvasHeight === height) return;
  canvasWidth = width;
  canvasHeight = height;
  canvas.width = width;
  canvas.height = height;
  if (glState) {
    glState.gl.viewport(0, 0, width, height);
  }
  workerSelf.postMessage({ type: 'geometry', width, height });
}

function markFrameRendered(): void {
  renderedFrames += 1;
  if (!firstFrameSent) {
    firstFrameSent = true;
    workerSelf.postMessage({ type: 'frame-ready' });
  }
}

function paintVideoFrame(frame: VideoFrame): void {
  try {
    if (!canvas) return;
    const fw = frame.displayWidth || frame.codedWidth;
    const fh = frame.displayHeight || frame.codedHeight;
    updateCanvasGeometry(fw, fh);

    if (glState) {
      const { gl, texture } = glState;
      gl.bindTexture(gl.TEXTURE_2D, texture);
      gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, frame);
      glState.texWidth = fw;
      glState.texHeight = fh;
      glState.texFormat = gl.RGBA;
      gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
      markFrameRendered();
    } else if (ctx2d) {
      ctx2d.drawImage(frame, 0, 0, canvas.width, canvas.height);
      markFrameRendered();
    }
  } finally {
    frame.close();
  }
}

function paintRawFrame(item: PendingRawFrame): void {
  const { pixelFormat, width, height, buffer } = item;
  const pixelCount = width * height;
  updateCanvasGeometry(width, height);

  if (glState) {
    const { gl, texture } = glState;
    const isRgb = pixelFormat === 1;
    const needed = pixelCount * (isRgb ? 3 : 4);
    if (buffer.byteLength < 10 + needed) return;
    const src = new Uint8Array(buffer, 10, needed);
    const fmt = isRgb ? gl.RGB : gl.RGBA;
    gl.bindTexture(gl.TEXTURE_2D, texture);
    if (glState.texWidth === width && glState.texHeight === height && glState.texFormat === fmt) {
      gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, width, height, fmt, gl.UNSIGNED_BYTE, src);
    } else {
      gl.texImage2D(gl.TEXTURE_2D, 0, fmt, width, height, 0, fmt, gl.UNSIGNED_BYTE, src);
      glState.texWidth = width;
      glState.texHeight = height;
      glState.texFormat = fmt;
    }
    gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
    markFrameRendered();
    return;
  }

  if (!ctx2d) return;
  if (pixelFormat === 0) {
    const needed = pixelCount * 4;
    if (buffer.byteLength < 10 + needed) return;
    const clamped = new Uint8ClampedArray(buffer, 10, needed);
    ctx2d.putImageData(new ImageData(clamped, width, height), 0, 0);
    markFrameRendered();
  } else if (pixelFormat === 1) {
    const needed = pixelCount * 3;
    if (buffer.byteLength < 10 + needed) return;
    const rgbaLen = pixelCount * 4;
    if (!rgbExpandScratch || rgbExpandScratch.length !== rgbaLen) {
      rgbExpandScratch = new Uint8ClampedArray(rgbaLen);
    }
    const src = new Uint8Array(buffer, 10, needed);
    const dst = rgbExpandScratch;
    for (let s = 0, d = 0; s < needed; s += 3, d += 4) {
      dst[d] = src[s];
      dst[d + 1] = src[s + 1];
      dst[d + 2] = src[s + 2];
      dst[d + 3] = 255;
    }
    ctx2d.putImageData(new ImageData(dst, width, height), 0, 0);
    markFrameRendered();
  }
}

function flushRender(): void {
  renderScheduled = false;

  if (pendingVideoFrame) {
    const frame = pendingVideoFrame;
    pendingVideoFrame = null;
    paintVideoFrame(frame);
  }
  if (pendingRawFrame) {
    const raw = pendingRawFrame;
    pendingRawFrame = null;
    paintRawFrame(raw);
  }
}

function scheduleRender(): void {
  if (renderScheduled) return;
  renderScheduled = true;
  if (typeof workerSelf.requestAnimationFrame === 'function') {
    workerSelf.requestAnimationFrame(flushRender);
  } else {
    flushRender();
  }
}

function send(payload: string): void {
  if (ws?.readyState === WebSocket.OPEN) {
    ws.send(payload);
  } else if (ws?.readyState === WebSocket.CONNECTING && pendingSends.length < 16) {
    pendingSends.push(payload);
  }
}

function closeDecoder(): void {
  if (decoder && decoder.state !== 'closed') decoder.close();
  decoder = null;
  gate.restart();
}

function decodingFailed(message: string): void {
  const wasSoftware = gate.preferSoftware;
  gate.failed();
  closeDecoder();
  if (wasSoftware) workerSelf.postMessage({ type: 'error', message });
  if (!gate.exhausted) send(KEYFRAME_REQUEST);
}

function openDecoder(width: number, height: number): VideoDecoder | null {
  if (typeof VideoDecoder === 'undefined') {
    workerSelf.postMessage({ type: 'error', message: 'WebCodecs VideoDecoder is unavailable.' });
    return null;
  }
  const next = new VideoDecoder({
    output: (frame: VideoFrame) => {
      gate.decoded();
      pendingVideoFrame?.close();
      pendingVideoFrame = frame;
      scheduleRender();
    },
    error: (error: DOMException) => {
      if (decoder === next) decodingFailed(error.message || String(error));
    }
  });
  try {
    next.configure({
      codec: streamCodec,
      codedWidth: width > 0 ? width : undefined,
      codedHeight: height > 0 ? height : undefined,
      hardwareAcceleration: gate.preferSoftware ? 'prefer-software' : 'prefer-hardware',
      optimizeForLatency: true
    });
  } catch (error) {
    workerSelf.postMessage({ type: 'error', message: String(error) });
    return null;
  }
  decoder = next;
  configuredWidth = width;
  configuredHeight = height;
  return next;
}

function handleH264Packet(buffer: ArrayBuffer, view: DataView): void {
  if (buffer.byteLength < 18) return;
  const flags = view.getUint8(1);
  const isConfig = (flags & 0x01) !== 0;
  const isKeyframeFlag = (flags & 0x02) !== 0;
  const width = view.getUint32(2, true);
  const height = view.getUint32(6, true);
  const ptsUs = Number(view.getBigUint64(10, true));

  const nalu = new Uint8Array(buffer, 18);
  if (nalu.byteLength === 0) return;

  if (width > 0 && height > 0 && canvasWidth === 0) {
    updateCanvasGeometry(width, height);
  }

  const scan = scanAnnexB(nalu);
  if (scan.spsCodec) streamCodec = scan.spsCodec;

  if (isConfig) {
    configAnnexB = nalu.slice();
    closeDecoder();
    if (!scan.hasSlice) return;
  }

  const resized = width > 0 && configuredWidth > 0 && (width !== configuredWidth || height !== configuredHeight);
  if (decoder && (decoder.state !== 'configured' || resized)) closeDecoder();

  const isKey = isKeyframeFlag || scan.hasIdr;
  const admission = gate.admit(isKey, decoder?.decodeQueueSize ?? 0);
  if (admission === 'resync') send(KEYFRAME_REQUEST);
  if (admission !== 'decode') return;

  const target = decoder ?? openDecoder(width, height);
  if (!target) return;

  let chunkData: Uint8Array<ArrayBuffer> = nalu;
  if (isKey && !scan.hasSps && configAnnexB) {
    const merged = new Uint8Array(configAnnexB.byteLength + nalu.byteLength);
    merged.set(configAnnexB, 0);
    merged.set(nalu, configAnnexB.byteLength);
    chunkData = merged;
  }

  try {
    target.decode(
      new EncodedVideoChunk({
        type: isKey ? 'key' : 'delta',
        timestamp: Number.isFinite(ptsUs) ? ptsUs : 0,
        data: chunkData
      })
    );
  } catch (error) {
    decodingFailed(String(error));
  }
}

function handleRawEmulatorFrame(buffer: ArrayBuffer, view: DataView): void {
  if (buffer.byteLength < 10) return;
  const pixelFormat = view.getUint8(1);
  const width = view.getUint32(2, true);
  const height = view.getUint32(6, true);
  if (width < 1 || height < 1) return;

  pendingRawFrame = { pixelFormat, width, height, buffer };
  scheduleRender();
}

function connectSocket(wsUrl: string): void {
  const socket = new WebSocket(wsUrl);
  socket.binaryType = 'arraybuffer';
  ws = socket;
  let delivered = false;

  socket.onopen = () => {
    for (const message of pendingSends) socket.send(message);
    pendingSends = [];
  };

  socket.onmessage = (event: MessageEvent) => {
    if (!(event.data instanceof ArrayBuffer)) return;
    const buffer = event.data;
    if (buffer.byteLength < 2) return;
    delivered = true;
    const view = new DataView(buffer);
    const kind = view.getUint8(0);
    if (kind === 0x01) {
      handleH264Packet(buffer, view);
    } else if (kind === 0x02) {
      handleRawEmulatorFrame(buffer, view);
    }
  };

  socket.onclose = (event: CloseEvent) => {
    if (ws !== socket) return;
    closeDecoder();
    if (delivered) {
      connectSocket(wsUrl);
      return;
    }
    workerSelf.postMessage({ type: 'closed', code: event.code, reason: event.reason });
  };
}

workerSelf.onmessage = (event: MessageEvent<WorkerInMessage>) => {
  const msg = event.data;
  if (msg.type === 'send') {
    send(msg.payload);
    return;
  }
  canvas = msg.canvas;
  glState = initWebGl2(canvas);
  if (!glState) {
    ctx2d = canvas.getContext('2d', { alpha: false, desynchronized: true });
    if (ctx2d) {
      ctx2d.imageSmoothingEnabled = true;
      ctx2d.imageSmoothingQuality = 'medium';
    }
  }
  setInterval(() => {
    workerSelf.postMessage({ type: 'fps', fps: renderedFrames });
    renderedFrames = 0;
  }, 1000);
  connectSocket(msg.wsUrl);
};
