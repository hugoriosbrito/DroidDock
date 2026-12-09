use chrono::Local;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, AtomicU32, Ordering},
    sync::{Arc, Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

mod adb_client;
mod devtools;
mod mcp;
mod mcp_agents;
mod mdns_wifi;
mod mirror_stream;
mod proxy;


/// Absolute path of the bundled adb, so the modules that talk to the device
/// never have to reach into `AppState` internals.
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
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct DeviceInfo {
    serial: String,
    model: String,
    android_version: String,
    sdk: String,
    resolution: String,
    /// Panel refresh rate from `dumpsys display`, in Hz. It is what the mirror
    /// follows when `--max-fps` is left unset, so the rail can name it instead
    /// of printing a hard-coded 60.
    refresh_rate: Option<f64>,
    battery_level: Option<u8>,
    charging: bool,
}

/// Physical panel geometry plus the live rotation. The frontend needs both to
/// give the embedded surface the exact aspect ratio scrcpy will render, which
/// is what removes the black letterbox bars inside the simulated frame.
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
    /* --- rendering -------------------------------------------------------
       Empty (or "auto") leaves the choice to scrcpy/SDL3. That is the honest
       default: `--render-driver` is documented as a hint, so naming a driver
       would claim a guarantee scrcpy does not make. */
    #[serde(default)]
    pub(crate) render_driver: String,
    /// One of scrcpy's own `--render-fit` modes, or empty for its default.
    #[serde(default)]
    pub(crate) render_fit: String,
    /* --- input forwarding ------------------------------------------------
       One Android pointer per SDL touch point: a Windows touchscreen or pen
       gives real multi-touch, a plain mouse is a single pointer whatever the
       mode says. These map 1:1 to `--mouse`, `--keyboard`, `--gamepad`,
       `--mouse-bind` and `--no-mouse-hover`. */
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
    /* --- floating window ------------------------------------------------ */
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
            // 0 means "no cap": the device keeps its own refresh rate.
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

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct MirrorBounds {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    /// False whenever the viewport is unmounted, scrolled away or collapsed.
    /// The reparented SDL surface is a native child window, so it always paints
    /// over the webview; hiding it is the only way to let another page show.
    #[serde(default = "yes")]
    visible: bool,
}

fn yes() -> bool {
    true
}

/// Fully opaque: the floating window's opacity default.
fn hundred() -> u32 {
    100
}

impl MirrorBounds {
    fn is_paintable(&self) -> bool {
        self.visible && self.width > 8 && self.height > 8
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct MirrorStarted {
    pid: u32,
    command: Vec<String>,
    embedded: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct AppLog {
    timestamp: String,
    level: String,
    message: String,
}

struct MirrorSession {
    child: Child,
    hwnd: isize,
    /// False for the floating mode: scrcpy owns a real top-level window and the
    /// HWND above is only kept so the position/opacity commands can move it.
    embedded: bool,
    bounds: MirrorBounds,
    visible: bool,
    /// Keep the native surface hidden while the webview is changing size.
    suspended: bool,
    /// Label of the window the surface is reparented into. Closing the Studio
    /// must not tear down a session that belongs to the main window.
    owner: String,
    serial: String,
    pid: u32,
}

/// Progress shared between the replay worker thread and the commands. Every
/// field is a fact reported by the device or by `screenrecord` itself; nothing
/// here is guessed, so the rail can show a real error instead of "ativo".
#[derive(Default)]
struct ReplayProgress {
    /// Sequence number handed to the next segment.
    next: u32,
    /// Sequence numbers of the segments that finalized, oldest first. Only
    /// these can be pulled: a segment killed mid-write has no moov atom.
    done: Vec<u32>,
    /// Last stderr line `screenrecord` produced.
    last_error: String,
}

/// The rotating capture behind the replay buffer. One `adb shell screenrecord`
/// segment at a time, pruned to a fixed retention window, so the newest
/// segments on the device always cover roughly the requested number of seconds.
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

/// Everything a replay command reports back, running or not.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ReplayStatus {
    running: bool,
    serial: String,
    /// Seconds of footage the buffer aims to retain.
    seconds: u32,
    segment_seconds: u32,
    /// Finalized segments currently kept on the device.
    segments: u32,
    /// Segments the retention window allows (`keep`).
    capacity: u32,
    /// `--size` handed to screenrecord; empty means the device resolution.
    size: String,
    /// Seconds since the buffer was armed.
    elapsed: u32,
    /// Last `screenrecord` failure, empty while healthy.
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

/// The saved clip, measured with ffprobe rather than assumed.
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
    pub(crate) session: Mutex<Option<MirrorSession>>,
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
    // `current_dir` is the project during `tauri dev`; packaged builds use the
    // resource directory, where the complete scrcpy distribution is bundled.
    let working_dir = std::env::current_dir()
        .map_err(|e| error(format!("NÃ£o foi possÃ­vel localizar o projeto: {e}")))?
        ;
    let resource_dir = app.path().resource_dir().map_err(|e| e.to_string())?;
    if let Some(dir) = locate_binary_dir(&working_dir, &resource_dir) {
        return Ok(dir);
    }
    let packaged = app
        .path()
        .resource_dir()
        .map_err(|e| error(format!("NÃ£o foi possÃ­vel localizar os recursos do app: {e}")))?
        .join("scrcpy-win64-v4.1");
    if packaged.join("adb.exe").exists() && packaged.join("scrcpy.exe").exists() {
        Ok(packaged)
    } else {
        Err("A pasta scrcpy-win64-v4.1 nÃ£o foi encontrada. Reinstale o DroidDock.".to_owned())
    }
}

pub(crate) fn run_adb(state: &AppState, args: &[&str]) -> Result<String, String> {
    run_adb_with_timeout(state, args, Duration::from_secs(8))
}

/// Runs `adb.exe` with in-memory piped stdout/stderr (no `%TEMP%` files!),
/// reserved for host/transfer commands (`pair`, `connect`, `forward`, `push`, `pull`, `install`, `emu`).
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

fn parse_devices(raw: &str) -> Vec<Device> {
    adb_client::parse_device_lines(raw)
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

/// Live mirror frame rate published by `mirror_stream` or `scrcpy --print-fps`.
pub(crate) static MIRROR_FPS: AtomicU32 = AtomicU32::new(0);

/// Active mirror renderer (`emulator-grpc-d3d11`, `webcodecs-h264`, or SDL's `direct3d11`).
static MIRROR_RENDERER: Mutex<Option<String>> = Mutex::new(None);

pub(crate) fn set_mirror_telemetry(fps: u32, renderer: Option<String>) {
    MIRROR_FPS.store(fps, Ordering::Relaxed);
    if let Ok(mut slot) = MIRROR_RENDERER.lock() {
        *slot = renderer;
    }
}

fn parse_renderer_line(line: &str) -> Option<String> {
    let (_, rest) = line.split_once("Renderer:")?;
    let value = rest.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

fn parse_texture_line(line: &str) -> Option<(u32, u32)> {
    let (_, rest) = line.split_once("Texture:")?;
    let dim = rest.split_whitespace().next()?.trim();
    let (w, h) = dim.split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

fn mirror_args(serial: &str, options: &MirrorOptions, title: &str) -> Vec<String> {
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

/// Folds the "no explicit choice" sentinels ("", "auto") into `None` so they
/// never reach the scrcpy command line. Every other value is passed through
/// verbatim - including "disabled", which is a real mode for every one of these
/// options and must not be mistaken for "unset".
fn concrete(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() || value.eq_ignore_ascii_case("auto") {
        None
    } else {
        Some(value.to_owned())
    }
}

pub(crate) fn logcat_args(serial: &str) -> Vec<&str> {
    // Do not replay the entire device buffer when the Logs tab opens. The
    // historical flood can block the WebView and make the mirror controls
    // look frozen before the user has even started a session.
    vec!["-s", serial, "logcat", "-v", "threadtime", "-T", "200"]
}

/// scrcpy's `--print-fps` prints lines such as `123 fps`. They are consumed
/// here, so the frame rate reaches the UI without a single adb command, and
/// the integrated log stays free of the flood.
fn parse_fps_line(line: &str) -> Option<u32> {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    tokens.windows(2).find_map(|pair| {
        let value = pair[0].parse::<u32>().ok()?;
        pair[1].starts_with("fps").then_some(value)
    })
}

fn spawn_reader<R: std::io::Read + Send + 'static>(reader: R, app: AppHandle, owner: String) {
    thread::spawn(move || {
        for line in BufReader::new(reader).lines().map_while(Result::ok) {
            if line.trim().is_empty() {
                continue;
            }
            if let Some(fps) = parse_fps_line(&line) {
                MIRROR_FPS.store(fps, Ordering::Relaxed);
                let renderer = MIRROR_RENDERER
                    .lock()
                    .ok()
                    .and_then(|s| s.clone())
                    .unwrap_or_default();
                let _ = app.emit(
                    "mirror-telemetry",
                    mirror_stream::MirrorTelemetryPayload {
                        fps,
                        renderer,
                        running: true,
                        owner: owner.clone(),
                    },
                );
                continue;
            }
            if let Some(renderer) = parse_renderer_line(&line) {
                if let Ok(mut slot) = MIRROR_RENDERER.lock() {
                    *slot = Some(renderer.clone());
                }
                let _ = app.emit(
                    "mirror-telemetry",
                    mirror_stream::MirrorTelemetryPayload {
                        fps: MIRROR_FPS.load(Ordering::Relaxed),
                        renderer,
                        running: true,
                        owner: owner.clone(),
                    },
                );
            }
            if let Some((w, h)) = parse_texture_line(&line) {
                let _ = app.emit(
                    "mirror-geometry",
                    DisplayGeometry {
                        width: w,
                        height: h,
                        rotation: 0,
                    },
                );
            }
            eprintln!("[scrcpy] {line}");
            emit_log(&app, "info", line);
        }
    });
}

/// Force-kills the process listening on tcp:5037. `adb kill-server` is a
/// polite request the daemon can ignore when it is wedged; the only reliable
/// recovery is ending the PID that holds the port. `netstat -ano` finds it
/// without touching unrelated adb.exe clients or foreign tools.
fn kill_adb_listener() {
    let Ok(out) = Command::new("netstat")
        .args(["-ano"])
        .creation_flags(0x0800_0000)
        .output()
    else {
        return;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        // TCP  127.0.0.1:5037  0.0.0.0:0  LISTENING  <pid>
        if cols.len() == 5
            && cols[3] == "LISTENING"
            && cols[1].ends_with(":5037")
        {
            eprintln!("[adb] force-killing wedged daemon pid {}", cols[4]);
            let _ = Command::new("taskkill")
                .args(["/F", "/PID", cols[4]])
                .creation_flags(0x0800_0000)
                .output();
        }
    }
}

#[tauri::command(async)]
fn list_devices(state: tauri::State<'_, AppState>) -> Result<Vec<Device>, String> {
    if let Ok(devices) = adb_client::list_devices_fast(Duration::from_secs(4)) {
        return Ok(devices);
    }
    let raw = match run_adb(&state, &["devices", "-l"]) {
        Ok(raw) => raw,
        Err(first) => {
            let mirroring = mirror_stream::is_running()
                || state.session.lock().map(|s| s.is_some()).unwrap_or(false);
            if !mirroring {
                let _ = run_adb_with_timeout(&state, &["kill-server"], Duration::from_secs(5));
                let _ = run_adb_with_timeout(&state, &["start-server"], Duration::from_secs(10));
                if run_adb(&state, &["devices", "-l"]).is_err() {
                    kill_adb_listener();
                    let _ = run_adb_with_timeout(&state, &["start-server"], Duration::from_secs(10));
                }
            } else {
                let _ = run_adb_with_timeout(&state, &["start-server"], Duration::from_secs(10));
            }
            let raw = run_adb(&state, &["devices", "-l"]).map_err(|_| first)?;
            eprintln!("[adb] devices recovered after server restart");
            raw
        }
    };
    Ok(parse_devices(&raw))
}

/// `wm size` reports "Physical size: 1200x2000" and, when an override exists,
/// a second "Override size:" line. The last line always wins, which is the one
pub(crate) fn parse_display_size(raw: &str) -> Option<(u32, u32)> {
    let line = raw.lines().filter(|line| line.contains('x')).next_back()?;
    let (width, height) = line.rsplit(':').next()?.trim().split_once('x')?;
    Some((width.trim().parse().ok()?, height.trim().parse().ok()?))
}

/// `dumpsys display` prints `renderFrameRate 60.000004` inside the
/// `DisplayDeviceInfo{...}` block of the built-in screen. That is the panel's
/// own rate, i.e. what the mirror follows when no `--max-fps` is sent.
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
    // Batch all 6 reads into 1 single compound smart-socket shell call (~12 ms vs ~450 ms).
    let compound = shell(
        &state,
        &serial,
        "getprop ro.product.model; echo ___DD_INF___; \
         getprop ro.build.version.release; echo ___DD_INF___; \
         getprop ro.build.version.sdk; echo ___DD_INF___; \
         wm size; echo ___DD_INF___; \
         (dumpsys display | grep DisplayDeviceInfo 2>/dev/null | head -n 3); echo ___DD_INF___; \
         dumpsys battery",
    )
    .unwrap_or_default();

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

#[tauri::command(async)]
fn start_mirror(
    window: WebviewWindow,
    serial: String,
    options: MirrorOptions,
    bounds: MirrorBounds,
    state: tauri::State<'_, AppState>,
    app: AppHandle,
) -> Result<MirrorStarted, String> {
    mirror_stream::stop_canvas_mirror(None);
    stop_session(&state, &app);
    MIRROR_FPS.store(0, Ordering::Relaxed);
    if let Ok(mut slot) = MIRROR_RENDERER.lock() { *slot = None; }
    let title = format!("DroidDock-Mirror-{}", std::process::id());
    let args = mirror_args(&serial, &options, &title);
    emit_log(&app, "info", format!("Iniciando scrcpy: scrcpy {}", args.join(" ")));
    let mut child = Command::new(state.binaries_dir.join("scrcpy.exe"))
        .args(&args)
        .current_dir(&state.binaries_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(0x0800_0000)
        .spawn()
        .map_err(|e| error(format!("NÃ£o foi possÃ­vel iniciar scrcpy: {e}")))?;
    let pid = child.id();
    let owner = window.label().to_owned();
    if let Some(stdout) = child.stdout.take() { spawn_reader(stdout, app.clone(), owner.clone()); }
    if let Some(stderr) = child.stderr.take() { spawn_reader(stderr, app.clone(), owner.clone()); }
    /* Two windowing modes share one process launch. Docked (the default) keeps
       the original behaviour: scrcpy's window is reparented into the webview as
       a child HWND, which is what Win32 embedding requires. Floating skips the
       reparenting entirely - a child window ignores `--always-on-top` and the
       `--window-*` geometry, so honouring those flags means leaving scrcpy's own
       top-level window alone and keeping only its HWND for the move/opacity
       commands. */
    let embedded = !options.floating;
    let hwnd = if embedded {
        windows_embed::wait_and_embed(&window, pid, &bounds)
            .map_err(|e| {
                let _ = child.kill();
                e
            })?
    } else {
        windows_embed::find_top_level(pid, 12000).unwrap_or(0)
    };
    if !embedded && hwnd != 0 {
        windows_embed::set_opacity(hwnd, options.float_opacity);
    }
    // Apply the requested state unconditionally so toggling the option off
    // after a previous session actually clears the flag on the window.
    let _ = window.set_always_on_top(options.always_on_top);
    let visible = embedded && bounds.is_paintable();
    *state.session.lock().map_err(|_| error("Sessao de espelhamento indisponivel"))? =
        Some(MirrorSession { child, hwnd, embedded, bounds, visible, suspended: false, owner, serial, pid });
    watch_session(app.clone(), pid);
    Ok(MirrorStarted { pid, command: args, embedded })
}

/// scrcpy can die on its own (device unplugged, surface closed by the user).
/// Without this watchdog the UI keeps advertising a live session forever, so
/// the Stop button and the frame state drift away from reality.
fn watch_session(app: AppHandle, pid: u32) {
    thread::spawn(move || loop {
        thread::sleep(Duration::from_millis(700));
        let Some(state) = app.try_state::<AppState>() else { return };
        let ended = match state.session.lock() {
            Ok(mut guard) => match guard.as_mut() {
                Some(session) if session.pid == pid => match session.child.try_wait() {
                    Ok(Some(status)) => {
                        eprintln!("[scrcpy] process {pid} exited with {status}");
                        guard.take()
                    }
                    _ => None,
                },
                // Another session took over: this watchdog is obsolete.
                Some(_) | None => return,
            },
            Err(_) => return,
        };
        if let Some(session) = ended {
            if session.embedded { windows_embed::release(session.hwnd); }
            MIRROR_FPS.store(0, Ordering::Relaxed);
            if let Ok(mut slot) = MIRROR_RENDERER.lock() { *slot = None; }
            emit_log(&app, "info", "Espelhamento encerrado pelo scrcpy.");
            let _ = app.emit(
                "mirror-telemetry",
                mirror_stream::MirrorTelemetryPayload {
                    fps: 0,
                    renderer: String::new(),
                    running: false,
                    owner: session.owner.clone(),
                },
            );
            let _ = app.emit("mirror-stopped", session.owner);
            return;
        }
    });
}

pub(crate) fn stop_session(state: &AppState, app: &AppHandle) {
    let ended = state.session.lock().ok().and_then(|mut guard| guard.take());
    if let Some(mut session) = ended {
        MIRROR_FPS.store(0, Ordering::Relaxed);
        if let Ok(mut slot) = MIRROR_RENDERER.lock() { *slot = None; }
        // Detach before killing: destroying a child HWND that is still parented
        // into the webview leaves the parent with a dead paint region.
        if session.embedded { windows_embed::release(session.hwnd); }
        let _ = session.child.kill();
        let _ = session.child.wait();
        emit_log(app, "info", "Espelhamento encerrado.");
        let _ = app.emit(
            "mirror-telemetry",
            mirror_stream::MirrorTelemetryPayload {
                fps: 0,
                renderer: String::new(),
                running: false,
                owner: session.owner.clone(),
            },
        );
        let _ = app.emit("mirror-stopped", session.owner);
    }
}

/// Only tears the session down when it belongs to the window being closed, so
/// closing the Studio never kills a session owned by the main window, and ALWAYS
/// stops Studio's canvas mirror stream so it cannot leak in the background.
fn stop_session_for(window_label: &str, state: &AppState, app: &AppHandle) {
    mirror_stream::stop_canvas_mirror_for(window_label, Some(app));
    let owns = state
        .session
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().map(|session| session.owner == window_label))
        .unwrap_or(false);
    if owns { stop_session(state, app); }
    if window_label == "studio" {
        if let Ok(mut req) = state.studio_request.lock() {
            *req = None;
        }
    }
}

#[tauri::command(async)]
fn stop_mirror(state: tauri::State<'_, AppState>, app: AppHandle) {
    mirror_stream::stop_canvas_mirror(Some(&app));
    stop_session(&state, &app);
}

#[tauri::command]
fn mirror_running(window: WebviewWindow, state: tauri::State<'_, AppState>) -> bool {
    let label = window.label();
    mirror_stream::is_running_for(label)
        || state
            .session
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|s| s.owner == label))
            .unwrap_or(false)
}
/// Frame rate reported by the running scrcpy process, 0 when idle.
#[tauri::command]
fn mirror_fps() -> u32 {
    MIRROR_FPS.load(Ordering::Relaxed)
}

/// Renderer SDL reported for the running session, empty when idle.
#[tauri::command]
fn mirror_renderer() -> String {
    MIRROR_RENDERER.lock().ok().and_then(|slot| slot.clone()).unwrap_or_default()
}

/// Window chrome driven from Rust instead of the JS window API. The custom
/// titlebar has to keep working even when a capability is missing, and the
/// embedded scrcpy child window swallows webview input, which is what made the
/// minimize/maximize/close buttons look dead.
#[tauri::command]
fn window_command(window: WebviewWindow, action: String, app: AppHandle) -> Result<bool, String> {
    match action.as_str() {
        "minimize" => { window.minimize().map_err(|e| error(e.to_string()))?; Ok(true) }
        "unminimize" => { window.unminimize().map_err(|e| error(e.to_string()))?; Ok(true) }
        "toggle-maximize" => {
            // Hide the embedded surface first: Win32 moves the child before the
            // webview relayouts, which is what tore the frame on maximize.
            hide_surface(&app);
            let maximized = window.is_maximized().map_err(|e| error(e.to_string()))?;
            if maximized { window.unmaximize() } else { window.maximize() }
                .map_err(|e| error(e.to_string()))?;
            Ok(!maximized)
        }
        "toggle-fullscreen" => {
            hide_surface(&app);
            let full = window.is_fullscreen().map_err(|e| error(e.to_string()))?;
            window.set_fullscreen(!full).map_err(|e| error(e.to_string()))?;
            Ok(!full)
        }
        "close" => {
            if window.label() == "main" {
                quit_app(&app);
            } else {
                stop_session_for(window.label(), &app.state::<AppState>(), &app);
                window.destroy().map_err(|e| error(e.to_string()))?;
            }
            Ok(true)
        }
        "quit" => { quit_app(&app); Ok(true) }
        other => Err(format!("AÃ§Ã£o de janela desconhecida: {other}")),
    }
}

fn hide_surface(app: &AppHandle) {
    let Some(state) = app.try_state::<AppState>() else { return };
    let Ok(mut guard) = state.session.lock() else { return };
    let Some(session) = guard.as_mut() else { return };
    session.suspended = true;
    if session.visible {
        windows_embed::set_visible(session.hwnd, false);
        session.visible = false;
    }
}

#[tauri::command]
fn resume_mirror_surface(window: WebviewWindow, state: tauri::State<'_, AppState>) -> Result<bool, String> {
    let mut guard = state.session.lock().map_err(|_| error("Sessao indisponivel"))?;
    let Some(session) = guard.as_mut() else { return Ok(false) };
    // The session belongs to one window ("main" or "studio"); a resume coming
    // from the other window must not move a surface it does not own.
    if session.owner != window.label() { return Ok(false); }
    // A floating window is a real top-level window the user placed; the webview
    // rectangle has no say over it.
    if !session.embedded { return Ok(false); }
    session.suspended = false;
    // `session.bounds` is the last rectangle the page asked for, including its
    // visibility flag - a hidden page leaves non-paintable bounds here, so this
    // gate cannot resurrect a surface that is not on screen anymore.
    if !session.bounds.is_paintable() {
        return Ok(false);
    }
    windows_embed::resize(session.hwnd, &session.bounds);
    windows_embed::set_visible(session.hwnd, true);
    session.visible = true;
    Ok(true)
}

fn quit_app(app: &AppHandle) {
    static QUITTING: Mutex<bool> = Mutex::new(false);
    if let Ok(mut guard) = QUITTING.lock() {
        if *guard { return; }
        *guard = true;
    }
    mirror_stream::stop_canvas_mirror(None);
    if let Some(state) = app.try_state::<AppState>() {
        stop_session(&state, app);
        stop_replay_worker(&state, app, true);
        stop_logcat_stream(&state);
    }
    for window in app.webview_windows().values() { let _ = window.destroy(); }
    app.exit(0);
}

#[tauri::command]
fn set_mirror_bounds(bounds: MirrorBounds, window: WebviewWindow, state: tauri::State<'_, AppState>) -> Result<bool, String> {
    let mut guard = state.session.lock().map_err(|_| error("Sessao indisponivel"))?;
    let Some(session) = guard.as_mut() else { return Ok(false) };
    // One session, one owner window: bounds pushed by the other window's pump
    // (e.g. the main window navigating while a Studio pop-out owns the mirror)
    // must be ignored, or they would move/hide a surface they do not own.
    if session.owner != window.label() { return Ok(false); }
    // Floating: scrcpy owns the window and Win32 owns the geometry. Moving the
    // HWND from the animation loop would fight the float position presets.
    if !session.embedded { return Ok(false); }
    if session.suspended {
        // Apply the latest rectangle after the chrome transition has settled.
        session.bounds = bounds;
        return Ok(false);
    }
    let paintable = bounds.is_paintable();
    if paintable != session.visible {
        windows_embed::set_visible(session.hwnd, paintable);
        session.visible = paintable;
    }
    // Only touch Win32 geometry when the rectangle really changed; calling
    // MoveWindow on every animation frame makes the SDL surface flicker.
    if paintable && session.bounds != bounds {
        windows_embed::resize(session.hwnd, &bounds);
    }
    // Store the wanted rect even when it is hidden: otherwise `bounds` keeps a
    // stale paintable rectangle and `resume_mirror_surface` resurrects the HWND
    // over whatever page is open (the frozen ghost mid-navigation).
    session.bounds = bounds;
    Ok(paintable)
}

/// Geometry for the detached mirror window, in physical desktop pixels.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FloatGeometry {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    #[serde(default = "hundred")]
    opacity: u32,
}

impl FloatGeometry {
    /// Clamps the opacity to a range that still shows the window: 35% is the
    /// floor the rail offers, and 100% is fully opaque.
    fn opacity_percent(&self) -> u32 {
        self.opacity.clamp(35, 100)
    }
}

/// Moves and re-opaques the floating window without restarting scrcpy. scrcpy
/// reads `--window-x/...` once at launch, so a position preset or an opacity
/// change is applied here, straight to the HWND, instead of tearing the session
/// down and starting a new one.
#[tauri::command]
fn float_window(geometry: FloatGeometry, state: tauri::State<'_, AppState>) -> Result<MirrorStartedFloat, String> {
    let guard = state.session.lock().map_err(|_| error("Sessao indisponivel"))?;
    let Some(session) = guard.as_ref() else { return Err("Nenhum espelhamento ativo.".to_owned()) };
    if session.embedded {
        return Err("O modo encaixado nao tem janela flutuante para mover.".to_owned());
    }
    if session.hwnd == 0 {
        return Err("A janela do scrcpy nao foi encontrada.".to_owned());
    }
    let moved = windows_embed::move_float(session.hwnd, &geometry);
    // `layered` is what makes the change visible: WS_EX_LAYERED is what
    // `SetLayeredWindowAttributes` needs, and a window that refuses the style
    // keeps painting at 100% however far the slider moved.
    let layered = windows_embed::set_opacity(session.hwnd, geometry.opacity_percent());
    Ok(MirrorStartedFloat { moved, opacity: geometry.opacity_percent(), layered })
}

/// Result of a live floating-window tweak. `layered` is reported separately
/// because WS_EX_LAYERED is what actually makes an opacity change visible: a
/// window that refused the style keeps painting at 100% even though the slider
/// moved, and the rail says so instead of pretending.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct MirrorStartedFloat {
    moved: bool,
    opacity: u32,
    layered: bool,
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
    // Fast-path (<1 ms): dispatch directly over the active `mirror_stream` control channel!
    if mirror_stream::try_send_control_key(&serial, &key) {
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

/// Reads a child's piped stdout and stderr to the end on separate threads.
/// Waiting for a child that is blocked writing into a full pipe never
/// finishes, so the read has to happen while the wait is happening.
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

/// Waits for a child whose pipes are already being drained. Never blocks past
/// the deadline: a stuck adb is killed and reported instead of hanging the UI.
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
    // APK installs can take minutes on large packages; the default 8s adb
    // timeout would kill the transfer mid-way and report a spurious failure.
    run_adb_with_timeout(&state, &["-s", &serial, "install", "-r", &path], Duration::from_secs(180))
}
/// Runs an arbitrary adb shell command on the selected device. The Emulator
/// Controls panel uses this for GPS, battery and connectivity actions; adb
/// failures surface as readable notices in the UI.
#[tauri::command(async)]
fn device_shell(serial: String, command: String, state: tauri::State<'_, AppState>) -> Result<String, String> {
    shell(&state, &serial, &command)
}

/// Sends a command to the emulator console through `adb emu`. Fails clearly on
/// physical devices, which is the expected fallback path for GPS spoofing.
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

/// Generic file picker for `adb push`: any file can go to the device, not
/// only images. The old UI reused `pick_image` here, which filtered everything
/// else out and made push look broken on real devices.
#[tauri::command]
fn pick_file() -> Result<Option<String>, String> {
    Ok(rfd::FileDialog::new()
        .set_title("Selecionar arquivo para enviar ao dispositivo")
        .pick_file()
        .map(|path| path.display().to_string()))
}

/// Destination picker for `adb pull`. Without this the pull always lands in
/// `Documents\DroidDock` and the user never learns where — this dialog lets
/// them choose exactly where on the PC the file from the device goes.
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

/// Reveals a pulled file in Explorer (selects it). Pull output used to be a
/// bare path string in a log panel, so users never found the file.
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

/// Tells the UI whether `serial` is an emulator or a physical device.
/// `emulator-*` covers the local case; `ro.kernel.qemu == 1` covers emulators
/// attached over other transports. The Controls/Intents panels use this to
/// offer `gsm call`/`sms send`/`geo fix` only on emulators and ACTION_CALL /
/// SENDTO intents on real phones, where the console commands always fail.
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

/// Reads a local image the user picked for design comparison and returns it as
/// a data URL so the webview can render it without extra asset permissions.
#[tauri::command(async)]
fn read_image_data_url(path: String) -> Result<String, String> {
    let bytes = fs::read(&path).map_err(|e| error(format!("Nao foi possivel ler a imagem: {e}")))?;
    let ext = Path::new(&path).extension().and_then(|e| e.to_str()).unwrap_or("png").to_ascii_lowercase();
    let mime = match ext.as_str() { "jpg" | "jpeg" => "image/jpeg", "webp" => "image/webp", _ => "image/png" };
    use base64::Engine;
    Ok(format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes)))
}

/// Starts `adb shell screenrecord` on the device. The recording stays on the
/// device until `stop_record` pulls it to Pictures/DroidDock.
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

/// Stops screenrecord (Ctrl+C equivalent via taskkill is unreliable on adb, so
/// we kill the local adb process which terminates the remote recording) and
/// pulls the file to the local recordings folder.
#[tauri::command(async)]
fn stop_record(state: tauri::State<'_, AppState>) -> Result<String, String> {
    let session = state.record.lock().map_err(|_| error("Estado de gravacao indisponivel"))?.take();
    let Some(mut session) = session else { return Err("Nenhuma gravacao em andamento.".to_owned()); };
    let _ = session.child.kill();
    let _ = session.child.wait();
    // Give the encoder a moment to flush the mp4 before pulling it back.
    thread::sleep(Duration::from_millis(800));
    run_adb(&state, &["-s", &session.serial, "pull", &session.remote_path, &session.local_path.display().to_string()])?;
    let _ = shell(&state, &session.serial, &format!("rm -f {}", session.remote_path));
    Ok(session.local_path.display().to_string())
}

#[tauri::command(async)]
fn record_running(state: tauri::State<'_, AppState>) -> bool {
    state.record.lock().map(|guard| guard.is_some()).unwrap_or(false)
}

/* ------------------------------------------------------------------ replay --
   A real rolling buffer of the device display. The capture engine is
   `adb shell screenrecord`, one finalized mp4 segment at a time, pruned to a
   fixed retention window on the device; "save" pulls the segments that cover
   the requested number of seconds, concatenates them and cuts the tail with
   the system ffmpeg.

   Measured on the test emulator (Android 15, sdk_gphone64_x86_64):
   `screenrecord --verbose` reports "recorded 87 frames in 5 seconds" at
   540x1170 and 65 frames in 8 seconds at 1080x2340 **while scrcpy mirrors**,
   but only 1-2 frames per recording while the screen content is static - the
   emulator's virtual display composites on damage, so a still screen yields a
   still clip. That is an emulator property, not a cap of this code, and
   `replay_status` reports the real segment counter so it stays visible.       */

/// Where a saved replay lands, next to the screenshots and the recordings.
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

/// Cached path lookup for `ffmpeg` / `ffprobe` (`OnceLock`, zero repeated disk probes).
fn media_tool(name: &str) -> String {
    match name {
        "ffmpeg" => FFMPEG_PATH.get_or_init(|| resolve_media_tool_uncached("ffmpeg")).clone(),
        "ffprobe" => FFPROBE_PATH.get_or_init(|| resolve_media_tool_uncached("ffprobe")).clone(),
        other => resolve_media_tool_uncached(other),
    }
}

/// Runs a media tool to completion. Same contract as `run_adb_with_timeout`: a
/// failure carries the tool's own words, never a generic message.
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

/// Reads the real duration of a media file, or `None` when the container has no
/// duration field (which is exactly what a `screenrecord` file of a completely
/// static screen looks like: one frame and `Duration: N/A`).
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

/// Records exactly one segment and waits for it, published in `current` so a
/// save/stop can kill it. Returns `(finalized, stderr)`.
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
        // Prune by sequence number instead of by "newest N files": a segment
        // that failed is never counted as retained, so it can never end up in a
        // saved clip either.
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
        (mirror_stream::gop_count(&session.serial), String::new())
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

/// Tears the worker down and, optionally, wipes the segments it left behind.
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

/// Payload for `start_replay`. A struct instead of loose parameters so the
/// camelCase wire names are explicit on both sides.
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

    // Zero-Cost RAM GOP Replay fast-path when `scrcpy-h264` is already streaming!
    if mirror_stream::has_h264_replay(&serial) {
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
    let (annex_b, est_duration, est_fps, gop_segments) =
        mirror_stream::export_ram_replay(serial, wanted_seconds)?;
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
    if let Err(e) = fs::write(&raw_h264, &annex_b) {
        let _ = fs::remove_dir_all(&temp);
        return Some(Err(format!("Falha ao gravar buffer H.264 temporario: {e}")));
    }
    let ffmpeg = media_tool("ffmpeg");
    let ffprobe = media_tool("ffprobe");
    let fps_arg = format!("{:.2}", est_fps.clamp(15.0, 120.0));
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
    let seconds = probe_duration(&ffprobe, &final_path).unwrap_or(est_duration);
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
        segments: gop_segments,
        note: "Montado em zero-copy a partir do buffer H.264 em RAM.".to_owned(),
    }))
}

/// Builds the clip: uses the zero-cost RAM GOP buffer when available, or pulls
/// finalized `screenrecord` segments and cuts the tail with ffmpeg.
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
    // Newest first, enough segments to cover the requested window plus one, so
    // the cut always has more material than the target length.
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
        // ffmpeg's concat demuxer wants forward slashes and single-quoted,
        // escaped paths; a Windows path pasted verbatim is read as escapes.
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
            // A stream copy can refuse to seek when the device timestamps are
            // uneven (a stalled emulator encoder does exactly that), so the
            // fallback re-encodes the tail instead of returning nothing.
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

#[tauri::command(async)]
fn connect_wifi(serial: String, address: String, state: tauri::State<'_, AppState>) -> Result<String, String> {
    run_adb(&state, &["-s", &serial, "tcpip", "5555"])?;
    thread::sleep(Duration::from_millis(700));
    run_adb(&state, &["connect", &address])
}

/* --------------------------------------------------- wireless debugging ---
   Android 11+ pairs without a cable: the host shows a QR code whose payload is
   `WIFI:T:ADB;S:<instance>;P:<password>;;` (AOSP docs/dev/adb_wifi.md). The
   device's camera sees `T:ADB`, starts a pairing server under that exact mDNS
   instance name, and the host resolves it through `adb mdns services` to get
   the address to pair against. Both secrets are 10 characters, and neither may
   contain `;` because that is the token separator. */

/// One row of `adb mdns services`: instance name, service type, IPv4:port.
#[derive(Debug, PartialEq)]
pub(crate) struct MdnsService {
    pub instance: String,
    pub service: String,
    pub address: String,
}

/// Parses `adb mdns services`. Columns are whitespace separated but an mDNS
/// instance name may itself contain spaces, so the split is anchored on the
/// right: the last field is `ip:port` and the one before it is the `_type`
/// token; whatever is left is the instance. Trailing DNS dots on the service
/// type (emitted by newer Openscreen adb builds) are stripped.
pub(crate) fn parse_mdns_services(output: &str) -> Vec<MdnsService> {
    output
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with("List of discovered") {
                return None;
            }
            let mut fields: Vec<&str> = trimmed.split_whitespace().collect();
            if fields.len() < 3 {
                return None;
            }
            let address = fields.pop()?.to_owned();
            let service = fields.pop()?.trim_end_matches('.').to_owned();
            /* A resolved row always ends in `_tcp`/`_udp`; this also drops the
               "adb server not running" style lines that carry no service. */
            if !service.starts_with('_') || !address.contains(':') {
                return None;
            }
            Some(MdnsService { instance: fields.join(" "), service, address })
        })
        .collect()
}

/// Resolves the pairing server the device started for `instance`. Combines our
/// native multi-interface mDNS engine (RFC 6762 QU unicast + shared port-5353
/// listener across every IPv4 LAN adapter, unaffected by WSL/VPN/Tailscale
/// routing) with `adb mdns services`. Prefers IPv4 over link-local IPv6.
#[tauri::command(async)]
fn wifi_pairing_service(instance: String, state: tauri::State<'_, AppState>) -> Result<Option<String>, String> {
    if let Some(addr) = mdns_wifi::discover_pairing_address(&instance) {
        return Ok(Some(addr));
    }
    let _ = run_adb(&state, &["mdns", "check"]);
    if let Ok(out) = run_adb(&state, &["mdns", "services"]) {
        let mut matches: Vec<String> = parse_mdns_services(&out)
            .into_iter()
            .filter(|row| {
                row.service == "_adb-tls-pairing._tcp" && row.instance.eq_ignore_ascii_case(&instance)
            })
            .map(|row| row.address)
            .collect();
        matches.sort_by_key(|addr| addr.starts_with('['));
        if let Some(found) = matches.into_iter().next() {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

/// Addresses of devices advertising the secure connect service, used to attach
/// right after a successful pairing. Merges native multi-interface mDNS and
/// `adb mdns services`, deduplicated with IPv4 first.
#[tauri::command(async)]
fn wifi_connect_services(state: tauri::State<'_, AppState>) -> Result<Vec<String>, String> {
    let mut addresses = mdns_wifi::discover_connect_addresses();
    if let Ok(out) = run_adb(&state, &["mdns", "services"]) {
        for row in parse_mdns_services(&out) {
            if row.service == "_adb-tls-connect._tcp" {
                addresses.push(row.address);
            }
        }
    }
    addresses.sort_by_key(|addr| addr.starts_with('['));
    let mut unique = Vec::with_capacity(addresses.len());
    for addr in addresses {
        if !unique.contains(&addr) {
            unique.push(addr);
        }
    }
    Ok(unique)
}

/// `adb pair`. Routes IPv4 endpoints through our single-shot LAN-bound TCP
/// relay (`mdns_wifi::PairTcpRelay`) so VPN/Tailscale subnet hijacks are
/// bypassed automatically via `IP_UNICAST_IF` + `bind()`, and unreachable or
/// refused targets fail within 6s with an actionable diagnosis instead of
/// hanging ~21s and printing `error: protocol fault (couldn't read status
/// message): No error`.
#[tauri::command(async)]
fn wifi_pair(address: String, password: String, state: tauri::State<'_, AppState>) -> Result<String, String> {
    let address = address.trim();
    let password = password.trim();
    if address.is_empty() || password.is_empty() {
        return Err("Informe o endereco ip:porta e o codigo de pareamento.".to_owned());
    }

    if let Ok(target_v4) = address.parse::<std::net::SocketAddrV4>() {
        if !target_v4.ip().is_loopback() {
            if let Ok(relay) = mdns_wifi::PairTcpRelay::start(target_v4) {
                let relay_addr = relay.local_addr().to_owned();
                let res = run_adb_with_timeout(&state, &["pair", &relay_addr, password], Duration::from_secs(20));
                let dial = relay.finish();
                return match res {
                    Ok(out) if out.to_ascii_lowercase().contains("successfully paired") => {
                        Ok(out.replace(&relay_addr, address))
                    }
                    Ok(out) => {
                        if dial.attempted && !dial.connected {
                            Err(mdns_wifi::format_dial_error(address, *target_v4.ip(), &dial, true))
                        } else if out.is_empty() {
                            Err(format!("Falha ao parear com {address}."))
                        } else {
                            Err(out.replace(&relay_addr, address))
                        }
                    }
                    Err(err) => {
                        if dial.attempted && !dial.connected {
                            Err(mdns_wifi::format_dial_error(address, *target_v4.ip(), &dial, true))
                        } else if dial.connected && err.to_ascii_lowercase().contains("protocol fault") {
                            Err(format!(
                                "O celular encerrou o pareamento em {address}. Confirme o codigo de pareamento ou gere um novo QR Code e tente novamente."
                            ))
                        } else {
                            Err(err.replace(&relay_addr, address))
                        }
                    }
                };
            }
        }
    }

    let out = run_adb_with_timeout(&state, &["pair", address, password], Duration::from_secs(30))?;
    let lower = out.to_ascii_lowercase();
    if lower.contains("successfully paired") {
        Ok(out)
    } else {
        Err(if out.is_empty() {
            format!("Falha ao parear com {address}.")
        } else {
            out
        })
    }
}

/// `adb connect`. Automatically opens a persistent LAN-bound TCP relay when a
/// VPN/Tailscale subnet route hijacks the phone's local LAN subnet, and checks
/// stdout explicitly because `adb connect` exits 0 even on failures.
#[tauri::command(async)]
fn wifi_connect(address: String, state: tauri::State<'_, AppState>) -> Result<String, String> {
    let address = address.trim();
    if address.is_empty() {
        return Err("Informe o endereco ip:porta para conectar.".to_owned());
    }

    let mut adb_target = address.to_owned();
    let mut relay_dial: Option<(std::net::Ipv4Addr, std::sync::Arc<std::sync::Mutex<mdns_wifi::RelayDialState>>)> =
        None;

    if let Ok(target_v4) = address.parse::<std::net::SocketAddrV4>() {
        if !target_v4.ip().is_loopback() {
            if let Some(lan_iface) = mdns_wifi::needs_lan_bypass(target_v4) {
                if let Ok((local_addr, last_dial)) = mdns_wifi::ensure_persistent_wifi_relay(target_v4, lan_iface) {
                    adb_target = local_addr;
                    relay_dial = Some((*target_v4.ip(), last_dial));
                }
            }
        }
    }

    let out = match run_adb_with_timeout(&state, &["connect", &adb_target], Duration::from_secs(12)) {
        Ok(out) => out,
        Err(err) => {
            if let Some((ip, slot)) = relay_dial {
                if let Ok(dial) = slot.lock() {
                    if dial.attempted && !dial.connected {
                        return Err(mdns_wifi::format_dial_error(address, ip, &dial, false));
                    }
                }
            }
            return Err(err);
        }
    };

    let lower = out.to_ascii_lowercase();
    let failed = lower.contains("failed to")
        || lower.contains("cannot connect")
        || lower.contains("unable to")
        || lower.contains("connection refused");
    if !failed && (lower.contains("connected to") || lower.contains("already connected")) {
        if let Ok(target_v4) = address.parse::<std::net::SocketAddrV4>() {
            if !target_v4.ip().is_loopback() {
                for stale_local in mdns_wifi::stop_stale_relays_for_ip(*target_v4.ip(), target_v4) {
                    let _ = run_adb_with_timeout(&state, &["disconnect", &stale_local], Duration::from_secs(4));
                }
            }
        }
        if adb_target != address {
            Ok(format!("connected to {address} (via {adb_target})"))
        } else {
            Ok(out)
        }
    } else {
        if let Some((ip, slot)) = relay_dial {
            if let Ok(dial) = slot.lock() {
                if dial.attempted && !dial.connected {
                    return Err(mdns_wifi::format_dial_error(address, ip, &dial, false));
                }
            }
        }
        Err(if out.is_empty() {
            format!("Falha ao conectar em {address}.")
        } else {
            out
        })
    }
}

/// Disconnects a Wi-Fi ADB device (`adb disconnect <serial>`), tears down any
/// local LAN-bound relay backing `127.0.0.1:<port>`, and stops any live mirror
/// or logcat stream attached to that exact serial.
#[tauri::command(async)]
fn wifi_disconnect(
    serial: String,
    state: tauri::State<'_, AppState>,
    app: AppHandle,
) -> Result<String, String> {
    let serial = serial.trim().to_owned();
    if serial.is_empty() {
        return Err("Informe o dispositivo para desconectar.".to_owned());
    }

    mirror_stream::stop_canvas_mirror_for_serial(&serial, Some(&app));

    let legacy_matches = state
        .session
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().map(|s| s.serial == serial))
        .unwrap_or(false);
    if legacy_matches {
        stop_session(&state, &app);
    }

    let logcat_matches = state
        .logcat
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().map(|s| s.serial == serial))
        .unwrap_or(false);
    if logcat_matches {
        stop_logcat_stream(&state);
    }

    mdns_wifi::stop_persistent_wifi_relay(&serial);

    match run_adb_with_timeout(&state, &["disconnect", &serial], Duration::from_secs(6)) {
        Ok(out) => Ok(if out.is_empty() {
            format!("disconnected {serial}")
        } else {
            out
        }),
        Err(err) => {
            let lower = err.to_ascii_lowercase();
            if lower.contains("no such device") || lower.contains("disconnected") {
                Ok(format!("disconnected {serial}"))
            } else {
                Err(err)
            }
        }
    }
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
    *state.studio_request.lock().map_err(|_| error("Estado do Studio indisponivel"))? =
        Some(StudioRequest { serial: serial.clone(), options: options.clone() });

    // Destroy any previous Studio without blocking the Tauri runtime thread.
    // A stuck undecorated blank webview used to leave an uncloseable window.
    if let Some(window) = app.get_webview_window("studio") {
        stop_session_for("studio", &state, &app);
        let _ = window.destroy();
    }

    let studio_url = studio_url();

    // Native decorations are intentional: if the webview fails to paint, the
    // Windows title-bar close button remains available. Sized to a clean mobile
    // portrait ratio so the mirrored screen fills the capture area edge-to-edge.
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
    // Peek (clone) instead of take: if the Studio webview is slow to mount and
    // the user reopens it, the request must still be available for the retry.
    // The request is cleared only when `open_studio` replaces it with a new one.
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
// ---------------------------------------------------------------------------
// Android SDK / AVD management (Emu-style device manager)
// ---------------------------------------------------------------------------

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

/// Runs an SDK tool (`sdkmanager`, `avdmanager`, `emulator`) and returns its
/// trimmed output.
///
/// Both pipes are drained on their own reader threads while the child runs.
/// These tools print far more than an OS pipe buffer holds - a full
/// `sdkmanager --list` is tens of kilobytes - and a child that fills the pipe
/// blocks on write and never exits. Reading the pipes only after the child had
/// finished deadlocked the caller until the deadline (and past it), which is
/// what froze the window on startup.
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
                // `sdkmanager.bat` runs java as a grandchild that inherits the
                // pipes, so killing the wrapper alone leaves the readers
                // blocked on a live process. `/T` takes the whole tree down.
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

/// Kills a process and every descendant (`taskkill /T`), so a `.bat` wrapper
/// cannot leave the java child behind holding the pipes.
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

/// 0-JVM Cold Start: reads SDK `devices.xml` + built-in `sdklib` profiles directly from disk.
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

/// 0-JVM Cold Start: reads `~/.android/avd/*.ini` + `config.ini` directly in `< 1 ms`.
#[tauri::command(async)]
fn list_avds() -> Result<Vec<AvdInfo>, String> {
    devtools::list_avds_native()
}

/// 0-JVM Cold Start: reads `system-images/*/*/*/package.xml` directly from disk.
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

/// Ensures the target AVD is configured for host GPU hardware acceleration and
/// Address Space Graphics (`asg`) shared-memory transport (preventing sluggish
/// CPU software rendering or legacy `pipe` GPU bottlenecks on AMD/NVIDIA GPUs)
/// and clears stale lock files left behind by interrupted emulator processes.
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

    // Fast non-blocking check (~120 ms) for immediate flag/DLL errors; watch the
    // remaining boot window asynchronously so the UI never freezes for 3.5 seconds!
    thread::sleep(Duration::from_millis(120));
    if let Ok(Some(status)) = child.try_wait() {
        if let Ok(mut map) = emulator_pids().lock() {
            if map.get(&name).copied() == Some(child_pid) {
                map.remove(&name);
            }
        }
        let tail = fs::read_to_string(&log_path)
            .unwrap_or_default()
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("")
            .trim()
            .chars()
            .take(180)
            .collect::<String>();
        emit_log(
            &app,
            "error",
            format!("Emulador {name} encerrou ({status}): {tail} ({})", log_path.display()),
        );
        return Err(format!("Nao foi possivel abrir o emulador {name}. Verifique se ha memoria disponivel e se outro emulador nao esta usando o mesmo perfil."));
    }

    let name_watch = name.clone();
    thread::spawn(move || {
        for _ in 0..16 {
            thread::sleep(Duration::from_millis(200));
            if let Ok(Some(status)) = child.try_wait() {
                if let Ok(mut map) = emulator_pids().lock() {
                    if map.get(&name_watch).copied() == Some(child_pid) {
                        map.remove(&name_watch);
                    }
                }
                let was_cancelled = cancelled_avds()
                    .lock()
                    .ok()
                    .map(|mut set| set.remove(&name_watch))
                    .unwrap_or(false);
                if was_cancelled {
                    return;
                }
                let tail = fs::read_to_string(&log_path)
                    .unwrap_or_default()
                    .lines()
                    .rev()
                    .find(|line| !line.trim().is_empty())
                    .unwrap_or("")
                    .trim()
                    .chars()
                    .take(180)
                    .collect::<String>();
                emit_log(
                    &app,
                    "error",
                    format!("Emulador {name_watch} encerrou precocemente ({status}): {tail}"),
                );
                let _ = app.emit(
                    "emulator-start-failed",
                    serde_json::json!({
                        "name": name_watch,
                        "message": format!("O emulador {name_watch} fechou antes de concluir a inicializacao.")
                    }),
                );
                return;
            }
        }
    });

    Ok(format!("Iniciando {name}..."))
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

    // Resolve the AVD name if we only got an `emulator-XXXX` serial, so we can
    // fall back to terminating its process tree if it is still booting/offline.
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

    // 1. Graceful shutdown via emulator console when an `emulator-*` serial exists.
    let emu_kill_res = if target.starts_with("emulator-") {
        run_adb_with_timeout(&state, &["-s", target, "emu", "kill"], Duration::from_secs(4))
    } else {
        Err(String::new())
    };

    // 2. If `emu kill` failed (common while booting/offline) or no serial existed yet,
    //    terminate the tracked emulator process tree directly.
    let tracked_pid = resolved_name
        .as_ref()
        .and_then(|avd| emulator_pids().lock().ok().and_then(|mut map| map.remove(avd)))
        .or_else(|| {
            // If only a single tracked emulator PID exists while booting before `avd name`
            // responds, terminate that PID cleanly.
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

    // 3. Last-resort fallback for an untracked offline `emulator-XXXX` (e.g. started
    //    before app restart): locate its `pid_<pid>.ini` file matching `port.serial=<XXXX>`.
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

/// The AVD name behind an `emulator-XXXX` serial. `adb emu avd name` answers
/// with a trailing blank line and an "OK" sentinel, so both are stripped.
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
    tauri::Builder::default()
        .setup(|app| {
            let binaries_dir = binary_dir(app.handle())?;
            adb_client::init_adb_path(binaries_dir.join("adb.exe"));
            adb_client::spawn_device_tracker(app.handle().clone());
            let profiles_path = app.path().app_data_dir()?.join("profiles.json");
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
            match event {
                tauri::WindowEvent::CloseRequested { .. } if window.label() == "main" => {
                    quit_app(&window.app_handle());
                }
                tauri::WindowEvent::CloseRequested { api, .. } if window.label() == "studio" => {
                    api.prevent_close();
                    if let Some(state) = window.try_state::<AppState>() {
                        stop_session_for("studio", &state, &window.app_handle());
                    }
                    let _ = window.destroy();
                }
                tauri::WindowEvent::Destroyed if window.label() == "studio" => {
                    if let Some(state) = window.try_state::<AppState>() {
                        stop_session_for("studio", &state, &window.app_handle());
                    }
                }
                _ => {}
            }
        })
        .invoke_handler(tauri::generate_handler![
            list_devices, device_info, start_mirror, stop_mirror, start_logcat, stop_logcat, set_mirror_bounds,
            send_key, screenshot, pick_apk, install_apk, connect_wifi, open_studio,
            wifi_pairing_service, wifi_connect_services, wifi_pair, wifi_connect, wifi_disconnect,
            save_profile, load_profiles, studio_bootstrap, display_geometry,
            mirror_running, mirror_fps, mirror_renderer, window_command, resume_mirror_surface,
            float_window, start_replay, stop_replay, replay_status, save_replay,
            device_shell, emu_command, pick_image, pick_file, pick_save_path, reveal_in_folder,
            device_kind, read_image_data_url,
            start_record, stop_record, record_running,
            sdk_status, list_avds, list_system_images, list_device_profiles, create_avd, delete_avd, start_avd, stop_avd, avd_name, install_system_image,
            adb_client::screen_png,
            mirror_stream::start_canvas_mirror,
            mirror_stream::emulator_boot_completed,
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
        capture_window_title, concrete, is_apk_path, locate_binary_dir, logcat_args, logcat_level,
        media_tool, mirror_args, parse_display_size, parse_fps_line, parse_mdns_services,
        parse_refresh_rate, parse_renderer_line, parse_surface_orientation, parse_texture_line,
        replay_output_dir, studio_page, studio_url, MdnsService, MirrorOptions,
    };
    use tauri::WebviewUrl;
    use std::{fs, time::{SystemTime, UNIX_EPOCH}};

    use super::run_sdk_tool;
    use std::path::Path;
    use std::time::{Duration, Instant};

    /// Regression: `sdkmanager --list` prints tens of kilobytes. The old
    /// implementation only read the pipes once the child had exited, so the
    /// child blocked on a full pipe and the caller waited out the whole
    /// deadline instead of getting an answer.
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

    /// Regression: a tool that never answers has to be killed together with its
    /// descendants, otherwise the pipe readers block on a live grandchild.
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
        // The backend applies always-on-top via the Tauri window API, not a
        // scrcpy flag, so the args should not contain it; this test guards
        // against accidentally pushing it into the subprocess.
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
    fn fps_lines_from_scrcpy_are_parsed() {
        assert_eq!(parse_fps_line("123 fps"), Some(123));
        assert_eq!(parse_fps_line("  60 fps\n"), Some(60));
        // Ordinary scrcpy log lines must never be mistaken for a frame rate.
        assert_eq!(parse_fps_line("[server] INFO: Device: Pixel 6"), None);
        assert_eq!(parse_fps_line("Texture: 1080x2340"), None);
        assert_eq!(parse_fps_line("fps"), None);
        assert_eq!(parse_fps_line(""), None);
    }

    #[test]
    fn mirror_asks_for_the_frame_rate_and_defaults_to_the_high_quality_profile() {
        let options = MirrorOptions::default();
        let args = mirror_args("device", &options, "DroidDock");
        assert!(args.iter().any(|arg| arg == "--print-fps"));
        assert_eq!(options.bitrate, "8M");
        // Physical devices keep native resolution with no artificial downscale.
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
    fn texture_and_surface_orientation_parsers_handle_real_device_lines() {
        assert_eq!(parse_texture_line("INFO: Texture: 1080x2400"), Some((1080, 2400)));
        assert_eq!(parse_texture_line("[server] INFO: Texture: 800x1776\n"), Some((800, 1776)));
        assert_eq!(parse_texture_line("INFO: Device: Pixel 8"), None);

        assert_eq!(parse_surface_orientation("  SurfaceOrientation: 1\n0\n"), Some(1));
        assert_eq!(parse_surface_orientation("3\n"), Some(3));
        assert_eq!(parse_surface_orientation("SurfaceOrientation: 9\n"), None);
    }

    /* --- rendering, input forwarding, floating window, replay ------------- */

    #[test]
    fn auto_render_choices_never_reach_the_scrcpy_command() {
        let mut options = MirrorOptions::default();
        options.render_driver = "auto".to_owned();
        options.render_fit = "  ".to_owned();
        options.mouse_mode = "auto".to_owned();
        options.gamepad_mode = String::new();
        let args = mirror_args("device", &options, "DroidDock");
        // `--render-driver` is only a hint to SDL, so "auto" must stay silent
        // rather than pin a backend the app cannot guarantee.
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
        // "disabled" is a documented value for --mouse/--keyboard/--gamepad, so
        // folding it into "unset" would silently turn the mode back on.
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
        // Regression guard for the embedding path: the reparented child HWND
        // ignores every one of these, so emitting them would be a lie.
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
    fn the_renderer_comes_from_the_line_scrcpy_prints() {
        assert_eq!(parse_renderer_line("INFO: Renderer: direct3d11"), Some("direct3d11".to_owned()));
        assert_eq!(parse_renderer_line("[server] INFO: Renderer: opengl"), Some("opengl".to_owned()));
        // Ordinary scrcpy lines must never be mistaken for a renderer.
        assert_eq!(parse_renderer_line("INFO: Renderer:"), None);
        assert_eq!(parse_renderer_line("INFO: Device: Pixel 6"), None);
        assert_eq!(parse_renderer_line("123 fps"), None);
    }

    #[test]
    fn a_saved_replay_lands_beside_the_screenshots() {
        let dir = replay_output_dir();
        assert!(dir.ends_with("Pictures\\DroidDock") || dir.ends_with("Pictures/DroidDock"), "{}", dir.display());
        // ffmpeg is reported by absolute path when it exists, and the resolver
        // must never invent one.
        let ffmpeg = media_tool("ffmpeg");
        assert!(ffmpeg.ends_with("ffmpeg.exe") || ffmpeg == "ffmpeg", "{ffmpeg}");
    }

    /// The documented `adb mdns services` shape, including a QR pairing server
    /// (`studio-…`) beside the code-based one, which is what the wireless
    /// pairing flow has to pick apart.
    const MDNS_SAMPLE: &str = "\
List of discovered mdns services
adb-14141FDF600081          _adb._tcp             192.168.86.38:5555
adb-14141FDF600081-QXjCrW   _adb-tls-pairing._tcp  192.168.86.38:33861
adb-14141FDF600081-TnSdi9   _adb-tls-connect._tcp  192.168.86.38:33015
studio-g@<xeYnap/           _adb-tls-pairing._tcp  192.168.86.39:55861
";

    #[test]
    fn mdns_services_are_split_into_instance_service_and_address() {
        let rows = parse_mdns_services(MDNS_SAMPLE);
        assert_eq!(rows.len(), 4, "the header line must not become a row: {rows:?}");
        assert_eq!(
            rows[0],
            MdnsService {
                instance: "adb-14141FDF600081".to_owned(),
                service: "_adb._tcp".to_owned(),
                address: "192.168.86.38:5555".to_owned(),
            }
        );
        assert_eq!(rows[3].instance, "studio-g@<xeYnap/");
        assert_eq!(rows[3].service, "_adb-tls-pairing._tcp");
        assert_eq!(rows[3].address, "192.168.86.39:55861");
    }

    /// The instance is matched exactly and only against the pairing service:
    /// the same device also advertises `_adb-tls-connect`, and the code-based
    /// pairing server has a different instance name.
    #[test]
    fn only_the_scanned_instance_resolves_to_a_pairing_address() {
        let rows = parse_mdns_services(MDNS_SAMPLE);
        let found = rows
            .iter()
            .find(|row| row.instance == "studio-g@<xeYnap/" && row.service == "_adb-tls-pairing._tcp")
            .map(|row| row.address.clone());
        assert_eq!(found.as_deref(), Some("192.168.86.39:55861"));

        let missing = rows
            .iter()
            .find(|row| row.instance == "studio-NOTSCANNED" && row.service == "_adb-tls-pairing._tcp");
        assert!(missing.is_none(), "an unscanned instance must not resolve");
    }

    /// An mDNS instance name may contain spaces; splitting on whitespace
    /// naively would truncate it and the exact match above would never fire.
    #[test]
    fn an_instance_name_with_spaces_survives_the_split() {
        let rows = parse_mdns_services("studio-a b c   _adb-tls-pairing._tcp   10.0.0.5:41234\n");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].instance, "studio-a b c");
        assert_eq!(rows[0].address, "10.0.0.5:41234");
    }

    #[test]
    fn unusable_mdns_lines_are_dropped_instead_of_panicking() {
        let rows = parse_mdns_services(
            "List of discovered mdns services\n\
             \n\
             adb server not running\n\
             only-one-field\n\
             two fields _adb._tcp\n\
             name _adb-tls-connect._tcp no-port\n",
        );
        assert!(rows.is_empty(), "{rows:?}");
    }
}

#[cfg(target_os = "windows")]
mod windows_embed {
    use super::{error, FloatGeometry, MirrorBounds};
    use std::{ptr::null_mut, thread, time::{Duration, Instant}};
    use tauri::WebviewWindow;
    use windows_sys::Win32::{Foundation::{BOOL, HWND, LPARAM}, Graphics::Gdi::CreateRoundRectRgn, UI::WindowsAndMessaging::*};

    unsafe extern "system" {
        fn SetWindowRgn(hwnd: HWND, region: isize, redraw: BOOL) -> i32;
        fn DeleteObject(hobj: isize) -> BOOL;
    }

    /// Apply a rounded-rect clip region to the embedded surface. The previous
    /// region (if any) is returned so the caller can `DeleteObject` it; failing
    /// to destroy old regions leaks a GDI handle on every resize tick.
    fn round_video_surface(hwnd: HWND, bounds: &MirrorBounds) -> Option<isize> {
        let radius = (bounds.width.min(bounds.height) / 13).clamp(18, 32);
        unsafe {
            let region = CreateRoundRectRgn(0, 0, bounds.width.max(1) + 1, bounds.height.max(1) + 1, radius, radius);
            // SetWindowRgn takes ownership of the new region and returns the
            // previous one, which we must delete to avoid leaking GDI handles
            // on every resize call.
            let previous = SetWindowRgn(hwnd, region as isize, 1);
            if previous != 0 { Some(previous as isize) } else { None }
        }
    }

    struct Search { pid: u32, hwnd: HWND }
    unsafe extern "system" fn find_by_pid(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let search = unsafe { &mut *(lparam as *mut Search) };
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid); }
        if pid == search.pid && unsafe { IsWindowVisible(hwnd) } != 0 {
            search.hwnd = hwnd;
            return 0;
        }
        1
    }
    fn find(pid: u32) -> HWND {
        let mut search = Search { pid, hwnd: null_mut() };
        unsafe { EnumWindows(Some(find_by_pid), &mut search as *mut Search as LPARAM); }
        search.hwnd
    }

    /// Waits for scrcpy's own top-level window and returns it without touching
    /// it. The floating mode needs the HWND only to move it later; reparenting
    /// is exactly what makes `--always-on-top` and `--window-x` inert, so this
    /// deliberately does nothing else.
    pub fn find_top_level(pid: u32, millis: u64) -> Option<isize> {
        let deadline = Instant::now() + Duration::from_millis(millis);
        loop {
            let hwnd = find(pid);
            if !hwnd.is_null() { return Some(hwnd as isize); }
            if Instant::now() >= deadline { return None; }
            thread::sleep(Duration::from_millis(80));
        }
    }

    /// Moves the floating window and keeps it above the DroidDock webview.
    /// `HWND_TOPMOST` rather than `HWND_TOP`: a borderless always-on-top window
    /// has to survive a focus change, otherwise the "side by side" layout loses
    /// the phone the moment the user clicks the IDE.
    pub fn move_float(hwnd: isize, geometry: &FloatGeometry) -> bool {
        if hwnd == 0 { return false; }
        unsafe {
            SetWindowPos(
                hwnd as HWND,
                HWND_TOPMOST,
                geometry.x,
                geometry.y,
                geometry.width.max(80),
                geometry.height.max(80),
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            ) != 0
        }
    }

    /// Applies the floating window opacity. `WS_EX_LAYERED` has to be set for
    /// `SetLayeredWindowAttributes` to have any effect; the return value tells
    /// the caller whether the style took, because an SDL window that refuses it
    /// keeps painting at 100% and the slider would otherwise look broken.
    pub fn set_opacity(hwnd: isize, percent: u32) -> bool {
        if hwnd == 0 { return false; }
        let percent = percent.clamp(35, 100);
        if percent >= 100 { return true; }
        unsafe {
            let target = hwnd as HWND;
            let style = GetWindowLongPtrW(target, GWL_EXSTYLE);
            if style & WS_EX_LAYERED as isize == 0 {
                SetWindowLongPtrW(target, GWL_EXSTYLE, style | WS_EX_LAYERED as isize);
            }
            let alpha = ((percent * 255) / 100) as u8;
            SetLayeredWindowAttributes(target, 0, alpha, LWA_ALPHA) != 0
        }
    }
    pub fn wait_and_embed(window: &WebviewWindow, pid: u32, bounds: &MirrorBounds) -> Result<isize, String> {
        let deadline = Instant::now() + Duration::from_secs(12);
        let child = loop {
            let hwnd = find(pid);
            if !hwnd.is_null() { break hwnd; }
            if Instant::now() >= deadline { return Err(error("O scrcpy nÃ£o criou uma janela em 12 segundos. Veja os logs integrados para o motivo.")); }
            thread::sleep(Duration::from_millis(80));
        };
        let parent = window.hwnd().map_err(|e| error(format!("NÃ£o foi possÃ­vel obter a janela do DroidDock: {e}")))?.0;
        unsafe {
            let style = GetWindowLongPtrW(child, GWL_STYLE);
            SetWindowLongPtrW(child, GWL_STYLE, (style & !(WS_POPUP as isize | WS_CAPTION as isize | WS_THICKFRAME as isize)) | WS_CHILD as isize | WS_VISIBLE as isize);
            SetParent(child, parent);
            // Put the reparented SDL child above the Tauri WebView2. The
            // webview is a full-window sibling created after the mirror child,
            // so without an explicit HWND_TOP it stays above the surface and
            // swallows every mouse click, making the mirror un-navigable.
            SetWindowPos(child, HWND_TOP, bounds.x, bounds.y, bounds.width.max(1), bounds.height.max(1), SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_SHOWWINDOW);
            let _ = round_video_surface(child, bounds);
        }
        Ok(child as isize)
    }
    pub fn resize(hwnd: isize, bounds: &MirrorBounds) -> bool {
        unsafe {
            let moved = MoveWindow(hwnd as HWND, bounds.x, bounds.y, bounds.width.max(1), bounds.height.max(1), 1) != 0;
            // WebView2 can reassert itself on top after a relayout; re-raising
            // the surface here keeps clicks reaching the SDL window.
            SetWindowPos(hwnd as HWND, HWND_TOP, bounds.x, bounds.y, bounds.width.max(1), bounds.height.max(1), SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_SHOWWINDOW);
            if let Some(old) = round_video_surface(hwnd as HWND, bounds) {
                DeleteObject(old);
            }
            moved
        }
    }
    /// The reparented SDL surface is a real child HWND, so it always paints on
    /// top of the webview. Hiding it is the only way to let another route or a
    /// dialog become visible without tearing the scrcpy session down.
    pub fn set_visible(hwnd: isize, visible: bool) {
        if hwnd == 0 { return; }
        unsafe { ShowWindow(hwnd as HWND, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE }); }
    }
    pub fn release(hwnd: isize) {
        if hwnd == 0 { return; }
        unsafe {
            let hwnd = hwnd as HWND;
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
            SetWindowLongPtrW(hwnd, GWL_STYLE, (style & !(WS_CHILD as isize)) | WS_POPUP as isize | WS_CAPTION as isize | WS_THICKFRAME as isize);
            SetParent(hwnd, null_mut());
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod windows_embed {
    use super::{MirrorBounds};
    use super::{FloatGeometry, MirrorBounds};
    pub fn wait_and_embed(_: &WebviewWindow, _: u32, _: &MirrorBounds) -> Result<isize, String> { Err("O espelhamento embutido requer Windows".to_owned()) }
    pub fn resize(_: isize, _: &MirrorBounds) -> bool { false }
    pub fn set_visible(_: isize, _: bool) {}
    pub fn release(_: isize) {}
    pub fn find_top_level(_: u32, _: u64) -> Option<isize> { None }
    pub fn move_float(_: isize, _: &FloatGeometry) -> bool { false }
    pub fn set_opacity(_: isize, _: u32) -> bool { false }
}
