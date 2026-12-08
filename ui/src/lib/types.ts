/* Shared types for the Emu-parity workspace.
   Field names mirror the Rust command payloads 1:1 (camelCase on the wire). */

export type Device = { serial: string; state: string; model: string; transport: string };
export type Avd = { name: string; device: string; target: string; abi: string; path: string };

/** One `avdmanager list device` entry: `id` is the value `-d` accepts. */
export type DeviceProfile = { id: string; name: string; oem: string; tag: string; category: string };
export type SdkStatus = { found: boolean; root: string; avdmanager: boolean; emulator: boolean; sdkmanager: boolean };
export type DeviceInfo = {
  serial: string;
  model: string;
  androidVersion: string;
  sdk: string;
  resolution: string;
  /** Panel refresh rate in Hz, read from `dumpsys display`. */
  refreshRate?: number;
  batteryLevel?: number;
  charging: boolean;
};
export type Geometry = { width: number; height: number; rotation: number };
/** Render choices the app actually forwards. 'auto' means "let SDL3 decide":
    scrcpy documents `--render-driver` as a hint, so naming a backend here would
    promise something the app cannot guarantee. Every named value below starts a
    real session on this platform (measured); `opengles` and `metal` do not exist
    here and made scrcpy abort, so they are not offered. */
export type RenderDriver =
  | 'auto'
  | 'direct3d11'
  | 'direct3d12'
  | 'vulkan'
  | 'opengl'
  | 'opengles2'
  | 'gpu'
  | 'software';
export type RenderFit = 'auto' | 'letterbox' | 'stretched' | 'unscaled';
export type PointerMode = 'auto' | 'disabled' | 'sdk' | 'uhid' | 'aoa';
export type GamepadMode = 'auto' | 'disabled' | 'uhid' | 'aoa';
export type FloatCorner = 'top-right' | 'bottom-right' | 'top-left' | 'bottom-left';

export type MirrorOptions = {
  /** Longest encoded side, in pixels. `0` keeps the device's native resolution;
      `-1` fits the frame to the displayed mirror window (default) and is
      resolved at start by `resolveOptions`. */
  maxSize: number;
  /** `0` sends no `--max-fps`, so the device keeps its own refresh rate. */
  maxFps: number;
  bitrate: string;
  codec: string;
  audio: boolean;
  borderless: boolean;
  control: boolean;
  clipboard: boolean;
  stayAwake: boolean;
  showTouches: boolean;
  keyboardUhid: boolean;
  alwaysOnTop: boolean;
  /* ---------------------------------------------------------- rendering */
  renderDriver: RenderDriver;
  renderFit: RenderFit;
  /* ----------------------------------------------------- input forwarding */
  mouseMode: PointerMode;
  keyboardMode: PointerMode | 'auto';
  gamepadMode: GamepadMode;
  /** scrcpy's `xxxx[:xxxx]` binding string; empty keeps scrcpy's default. */
  mouseBind: string;
  /** Off adds `--no-mouse-hover`. */
  mouseHover: boolean;
  /* ------------------------------------------------------ floating window */
  floating: boolean;
  /** Desktop geometry of the floating window, in physical pixels. scrcpy only
      reads these at launch, so a position preset is applied either by
      restarting the session or by `float_window` on the live HWND. */
  floatX: number;
  floatY: number;
  floatWidth: number;
  floatHeight: number;
  /** Percent, 35..100. Already a live Win32 call, never a scrcpy flag. */
  floatOpacity: number;
  /** Which corner preset produced `floatX/floatY`. Kept in the options so the
      rail can show the choice and recompute the rectangle when the device
      rotates; Rust ignores both fields. */
  floatCorner: FloatCorner;
  /** Share of the desktop height the floating window takes. */
  floatScale: number;
};

export type MirrorMode = 'emulator-grpc' | 'scrcpy-h264' | 'embedded-hwnd';

export type MirrorStreamInfo = {
  wsUrl: string;
  mode: MirrorMode | (string & {});
  width: number;
  height: number;
  note?: string;
};

export type MirrorTelemetry = {
  fps: number;
  renderer: string;
  running: boolean;
  owner?: string;
};

export type LaunchedSession = {
  requested: number;
  applied: number;
  renderDriver?: RenderDriver;
  renderFit?: RenderFit;
};

export type FloatGeometry = { x: number; y: number; width: number; height: number; opacity: number };
/** What the live float tweak actually managed: `layered` is false when the
    window refused WS_EX_LAYERED, which is the only case where the opacity
    slider moves without any visible effect. */
export type FloatApplied = { moved: boolean; opacity: number; layered: boolean };

/** State of the rolling replay buffer, as reported by the device. */
export type ReplayStatus = {
  running: boolean;
  serial: string;
  seconds: number;
  segmentSeconds: number;
  segments: number;
  capacity: number;
  size: string;
  elapsed: number;
  lastError: string;
  outputDir: string;
  ffmpeg: string;
};

/** A saved replay, measured with ffprobe on the file that landed on disk. */
export type ReplayClip = { path: string; seconds: number; bytes: number; segments: number; note: string };
export type Bounds = { x: number; y: number; width: number; height: number; visible: boolean; rounded: boolean };
export type LogItem = { timestamp: string; level: string; message: string };
export type StudioBootstrap = { serial: string; options: MirrorOptions };
export type AppLog = { timestamp: string; level: string; message: string };
export type NoticeTone = 'info' | 'success' | 'warn' | 'error';
export type Notice = { tone: NoticeTone; text: string } | null;
export type ToastItem = { id: number; tone: NoticeTone; text: string };

/* ---------------------------------------------------------------- routing */

/** The seven workspace sections that own the sidebar. */
export type Workspace = 'devices' | 'catalog' | 'live' | 'apps' | 'logcat' | 'intents' | 'design';

/** The seven tabs that live on every device. */
export type DeviceTab =
  | 'files'
  | 'network'
  | 'snapshots'
  | 'controls'
  | 'performance'
  | 'accessibility'
  | 'bugs';

/** Android Auto is a device panel next to the tab strip, not a ninth tab. */
export type DevicePage = Workspace | DeviceTab | 'androidauto';

/** Every page the shell can render, sidebar sections included. */
export type Page = 'devices' | 'catalog' | DevicePage;

export type ViewProps = {
  /** Serial of the selected device; empty string when nothing is connected. */
  serial: string;
  device: Device | null;
  info: DeviceInfo | null;
  /** Device pages need a live scrcpy session to show anything. */
  mirroring: boolean;
  /** False when kept mounted in background cache while another view is active. */
  isActive?: boolean;
  /** Pushes a transient banner into the shell. */
  notify: (tone: NoticeTone, text: string) => void;
  /** Lets a tab deep-link into another device page. */
  goTo: (page: Page) => void;
  /** Re-reads `adb devices` (used after installs and Wi-Fi connects). */
  refreshDevices: () => void;
};

/* --------------------------------------------------------------- packages */

export type PkgInfo = { package: string; label: string; system: boolean; path: string; versionCode: string };
export type PkgDetail = {
  package: string;
  versionName: string;
  versionCode: string;
  minSdk: string;
  targetSdk: string;
  signer: string;
  firstInstall: string;
  lastUpdate: string;
  system: boolean;
  permissions: string[];
  activities: string[];
  services: string[];
  receivers: string[];
  path: string;
  note?: string;
};

/* --------------------------------------------------------- files and data */

export type FsEntry = { name: string; path: string; dir: boolean; size: number; mode: string; modified: string; link?: string };
export type FsStorage = {
  totalBytes: number;
  freeBytes: number;
  usedBytes: number;
  sdcardTotalBytes: number;
  sdcardFreeBytes: number;
  note?: string;
};

/* -------------------------------------------------------------- snapshots */

export type Snapshot = { name: string; note: string };

/* ------------------------------------------------------------ performance */

export type PerfSample = {
  fps: number;
  jankyFrames: number;
  totalFrames: number;
  p50: number;
  p90: number;
  p99: number;
  cpuPercent: number;
  memTotalKb: number;
  memFreeKb: number;
  top: { name: string; cpu: string; mem: string }[];
  note?: string;
};

/* ------------------------------------------------------------ device state */

export type BatteryState = {
  level: number;
  status: string;
  charging: boolean;
  health: string;
  temperature: number;
  saver: boolean;
  overheated: boolean;
  present: boolean;
};

export type ConnectivityState = {
  airplaneMode: boolean;
  wifi: boolean;
  mobileData: boolean;
  bluetooth: boolean;
  location: boolean;
  wifiSsid?: string;
};

export type LiveTelemetry = {
  battery: BatteryState;
  connectivity: ConnectivityState;
};

export type CellularState = {
  network: string;
  voiceState: string;
  dataState: string;
  signal: string;
  operator: string;
};

export type SensorState = { sensors: { name: string; vendor: string; value: string }[]; note?: string };

export type DisplayState = {
  width: number;
  height: number;
  density: number;
  rotation: number;
  refreshRate: number;
  fontScale: number;
  darkTheme: boolean;
  locale: string;
  timezone: string;
  showTouches: boolean;
  demoMode: boolean;
  statusBarDemo: boolean;
};

/* ------------------------------------------------------------ catalog (SDK) */

export type CatalogImage = {
  path: string;
  api: string;
  variant: string;
  abi: string;
  state: 'installed' | 'available' | 'downloading';
  bytes: number;
  desc: string;
};

export type Catalog = {
  available: number;
  installed: number;
  variants: number;
  installedBytes: number;
  apis: string[];
  variantNames: string[];
  abis: string[];
  images: CatalogImage[];
  parseError?: string;
};

export type EmulatorInfo = {
  version: string;
  path: string;
  revision: string;
  installed: boolean;
  note?: string;
};

export type CatalogInstallStatus = {
  running: boolean;
  image: string;
  progress: number;
  lastLine: string;
  finished: boolean;
  ok: boolean;
  log: string[];
};

/* ---------------------------------------------------------- network proxy */

export type ProxyRequest = {
  id: number;
  method: string;
  url: string;
  host: string;
  scheme: string;
  status: number;
  statusText: string;
  requestHeaders: [string, string][];
  responseHeaders: [string, string][];
  requestBody: string;
  responseBody: string;
  requestBytes: number;
  responseBytes: number;
  https: boolean;
  tlsError?: string;
  startedAt: string;
  durationMs: number;
};

export type ProxyRequestSummary = {
  id: number;
  method: string;
  url: string;
  host: string;
  scheme: string;
  status: number;
  statusText: string;
  requestBytes: number;
  responseBytes: number;
  https: boolean;
  tlsError?: string;
  startedAt: string;
  durationMs: number;
};

export type ProxyStatus = {
  running: boolean;
  port: number;
  captured: number;
  caPath: string;
  caFingerprint: string;
  caInstalledSerial?: string;
  note?: string;
};

export type ProxyCaResult = { ok: boolean; detail: string; caPath: string; fingerprint: string; action?: string };

/* -------------------------------------------------------------------- MCP */

export type McpTool = { name: string; description: string; inputSchema: Record<string, unknown> };
export type McpStatus = {
  running: boolean;
  port: number;
  tools: number;
  endpoint: string;
  requests?: number;
  uptimeSeconds?: number;
  authRequired?: boolean;
  errors?: string[];
  note?: string;
};

export type DetectedAgent = {
  id: string;
  name: string;
  detected: boolean;
  mcpConnected: boolean;
  skillInstalled: boolean;
  configPath: string;
  skillPath: string;
};

export type AgentInstallResult = {
  agent: DetectedAgent;
  mcpChanged: boolean;
  skillChanged: boolean;
  message: string;
};

/* ------------------------------------------------------------- bug bundle */

export type BugBundle = {
  path: string;
  members: string[];
  seconds: number;
  bytes: number;
  note?: string;
};

/* ------------------------------------------------------------ accessibility */

export type A11yNode = {
  id: string;
  text: string;
  contentDesc: string;
  className: string;
  package: string;
  resourceId: string;
  bounds: string;
  clickable: boolean;
  enabled: boolean;
  focusable: boolean;
  checkable: boolean;
  checked: boolean;
  scrollable: boolean;
  editable: boolean;
  selected: boolean;
  important: boolean;
  depth: number;
};

export type A11ySeverity = 'critical' | 'serious' | 'moderate' | 'minor' | 'info';
export type A11yWcag = 'A' | 'AA' | 'AAA';
export type A11yFinding = {
  id: string;
  rule: string;
  detector: string;
  title: string;
  description: string;
  severity: A11ySeverity;
  wcag: A11yWcag;
  criterion: string;
  nodeId: string;
  bounds: string;
  snippet: string;
  value?: string;
  suggestion: string;
};
export type A11yReport = {
  serial: string;
  screen: string;
  nodeCount: number;
  detectors: number;
  checks: number;
  findings: A11yFinding[];
  contrastSamples: number;
  generatedAt: string;
  note?: string;
};
