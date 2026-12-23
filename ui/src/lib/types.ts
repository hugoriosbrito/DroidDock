export type Device = {
  serial: string;
  state: string;
  model: string;
  transport: string;
  identity?: string | null;
  owner?: string | null;
};
export type Avd = { name: string; device: string; target: string; abi: string; path: string };

export type DeviceProfile = { id: string; name: string; oem: string; tag: string; category: string };
export type SdkStatus = { found: boolean; root: string; avdmanager: boolean; emulator: boolean; sdkmanager: boolean };
export type DeviceInfo = {
  serial: string;
  model: string;
  androidVersion: string;
  sdk: string;
  resolution: string;
  refreshRate?: number;
  batteryLevel?: number;
  charging: boolean;
};
export type Geometry = { width: number; height: number; rotation: number };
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
  maxSize: number;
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
  renderDriver: RenderDriver;
  renderFit: RenderFit;
  mouseMode: PointerMode;
  keyboardMode: PointerMode | 'auto';
  gamepadMode: GamepadMode;
  mouseBind: string;
  mouseHover: boolean;
  floating: boolean;
  floatX: number;
  floatY: number;
  floatWidth: number;
  floatHeight: number;
  floatOpacity: number;
  floatCorner: FloatCorner;
  floatScale: number;
};

export type MirrorMode = 'emulator-grpc' | 'scrcpy-h264' | 'embedded-hwnd';

export type MirrorStreamInfo = {
  sessionId: string;
  wsUrl: string;
  mode: MirrorMode | (string & {});
  width: number;
  height: number;
  note?: string;
};

export type MirrorPhase = 'starting' | 'live' | 'reconnecting' | 'stopped';

export type MirrorSession = {
  id: string;
  owner: string;
  serial: string;
  identity: string;
  phase: MirrorPhase;
  mode: string;
  wsUrl: string | null;
  fps: number;
  width: number;
  height: number;
  reason: string | null;
};

export type NativeMirrorStarted = { sessionId: string; pid: number; command: string[]; embedded: boolean };

export type LinkPhase = 'online' | 'returning' | 'connecting' | 'waiting' | 'refused' | 'paused';

export type KnownDevice = {
  id: string;
  name: string;
  address: string | null;
  autoConnect: boolean;
  lastSeen: number;
  phase: LinkPhase;
  serials: string[];
  error: string | null;
};

export type Pairing = { address: string; serial: string | null; candidates: string[] };

export type PairingStep = { step: 'pairing' | 'connecting'; address: string };

export type BackgroundPreferences = { keepRunning: boolean };

export type AppUpdate = {
  current: string;
  phase: 'unknown' | 'checking' | 'current' | 'available' | 'downloading' | 'installing';
  version: string | null;
  size: number;
  received: number;
  checkedAt: number | null;
  failure: { step: 'check' | 'install'; reason: string } | null;
};

export type LaunchedSession = {
  requested: number;
  applied: number;
  renderDriver?: RenderDriver;
  renderFit?: RenderFit;
};

export type FloatGeometry = { x: number; y: number; width: number; height: number; opacity: number };
export type FloatApplied = { moved: boolean; opacity: number; layered: boolean };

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

export type ReplayClip = { path: string; seconds: number; bytes: number; segments: number; note: string };
export type Bounds = { x: number; y: number; width: number; height: number; visible: boolean; rounded: boolean };
export type LogItem = { timestamp: string; level: string; message: string };
export type StudioBootstrap = { serial: string; options: MirrorOptions };
export type AppLog = { timestamp: string; level: string; message: string };
export type NoticeTone = 'info' | 'success' | 'warn' | 'error';
export type Notice = { tone: NoticeTone; text: string } | null;
export type ToastItem = { id: number; tone: NoticeTone; text: string };

export type Workspace = 'devices' | 'catalog' | 'live' | 'apps' | 'logcat' | 'intents' | 'design';

export type DeviceTab =
  | 'files'
  | 'network'
  | 'snapshots'
  | 'controls'
  | 'performance'
  | 'accessibility'
  | 'bugs';

export type DevicePage = Workspace | DeviceTab | 'androidauto';

export type Page = 'devices' | 'catalog' | DevicePage;

export type ViewProps = {
  serial: string;
  device: Device | null;
  info: DeviceInfo | null;
  mirroring: boolean;
  isActive?: boolean;
  notify: (tone: NoticeTone, text: string) => void;
  goTo: (page: Page) => void;
  refreshDevices: () => void;
};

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

export type FsEntry = { name: string; path: string; dir: boolean; size: number; mode: string; modified: string; link?: string };
export type Capture = { path: string; kind: 'screenshot' | 'recording' | 'replay' };
export type FsStorage = {
  totalBytes: number;
  freeBytes: number;
  usedBytes: number;
  sdcardTotalBytes: number;
  sdcardFreeBytes: number;
  note?: string;
};

export type Snapshot = { name: string; note: string };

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

export type McpTool = { name: string; description: string; inputSchema: Record<string, unknown> };
export type McpStatus = {
  running: boolean;
  port: number;
  token: string | null;
  tools: number;
  endpoint: string;
  requests: number;
  uptimeSeconds: number;
  errors: string[];
};

export type DetectedAgent = {
  id: string;
  name: string;
  detected: boolean;
  mcpConnected: boolean;
  mcpOutdated: boolean;
  skillInstalled: boolean;
  skillOutdated: boolean;
  configPath: string;
  skillPath: string;
};

export type AgentInstallResult = {
  agent: DetectedAgent;
  mcpChanged: boolean;
  skillChanged: boolean;
  message: string;
};

export type BugBundle = {
  path: string;
  members: string[];
  seconds: number;
  bytes: number;
  note?: string;
};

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
