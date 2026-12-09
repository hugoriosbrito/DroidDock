/* Frozen bridge to the Rust command surface.
   Every view imports from here instead of calling `invoke` directly, so a
   command rename is a one-line change and the tsc pass catches the rest. */

import { invoke } from '@tauri-apps/api/core';
import type {
  A11yReport, AgentInstallResult, AppLog, Avd, BatteryState, BugBundle, Bounds, Catalog, CatalogImage,
  CatalogInstallStatus, DetectedAgent, DeviceProfile, CellularState, ConnectivityState, Device, DeviceInfo,
  DisplayState, EmulatorInfo, FloatApplied, FloatGeometry, FsEntry, FsStorage, Geometry, LiveTelemetry,
  LogItem, McpStatus, McpTool, MirrorOptions, MirrorStreamInfo, NoticeTone, PerfSample, PkgDetail,
  PkgInfo, ProxyCaResult, ProxyRequest, ProxyRequestSummary, ProxyStatus, ReplayClip, ReplayStatus,
  SdkStatus, SensorState, StudioBootstrap, ToastItem
} from './types';

export const api = {
  /* ------------------------------------------------------------- devices */
  listDevices: () => invoke<Device[]>('list_devices'),
  deviceInfo: (serial: string) => invoke<DeviceInfo>('device_info', { serial }),
  displayGeometry: (serial: string) => invoke<Geometry>('display_geometry', { serial }),

  /* --------------------------------------------------------------- shell */
  windowCommand: (action: 'minimize' | 'toggle-maximize' | 'toggle-fullscreen' | 'close' | 'quit') =>
    invoke<void>('window_command', { action }),
  resumeMirrorSurface: () => invoke<void>('resume_mirror_surface'),

  /* -------------------------------------------------------------- mirror */
  startCanvasMirror: (serial: string, options: MirrorOptions, maxWidth: number, maxHeight: number) =>
    invoke<MirrorStreamInfo>('start_canvas_mirror', { serial, options, maxWidth, maxHeight }),
  emulatorBootCompleted: (serial: string) => invoke<boolean>('emulator_boot_completed', { serial }),
  startMirror: (serial: string, options: MirrorOptions, bounds: Bounds) =>
    invoke<void>('start_mirror', { serial, options, bounds }),
  stopMirror: () => invoke<void>('stop_mirror'),
  mirrorRunning: () => invoke<boolean>('mirror_running'),
  /* Real FPS parsed by Rust from scrcpy's own `--print-fps` lines or the canvas
     stream hub. 0 when idle. Reading it costs nothing on the device. */
  mirrorFps: () => invoke<number>('mirror_fps'),
  /* Renderer reported for the running session (`emulator-grpc-d3d11`,
     `webcodecs-h264`, or SDL3's `INFO: Renderer:`), empty when idle. */
  mirrorRenderer: () => invoke<string>('mirror_renderer'),
  /* Moves/opaques the detached floating window on the live HWND; scrcpy only
     reads `--window-*` at launch. */
  floatWindow: (geometry: FloatGeometry) => invoke<FloatApplied>('float_window', { geometry }),
  setMirrorBounds: (bounds: Bounds) => invoke<void>('set_mirror_bounds', { bounds }),
  openStudio: (serial: string, options: MirrorOptions) => invoke<void>('open_studio', { serial, options }),
  studioBootstrap: () => invoke<StudioBootstrap | null>('studio_bootstrap'),

  /* ------------------------------------------------------------ shortcuts */
  sendKey: (serial: string, key: string) => invoke<void>('send_key', { serial, key }),
  screenshot: (serial: string) => invoke<string>('screenshot', { serial }),
  pickApk: () => invoke<string | null>('pick_apk'),
  installApk: (serial: string, path: string) => invoke<string>('install_apk', { serial, path }),
  connectWifi: (serial: string, address: string) => invoke<string>('connect_wifi', { serial, address }),

  /* ------------------------------------------------------------- logcat */
  startLogcat: (serial: string) => invoke<void>('start_logcat', { serial }),
  stopLogcat: () => invoke<void>('stop_logcat'),
  exportLogcat: (lines: string[], name: string) => invoke<string>('logcat_export', { lines, name }),
  exportAppLog: (lines: string[], name: string) => invoke<string>('app_log_export', { lines, name }),

  /* -------------------------------------------- wireless debugging (11+) */
  /* `pairingService` resolves the mDNS instance the device starts after its
     camera reads the QR; `null` means the QR has not been scanned yet. */
  wifiPairingService: (instance: string) => invoke<string | null>('wifi_pairing_service', { instance }),
  wifiConnectServices: () => invoke<string[]>('wifi_connect_services'),
  wifiPair: (address: string, password: string) => invoke<string>('wifi_pair', { address, password }),
  wifiConnect: (address: string) => invoke<string>('wifi_connect', { address }),
  wifiDisconnect: (serial: string) => invoke<string>('wifi_disconnect', { serial }),

  /* ------------------------------------------------------------ recording */
  startRecord: (serial: string) => invoke<string>('start_record', { serial }),

  /* --------------------------------------------------------------- replay */
  /* Rotating `adb shell screenrecord` segments on the device (or RAM GOP buffer
     when `scrcpy-h264` canvas mirror is active). */
  startReplay: (serial: string, segmentSeconds: number, seconds: number, size: string) =>
    invoke<ReplayStatus>('start_replay', { request: { serial, segmentSeconds, seconds, size } }),
  stopReplay: () => invoke<ReplayStatus>('stop_replay'),
  replayStatus: () => invoke<ReplayStatus>('replay_status'),
  saveReplay: () => invoke<ReplayClip>('save_replay'),
  stopRecord: () => invoke<string>('stop_record'),
  recordRunning: () => invoke<boolean>('record_running'),

  /* ----------------------------------------------------------- design src */
  pickImage: () => invoke<string | null>('pick_image'),
  pickFile: () => invoke<string | null>('pick_file'),
  pickSavePath: (filename: string) => invoke<string | null>('pick_save_path', { filename }),
  revealInFolder: (path: string) => invoke<string>('reveal_in_folder', { path }),
  deviceKind: (serial: string) => invoke<{ serial: string; isEmulator: boolean; reason: string }>('device_kind', { serial }),
  readImageDataUrl: (path: string) => invoke<string>('read_image_data_url', { path }),

  /* -------------------------------------------------------- profiles/setup */
  saveProfile: (name: string, options: MirrorOptions) => invoke<void>('save_profile', { name, options }),
  loadProfiles: () => invoke<Record<string, MirrorOptions>>('load_profiles'),

  /* ---------------------------------------------------------------- SDK */
  sdkStatus: () => invoke<SdkStatus>('sdk_status'),
  listAvds: () => invoke<Avd[]>('list_avds'),
  listSystemImages: () => invoke<string[]>('list_system_images'),
  listDeviceProfiles: () => invoke<DeviceProfile[]>('list_device_profiles'),
  createAvd: (name: string, image: string, device?: string) => invoke<string>('create_avd', { name, image, device: device ?? null }),
  deleteAvd: (name: string) => invoke<string>('delete_avd', { name }),
  startAvd: (name: string, headless = true, gpu = 'host') => invoke<string>('start_avd', { name, headless, gpu }),
  stopAvd: (serial: string, name?: string) => invoke<string>('stop_avd', { serial, name: name ?? null }),
  avdName: (serial: string) => invoke<string>('avd_name', { serial }),
  installSystemImage: (image: string) => invoke<string>('install_system_image', { image }),

  /* ------------------------------------------------- device shell helpers */
  shell: (serial: string, command: string) => invoke<string>('device_shell', { serial, command }),
  emuCommand: (serial: string, command: string) => invoke<string>('emu_command', { serial, command }),

  /* ------------------------------------------------------ packages (Apps) */
  pkgList: (serial: string) => invoke<PkgInfo[]>('pkg_list', { serial }),
  pkgDetail: (serial: string, pkg: string) => invoke<PkgDetail>('pkg_detail', { serial, package: pkg }),
  pkgAction: (serial: string, pkg: string, action: 'stop' | 'clear' | 'uninstall') =>
    invoke<string>('pkg_action', { serial, package: pkg, action }),
  pkgLaunch: (serial: string, pkg: string) => invoke<string>('pkg_launch', { serial, package: pkg }),

  /* ------------------------------------------------------------- intents */
  intentSend: (
    serial: string,
    action: string,
    extra: { data?: string; mime?: string; component?: string; extras?: { key: string; value: string; type: string }[]; flags?: string[] } = {}
  ) => invoke<string>('intent_send', {
    serial, action,
    data: extra.data ?? null,
    mime: extra.mime ?? null,
    component: extra.component ?? null,
    extras: extra.extras ?? null,
    flags: extra.flags ?? null
  }),

  /* -------------------------------------------------------- files & data */
  fsList: (serial: string, path: string) => invoke<FsEntry[]>('fs_list', { serial, path }),
  fsPush: (serial: string, local: string, remote: string) => invoke<string>('fs_push', { serial, local, remote }),
  fsPull: (serial: string, remote: string, local: string) => invoke<string>('fs_pull', { serial, remote, local }),
  fsDelete: (serial: string, path: string) => invoke<string>('fs_delete', { serial, path }),
  fsMkdir: (serial: string, path: string) => invoke<string>('fs_mkdir', { serial, path }),
  fsStorage: (serial: string) => invoke<FsStorage>('fs_storage', { serial }),

  /* ----------------------------------------------------------- snapshots */
  snapshotList: (serial: string) => invoke<string[]>('snapshot_list', { serial }),
  snapshotSave: (serial: string, name: string) => invoke<string>('snapshot_save', { serial, name }),
  snapshotLoad: (serial: string, name: string) => invoke<string>('snapshot_load', { serial, name }),
  snapshotDelete: (serial: string, name: string) => invoke<string>('snapshot_delete', { serial, name }),

  /* --------------------------------------------------------- performance */
  perfSample: (serial: string) => invoke<PerfSample>('perf_sample', { serial }),

  /* -------------------------------------------------------- device state */
  liveTelemetry: async (serial: string): Promise<LiveTelemetry> => {
    try {
      return await invoke<LiveTelemetry>('live_telemetry', { serial });
    } catch (error) {
      if (!/unknown|not found|unrecognized/i.test(String(error))) throw error;
      const [battery, connectivity] = await Promise.all([
        invoke<BatteryState>('battery_state', { serial }),
        invoke<ConnectivityState>('connectivity_state', { serial })
      ]);
      return { battery, connectivity };
    }
  },
  batteryState: (serial: string) => invoke<BatteryState>('battery_state', { serial }),
  connectivityState: (serial: string) => invoke<ConnectivityState>('connectivity_state', { serial }),
  cellularState: (serial: string) => invoke<CellularState>('cellular_state', { serial }),
  sensorState: (serial: string) => invoke<SensorState>('sensor_state', { serial }),
  displayState: (serial: string) => invoke<DisplayState>('display_state', { serial }),
  settingsGet: (serial: string, namespace: string, key: string) => invoke<string>('settings_get', { serial, namespace, key }),
  settingsPut: (serial: string, namespace: string, key: string, value: string) =>
    invoke<string>('settings_put', { serial, namespace, key, value }),

  /* ------------------------------------------------------- accessibility */
  a11yDump: (serial: string) => invoke<string>('a11y_dump', { serial }),
  a11yTap: (serial: string, x: number, y: number) => invoke<string>('a11y_tap', { serial, x, y }),
  screenDataUrl: (serial: string) => invoke<string>('screen_data_url', { serial }),
  screenPng: (serial: string) => invoke<ArrayBuffer>('screen_png', { serial }),

  /* -------------------------------------------------------------- catalog */
  catalogList: () => invoke<Catalog>('catalog_list'),
  catalogInstall: (image: string) => invoke<string>('catalog_install', { image }),
  catalogInstallStatus: () => invoke<CatalogInstallStatus>('catalog_install_status'),
  emulatorInfo: () => invoke<EmulatorInfo>('emulator_info'),

  /* ------------------------------------------------------- bug + throttle */
  bugCapture: (serial: string, seconds: number, actions: string[]) =>
    invoke<BugBundle>('bug_capture', { serial, seconds, actions }),
  netThrottle: (serial: string, profile: string) => invoke<string>('net_throttle', { serial, profile }),

  /* ------------------------------------------------------------------ ADB */
  adbServerVersion: () => invoke<{ version: string; path: string }>('adb_server_version'),

  /* ---------------------------------------------------------------- proxy */
  proxyStart: (port: number) => invoke<ProxyStatus>('proxy_start', { port }),
  proxyStop: () => invoke<ProxyStatus>('proxy_stop'),
  proxyStatus: () => invoke<ProxyStatus>('proxy_status'),
  proxyRequests: (limit: number) => invoke<ProxyRequest[]>('proxy_requests', { limit }),
  proxyRequestsSummary: (sinceId = 0, limit = 300) =>
    invoke<ProxyRequestSummary[]>('proxy_requests_summary', { sinceId, limit }),
  proxyRequestDetail: (id: number) =>
    invoke<ProxyRequest | null>('proxy_request_detail', { id }),
  proxyClear: () => invoke<ProxyStatus>('proxy_clear'),
  proxyExportHar: (path: string) => invoke<string>('proxy_export_har', { path }),
  proxyCurl: (id: number) => invoke<string>('proxy_curl', { id }),
  proxyInstallCa: (serial: string) => invoke<ProxyCaResult>('proxy_install_ca', { serial }),

  /* ------------------------------------------------------------------ MCP */
  mcpStart: (port: number, token?: string) => invoke<McpStatus>('mcp_start', { port, token: token || null }),
  mcpStop: () => invoke<McpStatus>('mcp_stop'),
  mcpStatus: () => invoke<McpStatus>('mcp_status'),
  mcpListTools: () => invoke<McpTool[]>('mcp_list_tools'),
  mcpConfigSnippet: () => invoke<string>('mcp_config_snippet'),
  mcpDetectAgents: () => invoke<DetectedAgent[]>('mcp_detect_agents'),
  mcpConnectAgent: (agentId: string, port?: number, token?: string, installSkill = true) =>
    invoke<AgentInstallResult>('mcp_connect_agent', {
      agentId,
      port: port || null,
      token: token || null,
      installSkill
    }),
  mcpDisconnectAgent: (agentId: string, removeSkill = true) =>
    invoke<AgentInstallResult>('mcp_disconnect_agent', { agentId, removeSkill }),
  mcpInstallAgentSkill: (agentId: string) =>
    invoke<AgentInstallResult>('mcp_install_agent_skill', { agentId })
};

export type Api = typeof api;
export type {
  A11yReport, AppLog, CatalogImage, LiveTelemetry, LogItem, MirrorStreamInfo,
  NoticeTone, ProxyRequestSummary, ToastItem
};
export default api;
