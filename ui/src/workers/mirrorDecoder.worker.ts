/* Dedicated OffscreenCanvas mirror decoder & control WebSocket worker.
   Supports both:
     - 0x01: scrcpy-server Annex-B H.264 packets decoded on host GPU via WebCodecs
     - 0x02: Emulator gRPC raw RGBA8888 / RGB888 frames
   Renders through a WebGL2 zero-copy texture pipeline (`preserveDrawingBuffer`
   enabled so `captureLiveMirrorDataUrl()` stays instant) with Canvas2D fallback,
   and coalesces frames onto `requestAnimationFrame` vsync ticks for locked 60 FPS
   frame pacing and zero decode/upload backlog. */

export type WorkerInMessage =
  | { type: 'init'; canvas: OffscreenCanvas; wsUrl: string }
  | { type: 'reconnect'; wsUrl: string }
  | { type: 'send'; payload: string }
  | { type: 'stop' };

export type WorkerOutMessage =
  | { type: 'open' }
  | { type: 'geometry'; width: number; height: number }
  | { type: 'fps'; fps: number }
  | { type: 'frame-ready' }
  | { type: 'closed'; code?: number; reason?: string }
  | { type: 'error'; message: string };

type WorkerGlobal = {
  postMessage: (message: WorkerOutMessage) => void;
  onmessage: ((event: MessageEvent<WorkerInMessage>) => void) | null;
  requestAnimationFrame?: (cb: (time: number) => void) => number;
  cancelAnimationFrame?: (id: number) => void;
};

const workerSelf = globalThis as unknown as WorkerGlobal;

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

let canvas: OffscreenCanvas | null = null;
let glState: GlState | null = null;
let ctx2d: OffscreenCanvasRenderingContext2D | null = null;
let ws: WebSocket | null = null;
let decoder: VideoDecoder | null = null;

let configuredCodec = '';
let configuredWidth = 0;
let configuredHeight = 0;
let configAnnexB: Uint8Array<ArrayBuffer> | null = null;
let lastKeyframeAnnexB: Uint8Array<ArrayBuffer> | null = null;
let lastKeyframePtsUs = 0;
let lastKeyframeWidth = 0;
let lastKeyframeHeight = 0;
let forceSoftwareDecode = false;
let waitingForKeyframe = true;

let canvasWidth = 0;
let canvasHeight = 0;
let firstFrameSent = false;
let renderedFrames = 0;
let fpsTimer: ReturnType<typeof setInterval> | null = null;

/* Latest-frame vsync coalescing slots (zero intermediate upload waste). */
let pendingVideoFrame: VideoFrame | null = null;
let pendingRawFrame: PendingRawFrame | null = null;
let renderScheduled = false;
let rafHandle: number | null = null;

/* Reusable scratch buffer only used if WebGL2 is unavailable and 2D receives RGB888. */
let rgbExpandScratch: Uint8ClampedArray<ArrayBuffer> | null = null;
/* Queued control messages sent while the loopback WS is still handshaking. */
let pendingSends: string[] = [];

function initWebGl2(target: OffscreenCanvas): GlState | null {
  try {
    const gl = target.getContext('webgl2', {
      alpha: false,
      antialias: false,
      depth: false,
      stencil: false,
      desynchronized: true,
      preserveDrawingBuffer: true,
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

/** Scans Annex-B start codes (`00 00 01` / `00 00 00 01`) to extract exact
    `avc1.<PPCCLL>` profile/compat/level from SPS (NALU 7) and detect slices. */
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

function clearPendingFrames(): void {
  if (pendingVideoFrame) {
    try {
      pendingVideoFrame.close();
    } catch {
      /* ignore */
    }
    pendingVideoFrame = null;
  }
  pendingRawFrame = null;
  renderScheduled = false;
  if (rafHandle !== null && typeof workerSelf.cancelAnimationFrame === 'function') {
    workerSelf.cancelAnimationFrame(rafHandle);
    rafHandle = null;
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
  rafHandle = null;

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
    rafHandle = workerSelf.requestAnimationFrame(flushRender);
  } else {
    flushRender();
  }
}

function closeDecoder(): void {
  if (decoder) {
    try {
      if (decoder.state !== 'closed') decoder.close();
    } catch {
      /* ignore */
    }
    decoder = null;
  }
  configuredCodec = '';
  configuredWidth = 0;
  configuredHeight = 0;
  waitingForKeyframe = true;
}

function replayCachedKeyframe(): void {
  if (!decoder || decoder.state !== 'configured' || !lastKeyframeAnnexB) return;
  try {
    const chunk = new EncodedVideoChunk({
      type: 'key',
      timestamp: Number.isFinite(lastKeyframePtsUs) ? lastKeyframePtsUs : 0,
      data: lastKeyframeAnnexB
    });
    decoder.decode(chunk);
    waitingForKeyframe = false;
  } catch {
    waitingForKeyframe = true;
  }
}

function ensureDecoder(codec: string, width: number, height: number): boolean {
  if (typeof VideoDecoder === 'undefined') {
    workerSelf.postMessage({ type: 'error', message: 'WebCodecs VideoDecoder is unavailable.' });
    return false;
  }

  if (
    decoder &&
    decoder.state === 'configured' &&
    configuredCodec === codec &&
    (width <= 0 || configuredWidth === width) &&
    (height <= 0 || configuredHeight === height)
  ) {
    return true;
  }

  closeDecoder();

  try {
    decoder = new VideoDecoder({
      output: (frame: VideoFrame) => {
        if (pendingVideoFrame) {
          try {
            pendingVideoFrame.close();
          } catch {
            /* ignore */
          }
        }
        pendingVideoFrame = frame;
        scheduleRender();
      },
      error: (err: DOMException) => {
        waitingForKeyframe = true;
        if (!forceSoftwareDecode) {
          forceSoftwareDecode = true;
          const retryCodec = configuredCodec || codec || 'avc1.640028';
          const retryW = lastKeyframeWidth || configuredWidth || width;
          const retryH = lastKeyframeHeight || configuredHeight || height;
          if (ensureDecoder(retryCodec, retryW, retryH)) {
            replayCachedKeyframe();
            return;
          }
        }
        workerSelf.postMessage({ type: 'error', message: err.message || String(err) });
      }
    });

    const primaryConfig: VideoDecoderConfig = {
      codec,
      codedWidth: width > 0 ? width : undefined,
      codedHeight: height > 0 ? height : undefined,
      hardwareAcceleration: forceSoftwareDecode ? 'prefer-software' : 'prefer-hardware',
      optimizeForLatency: true
    };

    try {
      decoder.configure(primaryConfig);
      configuredCodec = codec;
    } catch {
      const fallbackCodec = codec === 'avc1.42e01f' ? 'avc1.640028' : 'avc1.42e01f';
      decoder.configure({
        codec: fallbackCodec,
        hardwareAcceleration: forceSoftwareDecode ? 'prefer-software' : 'no-preference',
        optimizeForLatency: true
      });
      configuredCodec = fallbackCodec;
    }

    configuredWidth = width;
    configuredHeight = height;
    waitingForKeyframe = true;
    return true;
  } catch (err) {
    closeDecoder();
    workerSelf.postMessage({ type: 'error', message: String(err) });
    return false;
  }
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

  if (isConfig) {
    const copy = new Uint8Array(nalu.byteLength);
    copy.set(nalu);
    configAnnexB = copy;
    const codec = scan.spsCodec || configuredCodec || 'avc1.640028';
    ensureDecoder(codec, width, height);
    if (!scan.hasSlice) return;
  }

  const isKey = isKeyframeFlag || scan.hasIdr;
  const targetCodec = scan.spsCodec || configuredCodec || 'avc1.640028';

  if (
    !decoder ||
    decoder.state !== 'configured' ||
    (width > 0 && configuredWidth > 0 && (width !== configuredWidth || height !== configuredHeight))
  ) {
    if (!isKey && !configAnnexB) return;
    if (!ensureDecoder(targetCodec, width, height)) return;
  }

  if (!decoder || decoder.state !== 'configured') return;

  if (waitingForKeyframe && !isKey) return;

  /* Zero latency accumulation: drop non-keyframe chunks if decode queue backs up. */
  if (!isKey && decoder.decodeQueueSize > 2) {
    return;
  }

  let chunkData: Uint8Array<ArrayBuffer> = nalu;
  if (isKey && !scan.hasSps && configAnnexB) {
    const merged = new Uint8Array(configAnnexB.byteLength + nalu.byteLength);
    merged.set(configAnnexB, 0);
    merged.set(nalu, configAnnexB.byteLength);
    chunkData = merged;
  }

  if (isKey) {
    const saved = new Uint8Array(chunkData.byteLength);
    saved.set(chunkData);
    lastKeyframeAnnexB = saved;
    lastKeyframePtsUs = Number.isFinite(ptsUs) ? ptsUs : 0;
    lastKeyframeWidth = width;
    lastKeyframeHeight = height;
  }

  try {
    const chunk = new EncodedVideoChunk({
      type: isKey ? 'key' : 'delta',
      timestamp: Number.isFinite(ptsUs) ? ptsUs : 0,
      data: chunkData
    });
    decoder.decode(chunk);
    waitingForKeyframe = false;
  } catch {
    waitingForKeyframe = true;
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

function stopSocketOnly(): void {
  clearPendingFrames();
  if (fpsTimer !== null) {
    clearInterval(fpsTimer);
    fpsTimer = null;
  }
  if (ws) {
    ws.onopen = null;
    ws.onmessage = null;
    ws.onerror = null;
    ws.onclose = null;
    try {
      ws.close();
    } catch {
      /* ignore */
    }
    ws = null;
  }
  pendingSends = [];
  renderedFrames = 0;
  closeDecoder();
  configAnnexB = null;
  lastKeyframeAnnexB = null;
  forceSoftwareDecode = false;
}

function connectSocket(wsUrl: string): void {
  stopSocketOnly();
  if (!wsUrl) return;

  try {
    const socket = new WebSocket(wsUrl);
    socket.binaryType = 'arraybuffer';
    ws = socket;

    fpsTimer = setInterval(() => {
      workerSelf.postMessage({ type: 'fps', fps: renderedFrames });
      renderedFrames = 0;
    }, 1000);

    socket.onopen = () => {
      workerSelf.postMessage({ type: 'open' });
      if (pendingSends.length > 0 && ws === socket && socket.readyState === WebSocket.OPEN) {
        for (const msg of pendingSends) socket.send(msg);
        pendingSends = [];
      }
    };

    socket.onmessage = (event: MessageEvent) => {
      if (!(event.data instanceof ArrayBuffer)) return;
      const buffer = event.data;
      if (buffer.byteLength < 2) return;
      const view = new DataView(buffer);
      const kind = view.getUint8(0);
      if (kind === 0x01) {
        handleH264Packet(buffer, view);
      } else if (kind === 0x02) {
        handleRawEmulatorFrame(buffer, view);
      }
    };

    socket.onerror = () => {
      workerSelf.postMessage({ type: 'error', message: 'Mirror WebSocket error.' });
    };

    socket.onclose = (event: CloseEvent) => {
      if (ws === socket) {
        if (fpsTimer !== null) {
          clearInterval(fpsTimer);
          fpsTimer = null;
        }
        workerSelf.postMessage({ type: 'closed', code: event.code, reason: event.reason });
      }
    };
  } catch (err) {
    workerSelf.postMessage({ type: 'error', message: String(err) });
  }
}

workerSelf.onmessage = (event: MessageEvent<WorkerInMessage>) => {
  const msg = event.data;
  if (!msg) return;

  switch (msg.type) {
    case 'init': {
      canvas = msg.canvas;
      glState = initWebGl2(canvas);
      if (!glState) {
        ctx2d = canvas.getContext('2d', {
          alpha: false,
          desynchronized: true
        });
        if (ctx2d) {
          ctx2d.imageSmoothingEnabled = true;
          ctx2d.imageSmoothingQuality = 'medium';
        }
      } else {
        ctx2d = null;
      }
      canvasWidth = 0;
      canvasHeight = 0;
      firstFrameSent = false;
      connectSocket(msg.wsUrl);
      break;
    }
    case 'reconnect': {
      firstFrameSent = false;
      connectSocket(msg.wsUrl);
      break;
    }
    case 'send': {
      if (ws && ws.readyState === WebSocket.OPEN) {
        ws.send(msg.payload);
      } else if (ws && ws.readyState === WebSocket.CONNECTING && pendingSends.length < 16) {
        pendingSends.push(msg.payload);
      }
      break;
    }
    case 'stop': {
      stopSocketOnly();
      if (glState) {
        try {
          glState.gl.deleteTexture(glState.texture);
          glState.gl.deleteProgram(glState.program);
        } catch {
          /* ignore */
        }
        glState = null;
      }
      canvas = null;
      ctx2d = null;
      rgbExpandScratch = null;
      break;
    }
  }
};
