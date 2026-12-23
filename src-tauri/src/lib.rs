use chrono::Local;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    sync::{Arc, Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};
use mirror_stream::MirrorSessionView;
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

mod adb_client;
mod background;
mod clipboard;
mod connection;
mod devtools;
mod emulator_link;
mod json_store;
mod known_devices;
mod mcp;
mod mcp_agents;
mod mcp_bridge;
mod mdns_wifi;
mod mirror_input;
mod mirror_stream;
mod native_mirror;
mod phones;
mod proxy;
mod replay_buffer;
mod scrcpy_link;
mod stream_hub;
mod stream_runtime;
mod updates;
mod wifi_relay;
mod wifi_setup;
mod windows_embed;

const ADB_ANSWER: Duration = Duration::from_secs(8);

pub(crate) fn adb_exe(state: &AppState) -> PathBuf {
    state.binaries_dir.join("adb.exe")
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Device {
    pub(crate) serial: String,
    pub(crate) state: String,
    pub(crate) model: String,
    pub(crate) transport: String,
    pub(crate) identity: Option<String>,
    pub(crate) owner: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct DeviceInfo {
    serial: String,
    model: String,
    android_version: String,
    sdk: String,
    resolution: String,
    refresh_rate: Option<f64>,
    battery_level: Option<u8>,
    charging: bool,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DisplayGeometry {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) rotation: u8,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MirrorOptions {
    pub(crate) max_size: i32,
    pub(crate) max_fps: u32,
    pub(crate) bitrate: String,
    pub(crate) codec: String,
    pub(crate) audio: bool,
    #[serde(default = "yes")]
    pub(crate) borderless: bool,
    pub(crate) control: bool,
    pub(crate) clipboard: bool,
    pub(crate) stay_awake: bool,
    pub(crate) show_touches: bool,
    pub(crate) keyboard_uhid: bool,
    pub(crate) always_on_top: bool,
    #[serde(default)]
    pub(crate) render_driver: String,
    #[serde(default)]
    pub(crate) render_fit: String,
    #[serde(default)]
    pub(crate) mouse_mode: String,
    #[serde(default)]
    pub(crate) keyboard_mode: String,
    #[serde(default)]
    pub(crate) gamepad_mode: String,
    #[serde(default)]
    pub(crate) mouse_bind: String,
    #[serde(default = "yes")]
    pub(crate) mouse_hover: bool,
    #[serde(default)]
    pub(crate) floating: bool,
    #[serde(default)]
    pub(crate) float_x: i32,
    #[serde(default)]
    pub(crate) float_y: i32,
    #[serde(default)]
    pub(crate) float_width: u32,
    #[serde(default)]
    pub(crate) float_height: u32,
    #[serde(default = "hundred")]
    pub(crate) float_opacity: u32,
}

impl Default for MirrorOptions {
    fn default() -> Self {
        Self {
            max_size: -1,
            max_fps: 0,
            bitrate: "8M".to_owned(),
            codec: "h264".to_owned(),
            audio: false,
            borderless: true,
            control: true,
            clipboard: true,
            stay_awake: true,
            show_touches: false,
            keyboard_uhid: true,
            always_on_top: false,
            render_driver: String::new(),
            render_fit: String::new(),
            mouse_mode: String::new(),
            keyboard_mode: String::new(),
            gamepad_mode: String::new(),
            mouse_bind: String::new(),
            mouse_hover: true,
            floating: false,
            float_x: 0,
            float_y: 0,
            float_width: 0,
            float_height: 0,
            float_opacity: 100,
        }
    }
}

pub(crate) fn yes() -> bool {
    true
}

pub(crate) fn hundred() -> u32 {
    100
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct AppLog {
    timestamp: String,
    level: String,
    message: String,
}

#[derive(Default)]
struct ReplayProgress {
    next: u32,
    done: Vec<u32>,
    last_error: String,
}

struct ReplaySession {
    stop: Arc<AtomicBool>,
    current: Arc<Mutex<Option<Child>>>,
    progress: Arc<Mutex<ReplayProgress>>,
    worker: Option<thread::JoinHandle<()>>,
    serial: String,
    remote_dir: String,
    segment_seconds: u32,
    keep: u32,
    seconds: u32,
    size: String,
    started: Instant,
    ffmpeg: String,
    ram_gop: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ReplayStatus {
    running: bool,
    serial: String,
    seconds: u32,
    segment_seconds: u32,
    segments: u32,
    capacity: u32,
    size: String,
    elapsed: u32,
    last_error: String,
    output_dir: String,
    ffmpeg: String,
}

impl ReplayStatus {
    fn idle(ffmpeg: String) -> Self {
        Self {
            running: false,
            serial: String::new(),
            seconds: 30,
            segment_seconds: 5,
            segments: 0,
            capacity: 0,
            size: String::new(),
            elapsed: 0,
            last_error: String::new(),
            output_dir: replay_output_dir().display().to_string(),
            ffmpeg,
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ReplayClip {
    path: String,
    seconds: f64,
    bytes: u64,
    segments: u32,
    note: String,
}

struct LogcatSession {
    child: Child,
    serial: String,
    stop: Arc<AtomicBool>,
}

struct RecordSession {
    child: Child,
    serial: String,
    remote_path: String,
    local_path: PathBuf,
}

#[derive(Clone)]
struct StudioRequest {
    serial: String,
    options: MirrorOptions,
}

pub(crate) struct AppState {
    pub(crate) binaries_dir: PathBuf,
    pub(crate) session: Mutex<Option<native_mirror::NativeSession>>,
    pub(crate) logcat: Mutex<Option<LogcatSession>>,
    pub(crate) record: Mutex<Option<RecordSession>>,
    pub(crate) replay: Mutex<Option<ReplaySession>>,
    pub(crate) profiles_path: PathBuf,
    pub(crate) studio_request: Mutex<Option<StudioRequest>>,
}

impl AppState {
    pub(crate) fn minimal(binaries_dir: PathBuf) -> Self {
        Self {
            binaries_dir,
            session: Mutex::new(None),
            logcat: Mutex::new(None),
            record: Mutex::new(None),
            replay: Mutex::new(None),
            profiles_path: PathBuf::new(),
            studio_request: Mutex::new(None),
        }
    }
}

fn error(message: impl Into<String>) -> String {
    message.into()
}

fn locate_binary_dir(working_dir: &Path, resource_dir: &Path) -> Option<PathBuf> {
    [
        working_dir.join("scrcpy-win64-v4.1"),
        working_dir.join("..").join("scrcpy-win64-v4.1"),
        resource_dir.join("scrcpy-win64-v4.1"),
        resource_dir.join("_up_").join("scrcpy-win64-v4.1"),
    ]
    .into_iter()
    .find(|dir| dir.join("adb.exe").exists() && dir.join("scrcpy.exe").exists())
}

fn binary_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let working_dir = std::env::current_dir()
        .map_err(|e| error(format!("Não foi possível localizar o projeto: {e}")))?
        ;
    let resource_dir = app.path().resource_dir().map_err(|e| e.to_string())?;
    if let Some(dir) = locate_binary_dir(&working_dir, &resource_dir) {
        return Ok(dir);
    }
    let packaged = app
        .path()
        .resource_dir()
        .map_err(|e| error(format!("Não foi possível localizar os recursos do app: {e}")))?
        .join("scrcpy-win64-v4.1");
    if packaged.join("adb.exe").exists() && packaged.join("scrcpy.exe").exists() {
        Ok(packaged)
    } else {
        Err("A pasta scrcpy-win64-v4.1 não foi encontrada. Reinstale o DroidDock.".to_owned())
    }
}

pub(crate) fn run_adb(state: &AppState, args: &[&str]) -> Result<String, String> {
    run_adb_with_timeout(state, args, Duration::from_secs(8))
}

pub(crate) fn run_adb_with_timeout(state: &AppState, args: &[&str], timeout: Duration) -> Result<String, String> {
    let mut child = Command::new(state.binaries_dir.join("adb.exe"))
        .args(args)
        .current_dir(&state.binaries_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(0x0800_0000)
        .spawn()
        .map_err(|e| error(format!("Nao foi possivel executar adb: {e}")))?;
    let (out_handle, err_handle) = drain_pipes(&mut child);
    let deadline = Instant::now() + timeout;
    let mut poll_ms = 4u64;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("adb nao respondeu em {} segundos: {}", timeout.as_secs(), args.join(" ")));
            }
            Ok(None) => {
                thread::sleep(Duration::from_millis(poll_ms));
                poll_ms = (poll_ms * 2).min(16);
            }
            Err(e) => return Err(error(format!("Falha ao aguardar adb: {e}"))),
        }
    };
    let stdout = String::from_utf8_lossy(&out_handle.join().unwrap_or_default()).into_owned();
    let stderr = String::from_utf8_lossy(&err_handle.join().unwrap_or_default()).into_owned();
    if status.success() {
        Ok(stdout.trim().to_owned())
    } else {
        let err = stderr.trim();
        Err(if err.is_empty() { stdout.trim().to_owned() } else { err.to_owned() })
    }
}

#[cfg(target_os = "windows")]
trait NoConsole {
    fn creation_flags(&mut self, flags: u32) -> &mut Self;
}

#[cfg(target_os = "windows")]
impl NoConsole for Command {
    fn creation_flags(&mut self, flags: u32) -> &mut Self {
        use std::os::windows::process::CommandExt;
        CommandExt::creation_flags(self, flags)
    }
}

#[cfg(not(target_os = "windows"))]
trait NoConsole {
    fn creation_flags(&mut self, _flags: u32) -> &mut Self;
}

#[cfg(not(target_os = "windows"))]
impl NoConsole for Command {
    fn creation_flags(&mut self, _flags: u32) -> &mut Self { self }
}

pub(crate) fn shell(_state: &AppState, serial: &str, command: &str) -> Result<String, String> {
    adb_client::exec_shell(serial, command, 12_000)
}

pub(crate) fn emit_log(app: &AppHandle, level: &str, message: impl Into<String>) {
    let _ = app.emit("scrcpy-log", AppLog {
        timestamp: Local::now().format("%H:%M:%S").to_string(),
        level: level.to_owned(),
        message: message.into(),
    });
}

pub(crate) fn mirror_args(serial: &str, options: &MirrorOptions, title: &str) -> Vec<String> {
    let is_emulator = serial.starts_with("emulator-");
    let mut args = vec![
        "-s".to_owned(), serial.to_owned(),
        "--window-title".to_owned(), title.to_owned(),
    ];
    if options.borderless || options.floating {
        args.push("--window-borderless".to_owned());
    }
    let effective_max_size = if options.max_size > 0 {
        options.max_size
    } else if is_emulator {
        800
    } else {
        0
    };
    if effective_max_size > 0 {
        args.extend(["--max-size".to_owned(), effective_max_size.to_string()]);
    }
    if options.max_fps > 0 {
        args.extend(["--max-fps".to_owned(), options.max_fps.to_string()]);
    }
    args.push("--print-fps".to_owned());
    let raw_bitrate = options.bitrate.trim();
    if !raw_bitrate.is_empty() {
        let effective_bitrate = if is_emulator && (raw_bitrate == "32M" || raw_bitrate == "8M") {
            "4M"
        } else {
            raw_bitrate
        };
        args.extend(["--video-bit-rate".to_owned(), effective_bitrate.to_owned()]);
    }
    if !options.codec.is_empty() && options.codec != "auto" {
        args.extend(["--video-codec".to_owned(), options.codec.clone()]);
    }
    if is_emulator {
        args.push("--video-codec-options=profile=65536,level=2048,priority=0,i-frame-interval=2".to_owned());
    }
    if !options.audio { args.push("--no-audio".to_owned()); }
    if !options.control { args.push("--no-control".to_owned()); }
    if !options.clipboard { args.push("--no-clipboard-autosync".to_owned()); }
    if options.stay_awake { args.push("--stay-awake".to_owned()); }
    if options.show_touches { args.push("--show-touches".to_owned()); }
    if let Some(driver) = concrete(&options.render_driver) { args.push(format!("--render-driver={driver}")); }
    if let Some(fit) = concrete(&options.render_fit) { args.push(format!("--render-fit={fit}")); }
    if let Some(mouse) = concrete(&options.mouse_mode) { args.push(format!("--mouse={mouse}")); }
    let keyboard = concrete(&options.keyboard_mode)
        .or_else(|| options.keyboard_uhid.then(|| "uhid".to_owned()));
    if let Some(keyboard) = keyboard { args.push(format!("--keyboard={keyboard}")); }
    if let Some(gamepad) = concrete(&options.gamepad_mode) { args.push(format!("--gamepad={gamepad}")); }
    if !options.mouse_bind.trim().is_empty() { args.push(format!("--mouse-bind={}", options.mouse_bind.trim())); }
    if !options.mouse_hover { args.push("--no-mouse-hover".to_owned()); }
    if options.floating {
        args.push("--always-on-top".to_owned());
        if options.float_width > 0 && options.float_height > 0 {
            args.extend(["--window-width".to_owned(), options.float_width.to_string()]);
            args.extend(["--window-height".to_owned(), options.float_height.to_string()]);
        }
        args.extend(["--window-x".to_owned(), options.float_x.to_string()]);
        args.extend(["--window-y".to_owned(), options.float_y.to_string()]);
    }
    args
}

fn concrete(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() || value.eq_ignore_ascii_case("auto") {
        None
    } else {
        Some(value.to_owned())
    }
}

pub(crate) fn logcat_args(serial: &str) -> Vec<&str> {
    vec!["-s", serial, "logcat", "-v", "threadtime", "-T", "200"]
}

#[tauri::command]
async fn list_devices() -> Result<Vec<Device>, String> {
    let mut roster = connection::watch_roster();
    let tracked = tokio::time::timeout(ADB_ANSWER, roster.wait_for(|roster| roster.tracking)).await;
    match tracked {
        Ok(Ok(roster)) => Ok(roster.devices.clone()),
        _ => Err("O servidor adb não respondeu. O DroidDock continua tentando.".to_owned()),
    }
}

pub(crate) fn parse_display_size(raw: &str) -> Option<(u32, u32)> {
    let line = raw.lines().filter(|line| line.contains('x')).next_back()?;
    let (width, height) = line.rsplit(':').next()?.trim().split_once('x')?;
    Some((width.trim().parse().ok()?, height.trim().parse().ok()?))
}

pub(crate) fn parse_refresh_rate(raw: &str) -> Option<f64> {
    raw.lines()
        .find(|line| line.contains("DisplayDeviceInfo"))
        .and_then(|line| line.split("renderFrameRate").nth(1))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|value| value.trim_end_matches(',').parse().ok())
        .filter(|rate: &f64| *rate > 1.0 && *rate < 1000.0)
}

fn read_display_geometry(state: &AppState, serial: &str) -> DisplayGeometry {
    let (width, height) = shell(state, serial, "wm size")
        .ok()
        .as_deref()
        .and_then(parse_display_size)
        .unwrap_or((1080, 1920));
    let rotation = if width > height { 1 } else { 0 };
    DisplayGeometry { width, height, rotation }
}

#[tauri::command(async)]
fn display_geometry(serial: String, state: tauri::State<'_, AppState>) -> Result<DisplayGeometry, String> {
    Ok(read_display_geometry(&state, &serial))
}

#[tauri::command(async)]
fn device_info(serial: String, state: tauri::State<'_, AppState>) -> Result<DeviceInfo, String> {
    let compound = shell(
        &state,
        &serial,
        "getprop ro.product.model; echo ___DD_INF___; \
         getprop ro.build.version.release; echo ___DD_INF___; \
         getprop ro.build.version.sdk; echo ___DD_INF___; \
         wm size; echo ___DD_INF___; \
         (dumpsys display | grep DisplayDeviceInfo 2>/dev/null | head -n 3); echo ___DD_INF___; \
         dumpsys battery",
    )?;

    let parts: Vec<&str> = compound.split("___DD_INF___").collect();
    let clean_or_dash = |idx: usize| -> String {
        let v = parts.get(idx).copied().unwrap_or("").trim();
        if v.is_empty() { "\u{2014}".to_owned() } else { v.to_owned() }
    };
    let model = clean_or_dash(0);
    let android_version = clean_or_dash(1);
    let sdk = clean_or_dash(2);
    let resolution = parts
        .get(3)
        .and_then(|s| parse_display_size(s))
        .map(|(w, h)| format!("{w}x{h}"))
        .unwrap_or_else(|| "\u{2014}".to_owned());
    let refresh_rate = parts.get(4).and_then(|s| parse_refresh_rate(s));
    let battery = parts.get(5).copied().unwrap_or("");
    let battery_level = battery
        .lines()
        .find_map(|line| line.trim().strip_prefix("level: ")?.trim().parse().ok());
    let charging = battery.lines().any(|line| {
        let t = line.trim();
        t == "AC powered: true" || t == "USB powered: true" || t == "status: 2"
    });
    Ok(DeviceInfo {
        serial,
        model,
        android_version,
        sdk,
        resolution,
        refresh_rate,
        battery_level,
        charging,
    })
}

fn end_sessions(app: &AppHandle, matches: impl Fn(&MirrorSessionView) -> bool + Copy) -> bool {
    let canvas = mirror_stream::stop_where(matches);
    let native = native_mirror::stop_where(app, matches);
    canvas || native
}

#[tauri::command(async)]
fn stop_mirror(id: Option<String>, window: WebviewWindow, app: AppHandle) {
    end_sessions(&app, |view| match &id {
        Some(id) => view.id == *id,
        None => view.owner == window.label(),
    });
}

fn close_studio(app: &AppHandle) {
    end_sessions(app, |view| view.owner == "studio");
    if let Some(state) = app.try_state::<AppState>() {
        if let Ok(mut request) = state.studio_request.lock() {
            *request = None;
        }
    }
}

#[tauri::command]
fn window_command(window: WebviewWindow, action: String, app: AppHandle) -> Result<bool, String> {
    match action.as_str() {
        "minimize" => { window.minimize().map_err(|e| error(e.to_string()))?; Ok(true) }
        "unminimize" => { window.unminimize().map_err(|e| error(e.to_string()))?; Ok(true) }
        "toggle-maximize" => {
            native_mirror::hide_surface(&app);
            let maximized = window.is_maximized().map_err(|e| error(e.to_string()))?;
            if maximized { window.unmaximize() } else { window.maximize() }
                .map_err(|e| error(e.to_string()))?;
            Ok(!maximized)
        }
        "toggle-fullscreen" => {
            native_mirror::hide_surface(&app);
            let full = window.is_fullscreen().map_err(|e| error(e.to_string()))?;
            window.set_fullscreen(!full).map_err(|e| error(e.to_string()))?;
            Ok(!full)
        }
        "close" => {
            if window.label() == "main" {
                background::close_main(&window);
            } else {
                close_studio(&app);
                window.destroy().map_err(|e| error(e.to_string()))?;
            }
            Ok(true)
        }
        "quit" => { quit_app(&app); Ok(true) }
        other => Err(format!("Ação de janela desconhecida: {other}")),
    }
}

pub(crate) fn end_work(app: &AppHandle) {
    end_sessions(app, |_| true);
    if let Some(state) = app.try_state::<AppState>() {
        stop_replay_worker(&state, app, true);
        stop_logcat_stream(&state);
    }
}

pub(crate) fn quit_app(app: &AppHandle) {
    static QUITTING: Mutex<bool> = Mutex::new(false);
    if let Ok(mut guard) = QUITTING.lock() {
        if *guard { return; }
        *guard = true;
    }
    end_work(app);
    for window in app.webview_windows().values() { let _ = window.destroy(); }
    app.exit(0);
}

fn parse_surface_orientation(raw: &str) -> Option<u8> {
    for line in raw.lines() {
        if let Some(idx) = line.find("SurfaceOrientation:") {
            let tail = line[idx + "SurfaceOrientation:".len()..].trim();
            if let Ok(val) = tail.split_whitespace().next().unwrap_or("").parse::<u8>() {
                if val <= 3 {
                    return Some(val);
                }
            }
        }
    }
    raw.lines()
        .rev()
        .find_map(|l| l.trim().parse::<u8>().ok())
        .filter(|v| *v <= 3)
}

pub(crate) async fn rotate_device_adb(serial: &str) -> Result<(), String> {
    let probe = adb_client::exec_shell_async(
        serial,
        "(dumpsys input | grep SurfaceOrientation 2>/dev/null); settings get system user_rotation",
        5000,
    )
    .await
    .unwrap_or_default();
    let current = parse_surface_orientation(&probe).unwrap_or(0);
    let next = (current + 1) % 4;
    adb_client::exec_shell_async(
        serial,
        &format!("settings put system accelerometer_rotation 0; settings put system user_rotation {next}"),
        5000,
    )
    .await
    .map(|_| ())
}

#[tauri::command(async)]
fn send_key(serial: String, key: String, state: tauri::State<'_, AppState>) -> Result<(), String> {
    if mirror_stream::press_key(&serial, &key) {
        return Ok(());
    }
    if key == "rotate" {
        let probe = shell(
            &state,
            &serial,
            "(dumpsys input | grep SurfaceOrientation 2>/dev/null); settings get system user_rotation",
        )
        .unwrap_or_default();
        let current = parse_surface_orientation(&probe).unwrap_or(0);
        let next = (current + 1) % 4;
        shell(
            &state,
            &serial,
            &format!("settings put system accelerometer_rotation 0; settings put system user_rotation {next}"),
        )?;
        return Ok(());
    }
    let android_key = match key.as_str() {
        "home" => "KEYCODE_HOME",
        "back" => "KEYCODE_BACK",
        "apps" | "recents" => "KEYCODE_APP_SWITCH",
        "power" => "KEYCODE_POWER",
        "volume_up" => "KEYCODE_VOLUME_UP",
        "volume_down" => "KEYCODE_VOLUME_DOWN",
        "notifications" => "KEYCODE_NOTIFICATION",
        _ => return Err(format!("Tecla Android nao suportada: {key}")),
    };
    shell(&state, &serial, &format!("input keyevent {android_key}")).map(|_| ())
}

fn drain_pipes(child: &mut std::process::Child) -> (thread::JoinHandle<Vec<u8>>, thread::JoinHandle<Vec<u8>>) {
    let mut out = child.stdout.take();
    let mut err = child.stderr.take();
    let out_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(reader) = out.as_mut() {
            let _ = std::io::Read::read_to_end(reader, &mut buf);
        }
        buf
    });
    let err_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(reader) = err.as_mut() {
            let _ = std::io::Read::read_to_end(reader, &mut buf);
        }
        buf
    });
    (out_handle, err_handle)
}

fn wait_with_deadline(child: &mut std::process::Child, timeout: Duration, label: &str) -> Result<std::process::ExitStatus, String> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{label} nao concluiu em {} segundos.", timeout.as_secs()));
            }
            Ok(None) => thread::sleep(Duration::from_millis(25)),
            Err(e) => return Err(error(format!("Falha ao aguardar processo: {e}"))),
        }
    }
}

#[tauri::command(async)]
fn screenshot(serial: String, _state: tauri::State<'_, AppState>) -> Result<String, String> {
    let dir = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
        .join("Pictures").join("DroidDock");
    fs::create_dir_all(&dir).map_err(|e| error(format!("Nao foi possivel criar a pasta de capturas: {e}")))?;
    let file = dir.join(format!("DroidDock-{}.png", Local::now().format("%Y%m%d-%H%M%S")));
    let bytes = adb_client::exec_bytes(&serial, "exec:screencap -p", 30_000)?;
    if bytes.len() < 8 {
        return Err("screencap nao devolveu bytes validos.".to_owned());
    }
    fs::write(&file, bytes).map_err(|e| error(format!("Falha ao salvar captura: {e}")))?;
    Ok(file.display().to_string())
}

#[tauri::command]
fn is_apk_path(path: &str) -> bool {
    Path::new(path).extension().is_some_and(|extension| extension.eq_ignore_ascii_case("apk"))
}

#[cfg_attr(not(test), allow(dead_code))]
fn logcat_level(line: &str) -> &'static str {
    match line.split_whitespace().nth(4) {
        Some("V") => "verbose",
        Some("D") => "debug",
        Some("I") => "info",
        Some("W") => "warn",
        Some("E") | Some("F") => "error",
        _ => "info",
    }
}

fn spawn_logcat_pipe_reader<R: std::io::Read + Send + 'static>(
    reader: R,
    tx: std::sync::mpsc::Sender<String>,
    stop: Arc<AtomicBool>,
) {
    thread::spawn(move || {
        for line in BufReader::new(reader).lines().map_while(Result::ok) {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            if !line.trim().is_empty() && tx.send(line).is_err() {
                break;
            }
        }
    });
}

fn spawn_logcat_batch_flusher(
    rx: std::sync::mpsc::Receiver<String>,
    app: AppHandle,
    stop: Arc<AtomicBool>,
) {
    thread::spawn(move || {
        const FLUSH_INTERVAL: Duration = Duration::from_millis(80);
        const MAX_BATCH: usize = 250;

        loop {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let first = match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(line) => line,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            };
            let mut batch = Vec::with_capacity(64);
            batch.push(first);
            let flush_at = Instant::now() + FLUSH_INTERVAL;
            while batch.len() < MAX_BATCH {
                let now = Instant::now();
                if now >= flush_at {
                    break;
                }
                match rx.recv_timeout(flush_at.saturating_duration_since(now)) {
                    Ok(line) => batch.push(line),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => break,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        let _ = app.emit("logcat-batch", batch);
                        return;
                    }
                }
            }
            let _ = app.emit("logcat-batch", batch);
        }
    });
}

fn stop_logcat_stream(state: &AppState) {
    let ended = state.logcat.lock().ok().and_then(|mut guard| guard.take());
    if let Some(mut session) = ended {
        session.stop.store(true, Ordering::Relaxed);
        let _ = session.child.kill();
        let _ = session.child.wait();
    }
}

#[tauri::command(async)]
fn start_logcat(serial: String, state: tauri::State<'_, AppState>, app: AppHandle) -> Result<(), String> {
    let already_streaming = state.logcat.lock().ok()
        .and_then(|guard| guard.as_ref().map(|session| session.serial == serial))
        .unwrap_or(false);
    if already_streaming { return Ok(()); }
    stop_logcat_stream(&state);
    let mut child = Command::new(state.binaries_dir.join("adb.exe"))
        .args(logcat_args(&serial))
        .current_dir(&state.binaries_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(0x0800_0000)
        .spawn()
        .map_err(|e| error(format!("Nao foi possivel iniciar adb logcat: {e}")))?;
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    if let Some(stdout) = child.stdout.take() {
        spawn_logcat_pipe_reader(stdout, tx.clone(), stop.clone());
    }
    if let Some(stderr) = child.stderr.take() {
        spawn_logcat_pipe_reader(stderr, tx, stop.clone());
    }
    spawn_logcat_batch_flusher(rx, app, stop.clone());
    *state.logcat.lock().map_err(|_| error("Leitor logcat indisponivel"))? =
        Some(LogcatSession { child, serial, stop });
    Ok(())
}

#[tauri::command(async)]
fn stop_logcat(state: tauri::State<'_, AppState>) {
    stop_logcat_stream(&state);
}

#[tauri::command]
fn pick_apk() -> Result<Option<String>, String> {
    Ok(rfd::FileDialog::new()
        .set_title("Selecionar APK para instalar")
        .add_filter("Pacotes Android", &["apk"])
        .pick_file()
        .map(|path| path.display().to_string()))
}

#[tauri::command(async)]
fn install_apk(serial: String, path: String, state: tauri::State<'_, AppState>) -> Result<String, String> {
    if !is_apk_path(&path) { return Err("Selecione um arquivo .apk valido.".to_owned()); }
    run_adb_with_timeout(&state, &["-s", &serial, "install", "-r", &path], Duration::from_secs(180))
}
#[tauri::command(async)]
fn device_shell(serial: String, command: String, state: tauri::State<'_, AppState>) -> Result<String, String> {
    shell(&state, &serial, &command)
}

#[tauri::command(async)]
fn emu_command(serial: String, command: String, state: tauri::State<'_, AppState>) -> Result<String, String> {
    run_adb(&state, &["-s", &serial, "emu", &command])
}

#[tauri::command]
fn pick_image() -> Result<Option<String>, String> {
    Ok(rfd::FileDialog::new()
        .set_title("Selecionar imagem de design")
        .add_filter("Imagens", &["png", "jpg", "jpeg", "webp"])
        .pick_file()
        .map(|path| path.display().to_string()))
}

#[tauri::command]
fn pick_file() -> Result<Option<String>, String> {
    Ok(rfd::FileDialog::new()
        .set_title("Selecionar arquivo para enviar ao dispositivo")
        .pick_file()
        .map(|path| path.display().to_string()))
}

#[tauri::command]
fn pick_save_path(filename: String) -> Result<Option<String>, String> {
    let clean = filename.trim();
    let fallback = if clean.is_empty() { "arquivo" } else { clean };
    Ok(rfd::FileDialog::new()
        .set_title("Salvar arquivo do dispositivo como...")
        .set_file_name(fallback)
        .save_file()
        .map(|path| path.display().to_string()))
}

#[tauri::command]
fn reveal_in_folder(path: String) -> Result<String, String> {
    use std::process::Command as ProcCommand;
    let target = path.trim().to_owned();
    if target.is_empty() {
        return Err("Nenhum arquivo para revelar.".to_owned());
    }
    #[cfg(target_os = "windows")]
    {
        ProcCommand::new("explorer")
            .args([format!("/select,{target}")])
            .creation_flags(0x0800_0000)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| error(format!("Nao foi possivel abrir o Explorer: {e}")))?;
    }
    #[cfg(not(target_os = "windows"))]
    {
        let parent = Path::new(&target).parent().map(|p| p.display().to_string()).unwrap_or(target.clone());
        ProcCommand::new("xdg-open")
            .arg(&parent)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| error(format!("Nao foi possivel abrir a pasta: {e}")))?;
    }
    Ok(target)
}

#[tauri::command(async)]
fn device_kind(serial: String, state: tauri::State<'_, AppState>) -> Result<DeviceKind, String> {
    if serial.trim().is_empty() {
        return Err("Selecione um dispositivo.".to_owned());
    }
    if serial.starts_with("emulator-") {
        return Ok(DeviceKind { serial, is_emulator: true, reason: "serial emulator-*".to_owned() });
    }
    let qemu = shell(&state, &serial, "getprop ro.kernel.qemu").unwrap_or_default();
    if qemu.trim() == "1" {
        return Ok(DeviceKind { serial, is_emulator: true, reason: "ro.kernel.qemu=1".to_owned() });
    }
    Ok(DeviceKind { serial, is_emulator: false, reason: "dispositivo fisico".to_owned() })
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct DeviceKind {
    serial: String,
    is_emulator: bool,
    reason: String,
}

#[tauri::command(async)]
fn read_image_data_url(path: String) -> Result<String, String> {
    let bytes = fs::read(&path).map_err(|e| error(format!("Nao foi possivel ler a imagem: {e}")))?;
    let ext = Path::new(&path).extension().and_then(|e| e.to_str()).unwrap_or("png").to_ascii_lowercase();
    let mime = match ext.as_str() { "jpg" | "jpeg" => "image/jpeg", "webp" => "image/webp", _ => "image/png" };
    use base64::Engine;
    Ok(format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes)))
}

#[tauri::command(async)]
fn start_record(serial: String, state: tauri::State<'_, AppState>) -> Result<String, String> {
    if state.record.lock().map_err(|_| error("Estado de gravacao indisponivel"))?.is_some() {
        return Err("Ja existe uma gravacao em andamento.".to_owned());
    }
    let remote = format!("/sdcard/droiddock-{}.mp4", Local::now().format("%Y%m%d-%H%M%S"));
    let local_dir = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
        .join("Pictures").join("DroidDock");
    fs::create_dir_all(&local_dir).map_err(|e| error(format!("Nao foi possivel criar a pasta de gravacoes: {e}")))?;
    let local = local_dir.join(Path::new(&remote).file_name().unwrap_or_default());
    let child = Command::new(state.binaries_dir.join("adb.exe"))
        .args(["-s", &serial, "shell", "screenrecord", "--time-limit", "180", &remote])
        .current_dir(&state.binaries_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .creation_flags(0x0800_0000)
        .spawn()
        .map_err(|e| error(format!("Nao foi possivel iniciar screenrecord: {e}")))?;
    *state.record.lock().map_err(|_| error("Estado de gravacao indisponivel"))? =
        Some(RecordSession { child, serial, remote_path: remote.clone(), local_path: local });
    Ok(remote)
}

#[tauri::command(async)]
fn stop_record(state: tauri::State<'_, AppState>) -> Result<String, String> {
    let session = state.record.lock().map_err(|_| error("Estado de gravacao indisponivel"))?.take();
    let Some(mut session) = session else { return Err("Nenhuma gravacao em andamento.".to_owned()); };
    let _ = session.child.kill();
    let _ = session.child.wait();
    thread::sleep(Duration::from_millis(800));
    run_adb(&state, &["-s", &session.serial, "pull", &session.remote_path, &session.local_path.display().to_string()])?;
    let _ = shell(&state, &session.serial, &format!("rm -f {}", session.remote_path));
    Ok(session.local_path.display().to_string())
}

#[tauri::command(async)]
fn record_running(state: tauri::State<'_, AppState>) -> bool {
    state.record.lock().map(|guard| guard.is_some()).unwrap_or(false)
}

fn replay_output_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Pictures")
        .join("DroidDock")
}

fn resolve_media_tool_uncached(name: &str) -> String {
    let file = format!("{name}.exe");
    let candidates = [
        std::env::var_os("FFMPEG_HOME").map(PathBuf::from).map(|dir| dir.join("bin").join(&file)),
        std::env::var_os("ProgramFiles").map(PathBuf::from).map(|dir| dir.join("ffmpeg").join("bin").join(&file)),
        Some(PathBuf::from("C:\\ffmpeg\\bin").join(&file)),
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from).map(|dir| dir.join("ffmpeg").join("bin").join(&file)),
    ];
    candidates
        .into_iter()
        .flatten()
        .find(|path| path.exists())
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| name.to_owned())
}

static FFMPEG_PATH: OnceLock<String> = OnceLock::new();
static FFPROBE_PATH: OnceLock<String> = OnceLock::new();

fn media_tool(name: &str) -> String {
    match name {
        "ffmpeg" => FFMPEG_PATH.get_or_init(|| resolve_media_tool_uncached("ffmpeg")).clone(),
        "ffprobe" => FFPROBE_PATH.get_or_init(|| resolve_media_tool_uncached("ffprobe")).clone(),
        other => resolve_media_tool_uncached(other),
    }
}

fn run_tool(exe: &str, args: &[String], timeout: Duration) -> Result<String, String> {
    let mut child = Command::new(exe)
        .args(args)
        .creation_flags(0x0800_0000)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Nao foi possivel executar {exe}: {e}"))?;
    let (out_handle, err_handle) = drain_pipes(&mut child);
    let status = wait_with_deadline(&mut child, timeout, &format!("{exe}"))?;
    let stdout = String::from_utf8_lossy(&out_handle.join().unwrap_or_default()).to_string();
    let stderr = String::from_utf8_lossy(&err_handle.join().unwrap_or_default()).to_string();
    if !status.success() {
        let detail = stderr.trim();
        return Err(if detail.is_empty() { format!("{exe} terminou com {status}") } else { detail.to_owned() });
    }
    Ok(stdout)
}

fn tool_args(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

fn probe_duration(ffprobe: &str, file: &Path) -> Option<f64> {
    let args = vec![
        "-v".to_owned(), "error".to_owned(),
        "-show_entries".to_owned(), "format=duration".to_owned(),
        "-of".to_owned(), "default=noprint_wrappers=1:nokey=1".to_owned(),
        file.display().to_string(),
    ];
    let raw = run_tool(ffprobe, &args, Duration::from_secs(60)).ok()?;
    raw.lines().next()?.trim().parse::<f64>().ok()
}

fn record_segment(
    adb: &Path,
    serial: &str,
    remote: &str,
    segment_seconds: u32,
    size: &str,
    stop: &Arc<AtomicBool>,
    current: &Arc<Mutex<Option<Child>>>,
) -> (bool, String) {
    let error_path = std::env::temp_dir().join(format!(
        "droiddock-replay-{}-{}.err",
        std::process::id(),
        remote.rsplit('/').next().unwrap_or("segment")
    ));
    let error_file = match fs::File::create(&error_path) {
        Ok(file) => file,
        Err(e) => return (false, format!("Nao foi possivel abrir o log do screenrecord: {e}")),
    };
    let mut command = Command::new(adb);
    command.args(["-s", serial, "shell", "screenrecord", "--time-limit", &segment_seconds.to_string()]);
    if !size.is_empty() {
        command.arg("--size").arg(size);
    }
    let child = match command
        .arg(remote)
        .creation_flags(0x0800_0000)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(error_file)
        .spawn()
    {
        Ok(child) => child,
        Err(e) => {
            let _ = fs::remove_file(&error_path);
            return (false, format!("Nao foi possivel iniciar screenrecord: {e}"));
        }
    };
    if let Ok(mut slot) = current.lock() {
        *slot = Some(child);
    }

    let deadline = Instant::now() + Duration::from_secs(u64::from(segment_seconds) + 20);
    let cancelled = loop {
        let finished = match current.lock() {
            Ok(mut slot) => match slot.as_mut() {
                Some(child) => matches!(child.try_wait(), Ok(Some(_))),
                None => true,
            },
            Err(_) => true,
        };
        if finished {
            break false;
        }
        if stop.load(Ordering::Relaxed) || Instant::now() >= deadline {
            break true;
        }
        thread::sleep(Duration::from_millis(60));
    };

    let taken = current.lock().ok().and_then(|mut slot| slot.take());
    let mut finalized = false;
    let mut detail = String::new();
    if let Some(mut child) = taken {
        if cancelled {
            let _ = child.kill();
        }
        let status = child.wait();
        finalized = !cancelled && status.map(|status| status.success()).unwrap_or(false);
    }
    if !finalized {
        detail = fs::read_to_string(&error_path).unwrap_or_default().trim().to_owned();
        let _ = fs::remove_file(&error_path);
        if detail.is_empty() && cancelled {
            detail = "segmento interrompido no meio (mp4 sem moov atom, descartado)".to_owned();
        }
    } else {
        let _ = fs::remove_file(&error_path);
    }
    (finalized, detail)
}

#[allow(clippy::too_many_arguments)]
fn replay_worker(
    adb: PathBuf,
    serial: String,
    dir: String,
    segment_seconds: u32,
    keep: u32,
    size: String,
    stop: Arc<AtomicBool>,
    current: Arc<Mutex<Option<Child>>>,
    progress: Arc<Mutex<ReplayProgress>>,
) {
    loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let sequence = match progress.lock() {
            Ok(mut guard) => {
                guard.next += 1;
                guard.next
            }
            Err(_) => return,
        };
        let remote = format!("{dir}/segment-{sequence:05}.mp4");
        let (finalized, detail) = record_segment(&adb, &serial, &remote, segment_seconds, &size, &stop, &current);
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let dropped = match progress.lock() {
            Ok(mut guard) => {
                if finalized {
                    guard.done.push(sequence);
                    guard.last_error.clear();
                } else {
                    guard.last_error = if detail.is_empty() { "screenrecord terminou sem mensagem".to_owned() } else { detail };
                }
                let mut dropped = Vec::new();
                while guard.done.len() > keep as usize {
                    dropped.push(guard.done.remove(0));
                }
                dropped
            }
            Err(_) => return,
        };
        for old in dropped {
            let _ = adb_client::exec_shell(
                &serial,
                &format!("rm -f '{dir}/segment-{old:05}.mp4'"),
                6_000,
            );
        }
    }
}

fn replay_status_of(state: &AppState) -> ReplayStatus {
    let ffmpeg = media_tool("ffmpeg");
    let Ok(guard) = state.replay.lock() else { return ReplayStatus::idle(ffmpeg) };
    let Some(session) = guard.as_ref() else { return ReplayStatus::idle(ffmpeg) };
    let (segments, last_error) = if session.ram_gop {
        (replay_buffer::segment_count(&session.serial), String::new())
    } else {
        match session.progress.lock() {
            Ok(progress) => (progress.done.len() as u32, progress.last_error.clone()),
            Err(_) => (0, String::new()),
        }
    };
    ReplayStatus {
        running: true,
        serial: session.serial.clone(),
        seconds: session.seconds,
        segment_seconds: session.segment_seconds,
        segments,
        capacity: session.keep,
        size: session.size.clone(),
        elapsed: session.started.elapsed().as_secs() as u32,
        last_error,
        output_dir: replay_output_dir().display().to_string(),
        ffmpeg: session.ffmpeg.clone(),
    }
}

fn stop_replay_worker(state: &AppState, app: &AppHandle, clean_device: bool) {
    let session = state.replay.lock().ok().and_then(|mut guard| guard.take());
    let Some(mut session) = session else { return };
    session.stop.store(true, Ordering::Relaxed);
    if let Ok(mut slot) = session.current.lock() {
        if let Some(child) = slot.as_mut() {
            let _ = child.kill();
        }
    }
    if let Some(worker) = session.worker.take() {
        let _ = worker.join();
    }
    if clean_device && !session.ram_gop && !session.remote_dir.is_empty() {
        let _ = shell(state, &session.serial, &format!("rm -rf {}", session.remote_dir));
    }
    emit_log(app, "info", "Buffer de replay desarmado.");
}

#[tauri::command(async)]
fn replay_status(state: tauri::State<'_, AppState>) -> ReplayStatus {
    replay_status_of(&state)
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReplayRequest {
    serial: String,
    #[serde(default)]
    segment_seconds: Option<u32>,
    #[serde(default)]
    seconds: Option<u32>,
    #[serde(default)]
    size: Option<String>,
}
#[tauri::command(async)]
fn start_replay(request: ReplayRequest, state: tauri::State<'_, AppState>, app: AppHandle) -> Result<ReplayStatus, String> {
    let ReplayRequest { serial, segment_seconds, seconds, size } = request;
    if state.replay.lock().map_err(|_| error("Estado do replay indisponivel"))?.is_some() {
        return Err("O buffer de replay ja esta ativo.".to_owned());
    }
    if serial.trim().is_empty() {
        return Err("Selecione um dispositivo antes de armar o buffer.".to_owned());
    }
    let ffmpeg = media_tool("ffmpeg");
    let banner = run_tool(&ffmpeg, &tool_args(&["-hide_banner", "-version"]), Duration::from_secs(30))
        .map_err(|e| format!("O buffer de replay precisa do ffmpeg para montar o clipe. {e}"))?;
    let banner = banner.lines().next().unwrap_or("ffmpeg").trim().to_owned();
    let segment_seconds = segment_seconds.unwrap_or(5).clamp(2, 30);
    let seconds = seconds.unwrap_or(30).clamp(10, 120);
    let keep = (seconds / segment_seconds) + 2;
    let size = size.unwrap_or_default().trim().to_owned();

    if mirror_stream::records_h264(&serial) {
        emit_log(
            &app,
            "info",
            format!("Buffer de replay armado em RAM (zero-encode H.264 GOPs, janela {seconds}s)."),
        );
        *state.replay.lock().map_err(|_| error("Estado do replay indisponivel"))? = Some(ReplaySession {
            stop: Arc::new(AtomicBool::new(false)),
            current: Arc::new(Mutex::new(None)),
            progress: Arc::new(Mutex::new(ReplayProgress::default())),
            worker: None,
            serial,
            remote_dir: String::new(),
            segment_seconds: 2,
            keep: (seconds / 2).max(4),
            seconds,
            size,
            started: Instant::now(),
            ffmpeg: banner,
            ram_gop: true,
        });
        return Ok(replay_status_of(&state));
    }

    let remote_dir = "/sdcard/droiddock-replay".to_owned();
    shell(&state, &serial, &format!("rm -rf {remote_dir} && mkdir -p {remote_dir}"))?;

    let stop = Arc::new(AtomicBool::new(false));
    let current: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
    let progress = Arc::new(Mutex::new(ReplayProgress::default()));
    let worker = {
        let adb = adb_exe(&state);
        let serial = serial.clone();
        let dir = remote_dir.clone();
        let size = size.clone();
        let (stop, current, progress) = (stop.clone(), current.clone(), progress.clone());
        thread::spawn(move || replay_worker(adb, serial, dir, segment_seconds, keep, size, stop, current, progress))
    };
    emit_log(&app, "info", format!(
        "Buffer de replay armado: segmentos de {segment_seconds}s, retendo ate {}s de tela{}",
        segment_seconds * keep,
        if size.is_empty() { String::new() } else { format!(" a {size}") }
    ));
    *state.replay.lock().map_err(|_| error("Estado do replay indisponivel"))? = Some(ReplaySession {
        stop,
        current,
        progress,
        worker: Some(worker),
        serial,
        remote_dir,
        segment_seconds,
        keep,
        seconds,
        size,
        started: Instant::now(),
        ffmpeg: banner,
        ram_gop: false,
    });
    Ok(replay_status_of(&state))
}

#[tauri::command(async)]
fn stop_replay(state: tauri::State<'_, AppState>, app: AppHandle) -> ReplayStatus {
    stop_replay_worker(&state, &app, true);
    replay_status_of(&state)
}

fn save_ram_gop_clip(
    serial: &str,
    wanted_seconds: u32,
    app: &AppHandle,
) -> Option<Result<ReplayClip, String>> {
    let footage = replay_buffer::export(serial, wanted_seconds)?;
    let out_dir = replay_output_dir();
    if let Err(e) = fs::create_dir_all(&out_dir) {
        return Some(Err(format!("Nao foi possivel criar {}: {e}", out_dir.display())));
    }
    let stamp = Local::now().format("%Y%m%d-%H%M%S").to_string();
    let final_path = out_dir.join(format!("DroidDock-replay-{stamp}.mp4"));
    let temp = std::env::temp_dir().join(format!("droiddock-ram-replay-{stamp}"));
    if let Err(e) = fs::create_dir_all(&temp) {
        return Some(Err(format!("Nao foi possivel criar pasta temporaria: {e}")));
    }
    let raw_h264 = temp.join("stream.h264");
    if let Err(e) = fs::write(&raw_h264, &footage.annex_b) {
        let _ = fs::remove_dir_all(&temp);
        return Some(Err(format!("Falha ao gravar buffer H.264 temporario: {e}")));
    }
    let ffmpeg = media_tool("ffmpeg");
    let ffprobe = media_tool("ffprobe");
    let fps_arg = format!("{:.2}", footage.fps.clamp(15.0, 120.0));
    let mux = run_tool(
        &ffmpeg,
        &vec![
            "-hide_banner".to_owned(),
            "-loglevel".to_owned(),
            "error".to_owned(),
            "-y".to_owned(),
            "-f".to_owned(),
            "h264".to_owned(),
            "-r".to_owned(),
            fps_arg.clone(),
            "-i".to_owned(),
            raw_h264.display().to_string(),
            "-c:v".to_owned(),
            "copy".to_owned(),
            "-movflags".to_owned(),
            "+faststart".to_owned(),
            final_path.display().to_string(),
        ],
        Duration::from_secs(120),
    );
    if let Err(err) = mux {
        let _ = fs::remove_dir_all(&temp);
        return Some(Err(format!("Falha ao empacotar GOPs H.264 com ffmpeg: {err}")));
    }
    let _ = fs::remove_dir_all(&temp);
    let seconds = probe_duration(&ffprobe, &final_path).unwrap_or(footage.seconds);
    let bytes = fs::metadata(&final_path).map(|m| m.len()).unwrap_or(0);
    let path = final_path.display().to_string();
    emit_log(
        app,
        "info",
        format!("Replay RAM GOP salvo instantaneamente: {path} ({seconds:.1}s, {bytes} bytes)"),
    );
    Some(Ok(ReplayClip {
        path,
        seconds,
        bytes,
        segments: footage.segments,
        note: "Montado em zero-copy a partir do buffer H.264 em RAM.".to_owned(),
    }))
}

#[tauri::command(async)]
fn save_replay(state: tauri::State<'_, AppState>, app: AppHandle) -> Result<ReplayClip, String> {
    let session = state.replay.lock().map_err(|_| error("Estado do replay indisponivel"))?.take();
    let Some(mut session) = session else {
        return Err("Arme o buffer de replay antes de salvar um clipe.".to_owned());
    };
    session.stop.store(true, Ordering::Relaxed);
    if let Ok(mut slot) = session.current.lock() {
        if let Some(child) = slot.as_mut() {
            let _ = child.kill();
        }
    }
    if let Some(worker) = session.worker.take() {
        let _ = worker.join();
    }

    if session.ram_gop {
        if let Some(res) = save_ram_gop_clip(&session.serial, session.seconds, &app) {
            return res;
        }
        return Err("O buffer H.264 em RAM ainda nao recebeu quadros suficientes. Movimente a tela e tente novamente.".to_owned());
    }

    let (done, last_error) = session
        .progress
        .lock()
        .map(|progress| (progress.done.clone(), progress.last_error.clone()))
        .unwrap_or_default();
    if done.is_empty() {
        if !session.remote_dir.is_empty() {
            let _ = shell(&state, &session.serial, &format!("rm -rf {}", session.remote_dir));
        }
        if let Some(res) = save_ram_gop_clip(&session.serial, session.seconds, &app) {
            return res;
        }
        return Err(if last_error.is_empty() {
            "O buffer ainda nao finalizou nenhum segmento. Deixe-o ativo alguns segundos e tente de novo.".to_owned()
        } else {
            format!("Nenhum segmento foi gravado. screenrecord respondeu: {last_error}")
        });
    }
    let wanted = (session.seconds / session.segment_seconds) + 1;
    let mut ordered: Vec<u32> = done.iter().rev().take(wanted as usize).copied().collect();
    ordered.reverse();

    let out_dir = replay_output_dir();
    fs::create_dir_all(&out_dir).map_err(|e| format!("Nao foi possivel criar {}: {e}", out_dir.display()))?;
    let stamp = Local::now().format("%Y%m%d-%H%M%S").to_string();
    let final_path = out_dir.join(format!("DroidDock-replay-{stamp}.mp4"));
    let temp = std::env::temp_dir().join(format!("droiddock-replay-{stamp}"));
    fs::create_dir_all(&temp).map_err(|e| format!("Nao foi possivel criar a pasta temporaria: {e}"))?;

    let mut local_files: Vec<PathBuf> = Vec::new();
    for sequence in &ordered {
        let remote = format!("{}/segment-{sequence:05}.mp4", session.remote_dir);
        let local = temp.join(format!("segment-{sequence:05}.mp4"));
        let local_text = local.display().to_string();
        match run_adb_with_timeout(&state, &["-s", &session.serial, "pull", &remote, &local_text], Duration::from_secs(120)) {
            Ok(_) => {
                if local.exists() {
                    local_files.push(local);
                }
            }
            Err(e) => eprintln!("[replay] pull de {remote} falhou: {e}"),
        }
    }
    let _ = run_adb(&state, &["-s", &session.serial, "shell", &format!("rm -rf {}", session.remote_dir)]);
    if local_files.is_empty() {
        let _ = fs::remove_dir_all(&temp);
        return Err(format!(
            "Os {} segmentos nao puderam ser copiados do dispositivo. Rode `adb pull {}` manualmente para ver o erro.",
            ordered.len(),
            session.remote_dir
        ));
    }

    let list_path = temp.join("segments.txt");
    let mut list = String::new();
    for file in &local_files {
        let path = file.display().to_string().replace('\\', "/").replace('\'', "'\\''");
        list.push_str(&format!("file '{path}'\n"));
    }
    fs::write(&list_path, list).map_err(|e| format!("Nao foi possivel escrever a lista de segmentos: {e}"))?;

    let ffmpeg = media_tool("ffmpeg");
    let ffprobe = media_tool("ffprobe");
    let full = temp.join("full.mp4");
    let full_text = full.display().to_string();
    let list_text = list_path.display().to_string();
    run_tool(&ffmpeg, &vec![
        "-hide_banner".to_owned(), "-loglevel".to_owned(), "error".to_owned(), "-y".to_owned(),
        "-f".to_owned(), "concat".to_owned(), "-safe".to_owned(), "0".to_owned(),
        "-i".to_owned(), list_text,
        "-c".to_owned(), "copy".to_owned(), full_text,
    ], Duration::from_secs(300))
        .map_err(|e| format!("Nao foi possivel concatenar os segmentos: {e}"))?;

    let total = probe_duration(&ffprobe, &full).unwrap_or(0.0);
    let target = f64::from(session.seconds);
    let mut note = String::new();
    if total > target + 0.5 {
        let final_text = final_path.display().to_string();
        let cut = run_tool(&ffmpeg, &vec![
            "-hide_banner".to_owned(), "-loglevel".to_owned(), "error".to_owned(), "-y".to_owned(),
            "-sseof".to_owned(), format!("-{target}"),
            "-i".to_owned(), full.display().to_string(),
            "-c".to_owned(), "copy".to_owned(),
            "-t".to_owned(), format!("{target}"),
            "-avoid_negative_ts".to_owned(), "make_zero".to_owned(),
            final_text.clone(),
        ], Duration::from_secs(300));
        if cut.is_err() {
            run_tool(&ffmpeg, &vec![
                "-hide_banner".to_owned(), "-loglevel".to_owned(), "error".to_owned(), "-y".to_owned(),
                "-sseof".to_owned(), format!("-{target}"),
                "-i".to_owned(), full.display().to_string(),
                "-c:v".to_owned(), "libx264".to_owned(), "-preset".to_owned(), "veryfast".to_owned(),
                "-crf".to_owned(), "23".to_owned(), "-pix_fmt".to_owned(), "yuv420p".to_owned(),
                "-an".to_owned(), final_text,
            ], Duration::from_secs(600))
                .map_err(|e| format!("Nao foi possivel cortar os {target}s finais: {e}"))?;
            note = "Recodificado em H.264: o corte por copia falhou nos timestamps do emulador.".to_owned();
        }
    } else {
        fs::copy(&full, &final_path).map_err(|e| format!("Nao foi possivel salvar o clipe: {e}"))?;
        note = format!("O buffer so tinha {total:.1}s de video; o clipe saiu com o que havia.");
    }
    let _ = fs::remove_dir_all(&temp);

    let seconds = probe_duration(&ffprobe, &final_path).unwrap_or(total);
    let bytes = fs::metadata(&final_path).map(|meta| meta.len()).unwrap_or(0);
    let path = final_path.display().to_string();
    emit_log(&app, "info", format!("Replay salvo: {path} ({seconds:.1}s, {} bytes)", bytes));
    Ok(ReplayClip { path, seconds, bytes, segments: local_files.len() as u32, note })
}

fn leave_wifi(app: &AppHandle, serial: &str) {
    if !connection::has_other_route(serial) {
        end_sessions(app, |view| view.serial == serial);
    }
    if let Some(state) = app.try_state::<AppState>() {
        let reading = state
            .logcat
            .lock()
            .is_ok_and(|logcat| logcat.as_ref().is_some_and(|logcat| logcat.serial == serial));
        if reading {
            stop_logcat_stream(&state);
        }
    }
}

#[tauri::command]
async fn wifi_disconnect(serial: String, app: AppHandle) -> Result<String, String> {
    let serial = serial.trim().to_owned();
    if serial.is_empty() {
        return Err("Informe o dispositivo para desconectar.".to_owned());
    }
    leave_wifi(&app, &serial);
    connection::disconnect(&serial).await
}

#[tauri::command]
async fn forget_known_device(id: String, app: AppHandle) -> Result<(), String> {
    for serial in connection::wireless_serials(&id) {
        leave_wifi(&app, &serial);
    }
    connection::forget(&id).await
}

fn studio_page() -> &'static str {
    "studio.html"
}

fn capture_window_title() -> &'static str {
    "DroidDock - Janela de captura"
}

fn studio_url() -> WebviewUrl {
    WebviewUrl::App(studio_page().into())
}

#[tauri::command(async)]
fn open_studio(
    serial: String,
    options: MirrorOptions,
    state: tauri::State<'_, AppState>,
    app: AppHandle,
) -> Result<(), String> {
    if let Some(window) = app.get_webview_window("studio") {
        close_studio(&app);
        let _ = window.destroy();
    }

    *state.studio_request.lock().map_err(|_| error("Estado do Studio indisponivel"))? =
        Some(StudioRequest { serial, options });

    let studio_url = studio_url();

    let window = WebviewWindowBuilder::new(&app, "studio", studio_url)
        .title(capture_window_title())
        .inner_size(450.0, 920.0)
        .min_inner_size(320.0, 480.0)
        .decorations(true)
        .resizable(true)
        .background_color(tauri::window::Color(0, 0, 0, 255))
        .center()
        .build()
        .map_err(|e| error(format!("Nao foi possivel abrir o modo Studio: {e}")))?;
    let _ = window.show();
    let _ = window.set_focus();
    Ok(())
}

#[tauri::command(async)]
fn studio_bootstrap(state: tauri::State<'_, AppState>) -> Result<Option<StudioBootstrap>, String> {
    let request = state.studio_request.lock().map_err(|_| error("Estado do Studio indisponivel"))?
        .as_ref()
        .map(|item| StudioBootstrap { serial: item.serial.clone(), options: item.options.clone() });
    Ok(request)
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct StudioBootstrap {
    serial: String,
    options: MirrorOptions,
}

#[tauri::command(async)]
fn save_profile(name: String, options: MirrorOptions, state: tauri::State<'_, AppState>) -> Result<(), String> {
    let mut profiles: HashMap<String, MirrorOptions> = fs::read_to_string(&state.profiles_path)
        .ok().and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default();
    profiles.insert(name, options);
    if let Some(parent) = state.profiles_path.parent() { fs::create_dir_all(parent).map_err(|e| e.to_string())?; }
    fs::write(&state.profiles_path, serde_json::to_vec_pretty(&profiles).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}

#[tauri::command(async)]
fn load_profiles(state: tauri::State<'_, AppState>) -> Result<HashMap<String, MirrorOptions>, String> {
    Ok(fs::read_to_string(&state.profiles_path).ok().and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default())
}

pub(crate) fn sdk_root() -> Option<PathBuf> {
    for var in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Some(dir) = std::env::var_os(var) {
            let path = PathBuf::from(dir);
            if path.exists() { return Some(path); }
        }
    }
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?.join("Android").join("Sdk");
    if local.exists() { Some(local) } else { None }
}

pub(crate) fn sdk_tool(root: &Path, name: &str) -> Option<PathBuf> {
    let exe = format!("{name}.bat");
    let candidates = [
        root.join("cmdline-tools").join("latest").join("bin").join(&exe),
        root.join("cmdline-tools").join("bin").join(&exe),
        root.join("tools").join("bin").join(&exe),
        root.join("tools").join(&exe),
        root.join("emulator").join(format!("{name}.exe")),
        root.join(format!("{name}.exe")),
    ];
    candidates.into_iter().find(|p| p.exists())
}

pub(crate) fn run_sdk_tool(path: &Path, args: &[&str], timeout: Duration) -> Result<String, String> {
    let mut child = Command::new(path)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(0x0800_0000)
        .spawn()
        .map_err(|e| error(format!("Nao foi possivel executar {}: {e}", path.display())))?;
    let mut out = child.stdout.take().ok_or_else(|| error("stdout indisponivel.".to_owned()))?;
    let mut err = child.stderr.take().ok_or_else(|| error("stderr indisponivel.".to_owned()))?;
    let out_reader = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = std::io::Read::read_to_end(&mut out, &mut buf);
        buf
    });
    let err_reader = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = std::io::Read::read_to_end(&mut err, &mut buf);
        buf
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() >= deadline => {
                kill_process_tree(child.id());
                let _ = child.kill();
                break None;
            }
            Ok(None) => thread::sleep(Duration::from_millis(25)),
            Err(_) => {
                let _ = child.kill();
                break None;
            }
        }
    };
    let out_bytes = out_reader.join().unwrap_or_default();
    let err_bytes = err_reader.join().unwrap_or_default();
    let stdout = String::from_utf8_lossy(&out_bytes).trim().to_owned();
    let stderr = String::from_utf8_lossy(&err_bytes).trim().to_owned();
    match status {
        Some(status) if status.success() => Ok(if stdout.is_empty() { stderr } else { stdout }),
        Some(_) => Err(if stderr.is_empty() { stdout } else { stderr }),
        None => Err(error(format!("{} nao respondeu em {}s.", path.display(), timeout.as_secs()))),
    }
}

fn kill_process_tree(pid: u32) {
    let _ = Command::new("taskkill")
        .args(["/F", "/T", "/PID", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000)
        .status();
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AvdInfo {
    pub(crate) name: String,
    pub(crate) device: String,
    pub(crate) target: String,
    pub(crate) abi: String,
    pub(crate) path: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DeviceProfile {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) oem: String,
    pub(crate) tag: String,
    pub(crate) category: String,
}

#[tauri::command(async)]
fn list_device_profiles() -> Result<Vec<DeviceProfile>, String> {
    devtools::list_device_profiles_native()
}

pub(crate) fn profile_category(p: &DeviceProfile) -> &'static str {
    let tag = p.tag.as_str();
    if tag.contains("tv") { return "TV"; }
    if tag.contains("wear") { return "Watch"; }
    if tag.contains("automotive") { return "Automotive"; }
    if tag.contains("desktop") { return "Desktop"; }
    let name = p.name.to_lowercase();
    if name.contains("fold") || name.contains("flip") || name.contains("rollable") { return "Foldable"; }
    if name.contains("tablet") || name.contains("nexus 7") || name.contains("nexus 9") || name.contains("nexus 10") || name.contains("pixel c") { return "Tablet"; }
    "Phone"
}

#[tauri::command(async)]
fn sdk_status() -> Result<serde_json::Value, String> {
    let Some(root) = sdk_root() else {
        return Ok(serde_json::json!({ "found": false, "root": "", "avdmanager": false, "emulator": false, "sdkmanager": false }));
    };
    Ok(serde_json::json!({
        "found": true,
        "root": root.display().to_string(),
        "avdmanager": sdk_tool(&root, "avdmanager").is_some(),
        "emulator": sdk_tool(&root, "emulator").is_some(),
        "sdkmanager": sdk_tool(&root, "sdkmanager").is_some(),
    }))
}

#[tauri::command(async)]
fn list_avds() -> Result<Vec<AvdInfo>, String> {
    devtools::list_avds_native()
}

#[tauri::command(async)]
fn list_system_images() -> Result<Vec<String>, String> {
    devtools::list_system_images_native()
}

#[tauri::command(async)]
fn create_avd(name: String, image: String, device: Option<String>) -> Result<String, String> {
    let Some(root) = sdk_root() else { return Err("Android SDK nao encontrado.".to_owned()); };
    let Some(avdmanager) = sdk_tool(&root, "avdmanager") else { return Err("avdmanager nao encontrado no SDK.".to_owned()); };
    let mut args = vec!["create", "avd", "-n", &name, "-k", &image, "-f"];
    let dev;
    if let Some(d) = device.as_deref().filter(|d| !d.trim().is_empty()) { dev = d.to_owned(); args.extend(["-d", &dev]); }
    let out = run_sdk_tool(&avdmanager, &args, Duration::from_secs(60))?;
    ensure_avd_gpu_config(&name);
    Ok(out)
}

fn avd_dir(name: &str) -> Option<PathBuf> {
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from)?;
    let p = home.join(".android").join("avd").join(format!("{name}.avd"));
    if p.exists() { Some(p) } else { None }
}

fn ensure_avd_gpu_config(name: &str) {
    let Some(dir) = avd_dir(name) else { return; };
    let _ = fs::remove_file(dir.join("multiinstance.lock"));
    let _ = fs::remove_dir_all(dir.join("hardware-qemu.ini.lock"));

    let config_path = dir.join("config.ini");
    if let Ok(content) = fs::read_to_string(&config_path) {
        let mut modified = false;
        let mut seen_gpu_enabled = false;
        let mut seen_gpu_mode = false;
        let mut seen_gltransport = false;
        let mut lines: Vec<String> = Vec::new();
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("hw.gpu.enabled") {
                seen_gpu_enabled = true;
                if !trimmed.contains("yes") && !trimmed.contains("true") {
                    lines.push("hw.gpu.enabled = yes".to_string());
                    modified = true;
                    continue;
                }
            } else if trimmed.starts_with("hw.gpu.mode") {
                seen_gpu_mode = true;
                if !trimmed.contains("host") {
                    lines.push("hw.gpu.mode = host".to_string());
                    modified = true;
                    continue;
                }
            } else if trimmed.starts_with("hw.gltransport") && !trimmed.starts_with("hw.gltransport.") {
                seen_gltransport = true;
                if !trimmed.contains("asg") {
                    lines.push("hw.gltransport = asg".to_string());
                    modified = true;
                    continue;
                }
            }
            lines.push(line.to_string());
        }
        if !seen_gpu_enabled {
            lines.push("hw.gpu.enabled = yes".to_string());
            modified = true;
        }
        if !seen_gpu_mode {
            lines.push("hw.gpu.mode = host".to_string());
            modified = true;
        }
        if !seen_gltransport {
            lines.push("hw.gltransport = asg".to_string());
            modified = true;
        }
        if modified {
            let _ = fs::write(&config_path, lines.join("\r\n"));
        }
    }
}

#[tauri::command(async)]
fn delete_avd(name: String) -> Result<String, String> {
    let Some(root) = sdk_root() else { return Err("Android SDK nao encontrado.".to_owned()); };
    let Some(avdmanager) = sdk_tool(&root, "avdmanager") else { return Err("avdmanager nao encontrado no SDK.".to_owned()); };
    run_sdk_tool(&avdmanager, &["delete", "avd", "-n", &name], Duration::from_secs(30))
}

static EMULATOR_PIDS: OnceLock<Mutex<HashMap<String, u32>>> = OnceLock::new();
static CANCELLED_AVDS: OnceLock<Mutex<std::collections::HashSet<String>>> = OnceLock::new();

fn emulator_pids() -> &'static Mutex<HashMap<String, u32>> {
    EMULATOR_PIDS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cancelled_avds() -> &'static Mutex<std::collections::HashSet<String>> {
    CANCELLED_AVDS.get_or_init(|| Mutex::new(std::collections::HashSet::new()))
}

#[tauri::command(async)]
fn start_avd(
    name: String,
    headless: Option<bool>,
    gpu: Option<String>,
    app: AppHandle,
) -> Result<String, String> {
    let Some(root) = sdk_root() else { return Err("Android SDK nao encontrado.".to_owned()); };
    let Some(emulator) = sdk_tool(&root, "emulator") else { return Err("emulator.exe nao encontrado no SDK.".to_owned()); };

    if let Ok(mut cancelled) = cancelled_avds().lock() {
        cancelled.remove(&name);
    }

    ensure_avd_gpu_config(&name);

    let is_headless = headless.unwrap_or(true);
    let gpu_mode = gpu.as_deref().filter(|s| !s.trim().is_empty()).unwrap_or("host");

    let mut cmd = Command::new(emulator);
    cmd.args(["-avd", &name, "-no-boot-anim"]);

    if is_headless {
        cmd.arg("-no-window");
    }

    cmd.args(["-gpu", gpu_mode]);

    cmd.env("ANDROID_SDK_ROOT", &root)
        .env("ANDROID_HOME", &root);
    if let Some(dir) = avd_dir(&name).and_then(|d| d.parent().map(|p| p.to_path_buf())) {
        cmd.env("ANDROID_AVD_HOME", dir);
    }

    let log_path = std::env::temp_dir().join(format!("droiddock-emulator-{name}.log"));
    let log_out = fs::File::create(&log_path).ok();
    let log_err = log_out.as_ref().and_then(|f| f.try_clone().ok());
    cmd.stdin(Stdio::null())
        .stdout(log_out.map(Stdio::from).unwrap_or_else(Stdio::null))
        .stderr(log_err.map(Stdio::from).unwrap_or_else(Stdio::null))
        .creation_flags(0x0800_0000);

    let mut child = cmd
        .spawn()
        .map_err(|e| error(format!("Nao foi possivel iniciar o emulador: {e}")))?;
    let child_pid = child.id();
    if let Ok(mut map) = emulator_pids().lock() {
        map.insert(name.clone(), child_pid);
    }

    let started = name.clone();
    thread::spawn(move || {
        let ended = child.wait();
        if let Ok(mut map) = emulator_pids().lock() {
            if map.get(&started).copied() == Some(child_pid) {
                map.remove(&started);
            }
        }
        let cancelled = cancelled_avds().lock().is_ok_and(|mut set| set.remove(&started));
        let failed = !cancelled && !ended.is_ok_and(|status| status.success());
        let message = failed.then(|| {
            let log = fs::read_to_string(&log_path).unwrap_or_default();
            let reason = last_log_line(&log);
            emit_log(&app, "error", format!("Emulador {started} encerrou. {reason} ({})", log_path.display()));
            format!("O emulador {started} fechou. {reason}").trim_end().to_owned()
        });
        let _ = app.emit("emulator-exited", serde_json::json!({ "name": started, "message": message }));
    });

    Ok(format!("Iniciando {name}..."))
}

fn last_log_line(log: &str) -> String {
    let line = log.lines().rev().map(str::trim).find(|line| !line.is_empty()).unwrap_or_default();
    line.chars().take(180).collect()
}

#[tauri::command(async)]
fn stop_avd(
    serial: String,
    name: Option<String>,
    state: tauri::State<'_, AppState>,
) -> Result<String, String> {
    let target = serial.trim();
    let explicit_name = name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let resolved_name = explicit_name.or_else(|| {
        if !target.starts_with("emulator-") && !target.is_empty() {
            return Some(target.to_owned());
        }
        run_adb_with_timeout(&state, &["-s", target, "emu", "avd", "name"], Duration::from_secs(2))
            .ok()
            .and_then(|raw| {
                raw.lines()
                    .map(str::trim)
                    .find(|line| !line.is_empty() && !line.eq_ignore_ascii_case("ok"))
                    .map(str::to_owned)
            })
    });

    if let Some(ref avd) = resolved_name {
        if let Ok(mut cancelled) = cancelled_avds().lock() {
            cancelled.insert(avd.clone());
        }
    }

    let emu_kill_res = if target.starts_with("emulator-") {
        run_adb_with_timeout(&state, &["-s", target, "emu", "kill"], Duration::from_secs(4))
    } else {
        Err(String::new())
    };

    let tracked_pid = resolved_name
        .as_ref()
        .and_then(|avd| emulator_pids().lock().ok().and_then(|mut map| map.remove(avd)))
        .or_else(|| {
            emulator_pids().lock().ok().and_then(|mut map| {
                if map.len() == 1 {
                    let only_key = map.keys().next().cloned()?;
                    if let Ok(mut cancelled) = cancelled_avds().lock() {
                        cancelled.insert(only_key.clone());
                    }
                    map.remove(&only_key)
                } else {
                    None
                }
            })
        });

    if emu_kill_res.is_ok() {
        return Ok(String::new());
    }

    if let Some(pid) = tracked_pid {
        kill_process_tree(pid);
        return Ok(String::new());
    }

    if let Some(port_num) = target.strip_prefix("emulator-") {
        if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            let running_dir = local.join("Temp").join("avd").join("running");
            if let Ok(entries) = fs::read_dir(&running_dir) {
                for entry in entries.flatten() {
                    let fname = entry.file_name().to_string_lossy().to_string();
                    if let Some(rest) = fname.strip_prefix("pid_").and_then(|s| s.strip_suffix(".ini")) {
                        if let Ok(pid) = rest.parse::<u32>() {
                            if let Ok(content) = fs::read_to_string(entry.path()) {
                                if content.lines().any(|l| l.trim() == format!("port.serial={port_num}")) {
                                    kill_process_tree(pid);
                                    return Ok(String::new());
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    emu_kill_res
}

#[tauri::command(async)]
fn avd_name(serial: String, state: tauri::State<'_, AppState>) -> Result<String, String> {
    let raw = run_adb(&state, &["-s", &serial, "emu", "avd", "name"])?;
    Ok(raw
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.eq_ignore_ascii_case("ok"))
        .unwrap_or("")
        .to_owned())
}

#[tauri::command(async)]
fn install_system_image(image: String) -> Result<String, String> {
    let Some(root) = sdk_root() else { return Err("Android SDK nao encontrado.".to_owned()); };
    let Some(sdkmanager) = sdk_tool(&root, "sdkmanager") else { return Err("sdkmanager nao encontrado no SDK.".to_owned()); };
    run_sdk_tool(&sdkmanager, &[&image], Duration::from_secs(600))
}

pub fn run() {
    if let Some(settings) = mcp_bridge::requested(std::env::args()) {
        if let Err(e) = mcp_bridge::run(&settings) {
            eprintln!("a ponte MCP parou: {e}");
        }
        return;
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| background::reveal(app)))
        .setup(|app| {
            let binaries_dir = binary_dir(app.handle())?;
            adb_client::init_adb_path(binaries_dir.join("adb.exe"));
            adb_client::spawn_device_tracker();
            let data_dir = app.path().app_data_dir()?;
            connection::start(app.handle().clone(), data_dir.join("known-devices.json"));
            background::load(data_dir.join("preferences.json"));
            background::install_tray(app.handle())?;
            updates::start(app.handle());
            if let Err(e) = mcp::restore(data_dir.join("mcp.json"), &binaries_dir) {
                emit_log(app.handle(), "error", format!("Servidor MCP nao iniciado. {e}"));
            }
            let profiles_path = data_dir.join("profiles.json");
            app.manage(AppState {
                binaries_dir,
                session: Mutex::new(None),
                logcat: Mutex::new(None),
                record: Mutex::new(None),
                replay: Mutex::new(None),
                profiles_path,
                studio_request: Mutex::new(None),
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            let app = window.app_handle();
            match event {
                tauri::WindowEvent::CloseRequested { api, .. } => {
                    api.prevent_close();
                    if window.label() == "main" {
                        if let Some(main) = app.get_webview_window("main") {
                            background::close_main(&main);
                        }
                    } else {
                        close_studio(app);
                        let _ = window.destroy();
                    }
                }
                tauri::WindowEvent::Destroyed if window.label() == "studio" => close_studio(app),
                tauri::WindowEvent::Resized(size) => {
                    mirror_stream::set_presented(window.label(), size.width > 0 && size.height > 0);
                }
                _ => {}
            }
        })
        .invoke_handler(tauri::generate_handler![
            list_devices, device_info, stop_mirror, start_logcat, stop_logcat,
            send_key, screenshot, pick_apk, install_apk, open_studio, wifi_disconnect, forget_known_device,
            save_profile, load_profiles, studio_bootstrap, display_geometry, window_command, start_replay, stop_replay, replay_status, save_replay,
            device_shell, emu_command, pick_image, pick_file, pick_save_path, reveal_in_folder, clipboard::copy_file_to_clipboard,
            device_kind, read_image_data_url,
            start_record, stop_record, record_running,
            sdk_status, list_avds, list_system_images, list_device_profiles, create_avd, delete_avd, start_avd, stop_avd, avd_name, install_system_image,
            adb_client::screen_png,
            native_mirror::start_mirror, native_mirror::set_mirror_bounds,
            native_mirror::float_window,
            background::background_preferences, background::set_background_preferences,
            background::set_tray_labels,
            updates::check_for_updates, updates::install_update, updates::open_release_page,
            connection::known_devices, connection::connect_known_device, connection::wifi_connect,
            wifi_setup::connect_wifi, wifi_setup::wifi_pair, wifi_setup::wifi_pair_by_qr,
            wifi_setup::cancel_wifi_pairing,
            mirror_stream::start_canvas_mirror, mirror_stream::mirror_sessions,
            mirror_stream::emulator_ready,
            devtools::pkg_list, devtools::pkg_detail, devtools::pkg_action, devtools::pkg_launch,
            devtools::intent_send, devtools::fs_list, devtools::fs_push, devtools::fs_pull, devtools::fs_delete,
            devtools::fs_mkdir, devtools::fs_storage, devtools::snapshot_list, devtools::snapshot_save,
            devtools::snapshot_load, devtools::snapshot_delete, devtools::perf_sample, devtools::battery_state,
            devtools::connectivity_state, devtools::live_telemetry, devtools::cellular_state, devtools::sensor_state, devtools::display_state,
            devtools::settings_get, devtools::settings_put, devtools::a11y_dump, devtools::a11y_tap,
            devtools::screen_data_url, devtools::catalog_list, devtools::catalog_install,
            devtools::catalog_install_status, devtools::emulator_info, devtools::logcat_export,
            devtools::app_log_export,
            devtools::bug_capture, devtools::net_throttle, devtools::adb_server_version,
            proxy::proxy_start, proxy::proxy_stop, proxy::proxy_status, proxy::proxy_requests,
            proxy::proxy_requests_summary, proxy::proxy_request_detail,
            proxy::proxy_clear, proxy::proxy_export_har, proxy::proxy_curl, proxy::proxy_install_ca,
            mcp::mcp_start, mcp::mcp_stop, mcp::mcp_status, mcp::mcp_list_tools, mcp::mcp_config_snippet,
            mcp::mcp_proxy_note,
            mcp_agents::mcp_detect_agents, mcp_agents::mcp_connect_agent,
            mcp_agents::mcp_disconnect_agent, mcp_agents::mcp_install_agent_skill
        ])
        .run(tauri::generate_context!())
        .expect("erro ao executar DroidDock");
}

#[cfg(test)]
mod tests {
    use super::{
        capture_window_title, concrete, is_apk_path, last_log_line, locate_binary_dir, logcat_args, logcat_level,
        media_tool, mirror_args, parse_display_size, parse_refresh_rate, parse_surface_orientation,
        replay_output_dir, studio_page, studio_url, MirrorOptions,
    };
    use tauri::WebviewUrl;
    use std::{fs, time::{SystemTime, UNIX_EPOCH}};

    use super::run_sdk_tool;
    use std::path::Path;
    use std::time::{Duration, Instant};

    #[test]
    fn a_closed_emulator_reports_the_last_thing_it_said() {
        assert_eq!(last_log_line("INFO boot\nFATAL not enough disk space\n\n  \n"), "FATAL not enough disk space");
        assert_eq!(last_log_line(""), "");
        assert_eq!(last_log_line(&"x".repeat(500)).len(), 180);
    }

    #[test]
    fn sdk_tool_output_larger_than_the_pipe_buffer_does_not_deadlock() {
        let started = Instant::now();
        let listing = run_sdk_tool(
            Path::new("cmd.exe"),
            &["/c", "for /l %i in (1,1,6000) do @echo 0123456789012345678901234567890123456789"],
            Duration::from_secs(20),
        )
        .unwrap();
        assert!(listing.lines().count() >= 6000, "lines={}", listing.lines().count());
        assert!(started.elapsed() < Duration::from_secs(15), "took {:?}", started.elapsed());
    }

    #[test]
    fn a_hung_sdk_tool_is_killed_at_the_deadline() {
        let started = Instant::now();
        let result = run_sdk_tool(
            Path::new("cmd.exe"),
            &["/c", "ping -n 20 127.0.0.1 > NUL"],
            Duration::from_secs(2),
        );
        assert!(result.is_err(), "expected a deadline error");
        assert!(started.elapsed() < Duration::from_secs(12), "took {:?}", started.elapsed());
    }
    #[test]
    fn locates_scrcpy_in_the_nsis_up_resource_directory() {
        let suffix = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("droiddock-resource-test-{suffix}"));
        let working_dir = root.join("working");
        let resource_dir = root.join("installed");
        let bundled_dir = resource_dir.join("_up_").join("scrcpy-win64-v4.1");
        fs::create_dir_all(&working_dir).unwrap();
        fs::create_dir_all(&bundled_dir).unwrap();
        fs::write(bundled_dir.join("adb.exe"), []).unwrap();
        fs::write(bundled_dir.join("scrcpy.exe"), []).unwrap();

        assert_eq!(locate_binary_dir(&working_dir, &resource_dir).unwrap(), bundled_dir);

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn studio_uses_the_bundled_page() {
        assert_eq!(studio_page(), "studio.html");
    }

    #[test]
    fn studio_url_never_depends_on_vite() {
        match studio_url() {
            WebviewUrl::App(path) => assert_eq!(path, std::path::Path::new("studio.html")),
            WebviewUrl::External(_) => panic!("Janela de captura nao pode depender do Vite"),
            _ => panic!("Janela de captura deve usar um asset interno"),
        }
    }

    #[test]
    fn capture_window_has_a_single_purpose_title() {
        assert_eq!(capture_window_title(), "DroidDock - Janela de captura");
    }

    #[test]
    fn native_quality_is_the_default() {
        assert_eq!(MirrorOptions::default().max_size, -1);
    }

    #[test]
    fn default_session_enables_the_pc_keyboard() {
        let options = MirrorOptions::default();
        let args = mirror_args("device", &options, "DroidDock");
        assert!(options.keyboard_uhid);
        assert!(args.iter().any(|arg| arg == "--keyboard=uhid"));
    }

    #[test]
    fn borderless_can_be_disabled() {
        let mut options = MirrorOptions::default();
        options.borderless = false;
        assert!(!mirror_args("device", &options, "DroidDock").iter().any(|arg| arg == "--window-borderless"));
    }

    #[test]
    fn logcat_uses_the_selected_adb_device_and_threadtime_format() {
        assert_eq!(logcat_args("R5CT123"), vec!["-s", "R5CT123", "logcat", "-v", "threadtime", "-T", "200"]);
    }

    #[test]
    fn parses_logcat_priorities_for_the_ui_filter() {
        assert_eq!(logcat_level("07-29 22:10:00.000 123 456 W Example: warning"), "warn");
        assert_eq!(logcat_level("07-29 22:10:00.000 123 456 E Example: error"), "error");
    }

    #[test]
    fn apk_picker_accepts_only_apk_files() {
        assert!(is_apk_path("C:\\Downloads\\release.apk"));
        assert!(!is_apk_path("C:\\Downloads\\release.zip"));
    }

    #[test]
    fn parses_override_size_as_the_effective_resolution() {
        let raw = "Physical size: 1200x2000\nOverride size: 1280x800\n";
        assert_eq!(parse_display_size(raw), Some((1280, 800)));
    }

    #[test]
    fn parses_physical_size_when_no_override() {
        let raw = "Physical size: 1200x2000\n";
        assert_eq!(parse_display_size(raw), Some((1200, 2000)));
    }

    #[test]
    fn always_on_top_flag_is_reflected_in_args() {
        let mut options = MirrorOptions::default();
        options.always_on_top = true;
        let args = mirror_args("device", &options, "DroidDock");
        assert!(!args.iter().any(|arg| arg == "--always-on-top"));
    }

    #[test]
    fn clipboard_sync_flag_is_emitted_when_disabled() {
        let mut options = MirrorOptions::default();
        options.clipboard = false;
        let args = mirror_args("device", &options, "DroidDock");
        assert!(args.iter().any(|arg| arg == "--no-clipboard-autosync"));
    }
    #[test]
    fn mirror_asks_for_the_frame_rate_and_defaults_to_the_high_quality_profile() {
        let options = MirrorOptions::default();
        let args = mirror_args("device", &options, "DroidDock");
        assert!(args.iter().any(|arg| arg == "--print-fps"));
        assert_eq!(options.bitrate, "8M");
        assert!(!args.iter().any(|arg| arg == "--max-size"));
    }

    #[test]
    fn emulator_mirror_args_auto_cap_resolution_bitrate_and_low_latency_codec_options() {
        let options = MirrorOptions::default();
        let args = mirror_args("emulator-5554", &options, "DroidDock");
        let max_idx = args.iter().position(|arg| arg == "--max-size").expect("--max-size");
        assert_eq!(args[max_idx + 1], "800");
        let br_idx = args.iter().position(|arg| arg == "--video-bit-rate").expect("--video-bit-rate");
        assert_eq!(args[br_idx + 1], "4M");
        assert!(args.iter().any(|arg| arg == "--video-codec-options=profile=65536,level=2048,priority=0,i-frame-interval=2"));
    }

    #[test]
    fn the_surface_orientation_is_read_from_the_input_service() {
        assert_eq!(parse_surface_orientation("  SurfaceOrientation: 1\n0\n"), Some(1));
        assert_eq!(parse_surface_orientation("3\n"), Some(3));
        assert_eq!(parse_surface_orientation("SurfaceOrientation: 9\n"), None);
    }

    #[test]
    fn auto_render_choices_never_reach_the_scrcpy_command() {
        let mut options = MirrorOptions::default();
        options.render_driver = "auto".to_owned();
        options.render_fit = "  ".to_owned();
        options.mouse_mode = "auto".to_owned();
        options.gamepad_mode = String::new();
        let args = mirror_args("device", &options, "DroidDock");
        assert!(!args.iter().any(|arg| arg.starts_with("--render-driver")));
        assert!(!args.iter().any(|arg| arg.starts_with("--render-fit")));
        assert!(!args.iter().any(|arg| arg.starts_with("--mouse=")));
        assert!(!args.iter().any(|arg| arg.starts_with("--gamepad")));
    }

    #[test]
    fn explicit_render_and_input_choices_are_forwarded_verbatim() {
        let mut options = MirrorOptions::default();
        options.render_driver = "direct3d".to_owned();
        options.render_fit = "unscaled".to_owned();
        options.mouse_mode = "uhid".to_owned();
        options.gamepad_mode = "aoa".to_owned();
        options.mouse_bind = "bhsn:++++".to_owned();
        options.mouse_hover = false;
        let args = mirror_args("device", &options, "DroidDock");
        assert!(args.iter().any(|arg| arg == "--render-driver=direct3d"));
        assert!(args.iter().any(|arg| arg == "--render-fit=unscaled"));
        assert!(args.iter().any(|arg| arg == "--mouse=uhid"));
        assert!(args.iter().any(|arg| arg == "--gamepad=aoa"));
        assert!(args.iter().any(|arg| arg == "--mouse-bind=bhsn:++++"));
        assert!(args.iter().any(|arg| arg == "--no-mouse-hover"));
    }

    #[test]
    fn disabled_is_a_real_mode_and_not_an_unset_sentinel() {
        assert_eq!(concrete("disabled"), Some("disabled".to_owned()));
        assert_eq!(concrete("uhid"), Some("uhid".to_owned()));
        assert_eq!(concrete("AUTO"), None);
        assert_eq!(concrete(""), None);
        assert_eq!(concrete("  "), None);
    }

    #[test]
    fn the_keyboard_mode_overrides_the_legacy_uhid_flag() {
        let mut options = MirrorOptions::default();
        options.keyboard_uhid = true;
        options.keyboard_mode = "disabled".to_owned();
        let args = mirror_args("device", &options, "DroidDock");
        assert!(args.iter().any(|arg| arg == "--keyboard=disabled"));
        assert!(!args.iter().any(|arg| arg == "--keyboard=uhid"));
    }

    #[test]
    fn a_floating_session_asks_for_a_real_desktop_window() {
        let mut options = MirrorOptions::default();
        options.floating = true;
        options.float_x = 1280;
        options.float_y = 40;
        options.float_width = 380;
        options.float_height = 820;
        let args = mirror_args("device", &options, "DroidDock");
        assert!(args.iter().any(|arg| arg == "--always-on-top"));
        assert!(args.iter().any(|arg| arg == "--window-borderless"));
        assert_eq!(args.iter().filter(|arg| *arg == "--window-borderless").count(), 1);
        let value = |flag: &str| {
            let index = args.iter().position(|arg| arg == flag).expect(flag);
            args[index + 1].clone()
        };
        assert_eq!(value("--window-x"), "1280");
        assert_eq!(value("--window-y"), "40");
        assert_eq!(value("--window-width"), "380");
        assert_eq!(value("--window-height"), "820");
    }

    #[test]
    fn docked_sessions_keep_the_geometry_flags_out_of_the_command() {
        let mut options = MirrorOptions::default();
        options.float_x = 10;
        options.float_y = 10;
        options.float_width = 400;
        options.float_height = 800;
        let args = mirror_args("device", &options, "DroidDock");
        assert!(!args.iter().any(|arg| arg == "--always-on-top"));
        assert!(!args.iter().any(|arg| arg == "--window-x"));
        assert!(!args.iter().any(|arg| arg == "--window-width"));
    }

    #[test]
    fn the_panel_refresh_rate_is_read_from_dumpsys_display() {
        let raw = "  DisplayDeviceInfo{\"Built-in Screen\": uniqueId=\"local:1\", 1080 x 2340, modeId 1, renderFrameRate 60.000004, defaultModeId 1}\n";
        assert_eq!(parse_refresh_rate(raw), Some(60.000004));
        assert_eq!(parse_refresh_rate("no display info here"), None);
        assert_eq!(parse_refresh_rate("DisplayDeviceInfo{ renderFrameRate nope }"), None);
    }
    #[test]
    fn a_saved_replay_lands_beside_the_screenshots() {
        let dir = replay_output_dir();
        assert!(dir.ends_with("Pictures\\DroidDock") || dir.ends_with("Pictures/DroidDock"), "{}", dir.display());
        let ffmpeg = media_tool("ffmpeg");
        assert!(ffmpeg.ends_with("ffmpeg.exe") || ffmpeg == "ffmpeg", "{ffmpeg}");
    }
}
