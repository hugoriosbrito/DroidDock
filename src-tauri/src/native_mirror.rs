use crate::connection;
use crate::mirror_stream::{self, MirrorPhase, MirrorSessionView};
use crate::{emit_log, hundred, mirror_args, windows_embed, yes, AppState, MirrorOptions, NoConsole};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, Stdio};
use std::sync::MutexGuard;
use std::thread;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager, WebviewWindow};
use tokio::sync::watch;

const EXIT_CLOSED: i32 = 0;
const EXIT_DISCONNECTED: i32 = 2;

fn loss_reason(code: Option<i32>) -> Option<&'static str> {
    match code {
        Some(EXIT_CLOSED) => None,
        Some(EXIT_DISCONNECTED) => Some("o aparelho foi desconectado"),
        _ => Some("o scrcpy encerrou com erro"),
    }
}
const WINDOW_BUDGET: Duration = Duration::from_secs(12);
const MODE: &str = "scrcpy";

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MirrorBounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    #[serde(default = "yes")]
    pub visible: bool,
}

impl MirrorBounds {
    fn is_paintable(&self) -> bool {
        self.visible && self.width > 8 && self.height > 8
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FloatGeometry {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    #[serde(default = "hundred")]
    pub opacity: u32,
}

impl FloatGeometry {
    fn opacity_percent(&self) -> u32 {
        self.opacity.clamp(35, 100)
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FloatApplied {
    moved: bool,
    opacity: u32,
    layered: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MirrorStarted {
    session_id: String,
    pid: u32,
    command: Vec<String>,
    embedded: bool,
}

struct Surface {
    child: Child,
    hwnd: isize,
}

pub(crate) struct NativeSession {
    view: MirrorSessionView,
    options: MirrorOptions,
    surface: Option<Surface>,
    bounds: MirrorBounds,
    visible: bool,
    suspended: bool,
    stop: watch::Sender<bool>,
}

impl NativeSession {
    fn is_embedded(&self) -> bool {
        !self.options.floating
    }

    fn hwnd(&self) -> isize {
        self.surface.as_ref().map_or(0, |surface| surface.hwnd)
    }

    fn show(&mut self, visible: bool) {
        windows_embed::set_visible(self.hwnd(), visible);
        self.visible = visible;
    }

    fn adopt(&mut self, surface: Surface) {
        let hwnd = surface.hwnd;
        self.surface = Some(surface);
        if self.is_embedded() {
            if self.bounds.is_paintable() && !self.suspended {
                windows_embed::resize(hwnd, &self.bounds);
                self.show(true);
            } else {
                self.show(false);
            }
        } else {
            windows_embed::set_opacity(hwnd, self.options.float_opacity);
        }
    }

    fn end(&mut self) {
        self.stop.send_replace(true);
        if let Some(mut surface) = self.surface.take() {
            if self.is_embedded() {
                windows_embed::release(surface.hwnd);
            }
            let _ = surface.child.kill();
            let _ = surface.child.wait();
        }
        self.view.phase = MirrorPhase::Stopped;
        self.view.fps = 0;
    }
}

fn lock(state: &AppState) -> MutexGuard<'_, Option<NativeSession>> {
    state.session.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn with_session<T>(app: &AppHandle, id: &str, change: impl FnOnce(&mut NativeSession) -> T) -> Option<T> {
    let state = app.try_state::<AppState>()?;
    let (outcome, changed) = {
        let mut slot = lock(&state);
        let session = slot.as_mut().filter(|session| session.view.id == id)?;
        let before = session.view.clone();
        let outcome = change(session);
        (outcome, (session.view != before).then(|| session.view.clone()))
    };
    if let Some(view) = changed {
        mirror_stream::announce(app, &view);
    }
    Some(outcome)
}

pub(crate) fn view(state: &AppState) -> Option<MirrorSessionView> {
    lock(state).as_ref().map(|session| session.view.clone())
}

pub(crate) fn stop_where(app: &AppHandle, matches: impl Fn(&MirrorSessionView) -> bool) -> bool {
    let Some(state) = app.try_state::<AppState>() else { return false };
    let ended = {
        let mut slot = lock(&state);
        let matched = slot.as_ref().is_some_and(|session| matches(&session.view));
        matched.then(|| slot.take()).flatten()
    };
    let Some(mut session) = ended else { return false };
    session.end();
    mirror_stream::announce(app, &session.view);
    emit_log(app, "info", "Espelhamento encerrado.");
    true
}

fn parse_renderer_line(line: &str) -> Option<String> {
    let (_, rest) = line.split_once("Renderer:")?;
    let value = rest.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

fn parse_texture_line(line: &str) -> Option<(u32, u32)> {
    let (_, rest) = line.split_once("Texture:")?;
    let (width, height) = rest.split_whitespace().next()?.split_once('x')?;
    Some((width.parse().ok()?, height.parse().ok()?))
}

fn parse_fps_line(line: &str) -> Option<u32> {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    tokens.windows(2).find_map(|pair| {
        let value = pair[0].parse::<u32>().ok()?;
        pair[1].starts_with("fps").then_some(value)
    })
}

fn read_output(reader: impl Read + Send + 'static, app: AppHandle, id: String) {
    thread::spawn(move || {
        for line in BufReader::new(reader).lines().map_while(Result::ok) {
            if line.trim().is_empty() {
                continue;
            }
            if let Some(fps) = parse_fps_line(&line) {
                with_session(&app, &id, |session| session.view.fps = fps);
                continue;
            }
            if let Some(renderer) = parse_renderer_line(&line) {
                with_session(&app, &id, |session| session.view.mode = format!("{MODE}-{renderer}"));
            }
            if let Some((width, height)) = parse_texture_line(&line) {
                with_session(&app, &id, |session| {
                    (session.view.width, session.view.height) = (width, height);
                });
            }
            emit_log(&app, "info", line);
        }
    });
}

fn launch(
    app: &AppHandle,
    window: &WebviewWindow,
    id: &str,
    serial: &str,
    options: &MirrorOptions,
    bounds: &MirrorBounds,
) -> Result<(Surface, Vec<String>), String> {
    let binaries_dir = app.state::<AppState>().binaries_dir.clone();
    let args = mirror_args(serial, options, &format!("DroidDock {serial}"));
    emit_log(app, "info", format!("Iniciando scrcpy {}", args.join(" ")));
    let mut child = Command::new(binaries_dir.join("scrcpy.exe"))
        .args(&args)
        .current_dir(&binaries_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(0x0800_0000)
        .spawn()
        .map_err(|e| format!("Não foi possível iniciar o scrcpy ({e})."))?;
    if let Some(stdout) = child.stdout.take() {
        read_output(stdout, app.clone(), id.to_owned());
    }
    if let Some(stderr) = child.stderr.take() {
        read_output(stderr, app.clone(), id.to_owned());
    }
    let opened = windows_embed::wait_for_window(&mut child, WINDOW_BUDGET).and_then(|hwnd| {
        if options.floating {
            Ok(hwnd)
        } else {
            windows_embed::embed(window, hwnd, bounds).map(|()| hwnd)
        }
    });
    match opened {
        Ok(hwnd) => Ok((Surface { child, hwnd }, args)),
        Err(reason) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(reason)
        }
    }
}

fn go_live(app: &AppHandle, id: &str, serial: &str, surface: Surface) -> bool {
    let mut surface = Some(surface);
    let adopted = with_session(app, id, |session| {
        if let Some(surface) = surface.take() {
            session.adopt(surface);
        }
        session.view.phase = MirrorPhase::Live;
        session.view.reason = None;
        session.view.serial = serial.to_owned();
    });
    if let Some(mut orphan) = surface {
        let _ = orphan.child.kill();
        let _ = orphan.child.wait();
    }
    adopted.is_some()
}

#[tauri::command]
pub(crate) async fn start_mirror(
    window: WebviewWindow,
    app: AppHandle,
    serial: String,
    options: MirrorOptions,
    bounds: MirrorBounds,
) -> Result<MirrorStarted, String> {
    let identity = connection::identity_of(&serial).await;
    mirror_stream::stop_where(|view| view.identity == identity);
    stop_where(&app, |_| true);

    let id = mirror_stream::next_session_id();
    let (stop, stopped) = watch::channel(false);
    let view = MirrorSessionView {
        id: id.clone(),
        owner: window.label().to_owned(),
        serial: serial.clone(),
        identity,
        phase: MirrorPhase::Starting,
        mode: MODE.to_owned(),
        ws_url: None,
        fps: 0,
        width: 0,
        height: 0,
        reason: None,
    };
    mirror_stream::announce(&app, &view);
    *lock(&app.state::<AppState>()) = Some(NativeSession {
        view,
        options: options.clone(),
        surface: None,
        bounds,
        visible: false,
        suspended: false,
        stop,
    });
    let _ = window.set_always_on_top(options.always_on_top);

    let opened = {
        let (app, window, id, serial, options) =
            (app.clone(), window.clone(), id.clone(), serial.clone(), options.clone());
        connection::off_the_runtime(move || launch(&app, &window, &id, &serial, &options, &bounds)).await
    };
    let (surface, command) = opened.inspect_err(|_| {
        stop_where(&app, |view| view.id == id);
    })?;
    let pid = surface.child.id();
    if !go_live(&app, &id, &serial, surface) {
        return Err("O espelhamento foi cancelado.".to_owned());
    }
    tauri::async_runtime::spawn(supervise(app, window, id.clone(), stopped));
    Ok(MirrorStarted { session_id: id, pid, command, embedded: !options.floating })
}

async fn supervise(app: AppHandle, window: WebviewWindow, id: String, mut stopped: watch::Receiver<bool>) {
    let revive = async {
        let mut roster = connection::watch_roster();
        let mut failures = 0;
        let mut started = Instant::now();
        loop {
            let Some(Ok(process)) = with_session(&app, &id, |session| {
                session.surface.as_ref().map(|surface| windows_embed::ProcessExit::of(&surface.child))
            })
            .flatten()
            else {
                return;
            };
            let _ = tokio::task::spawn_blocking(move || process.wait()).await;
            let lost = with_session(&app, &id, |session| {
                let code = session.surface.take().and_then(|mut surface| surface.child.wait().ok()?.code());
                let reason = loss_reason(code);
                if let Some(reason) = reason {
                    session.view.phase = MirrorPhase::Reconnecting;
                    session.view.fps = 0;
                    session.view.reason = Some(reason.to_owned());
                }
                reason.is_some()
            });
            if lost != Some(true) {
                return;
            }
            if started.elapsed() >= mirror_stream::STABLE_LINK {
                failures = 0;
            }
            loop {
                let Some((serial, identity, options, bounds)) = with_session(&app, &id, |session| {
                    (
                        session.view.serial.clone(),
                        session.view.identity.clone(),
                        session.options.clone(),
                        session.bounds,
                    )
                }) else {
                    return;
                };
                let serial = mirror_stream::next_route(&mut roster, &identity, &serial, failures).await;
                failures += 1;
                let opened = {
                    let (app, window, id, serial) = (app.clone(), window.clone(), id.clone(), serial.clone());
                    connection::off_the_runtime(move || launch(&app, &window, &id, &serial, &options, &bounds))
                        .await
                };
                match opened {
                    Ok((surface, _)) => {
                        if !go_live(&app, &id, &serial, surface) {
                            return;
                        }
                        started = Instant::now();
                        break;
                    }
                    Err(reason) => {
                        with_session(&app, &id, |session| session.view.reason = Some(reason));
                    }
                }
            }
        }
    };
    tokio::select! {
        _ = stopped.wait_for(|stop| *stop) => {}
        () = revive => {}
    }
    stop_where(&app, |view| view.id == id);
}

pub(crate) fn hide_surface(app: &AppHandle) {
    let Some(state) = app.try_state::<AppState>() else { return };
    let mut slot = lock(&state);
    let Some(session) = slot.as_mut().filter(|session| session.is_embedded()) else { return };
    session.suspended = true;
    if session.visible {
        session.show(false);
    }
}

#[tauri::command]
pub(crate) fn set_mirror_bounds(
    bounds: MirrorBounds,
    window: WebviewWindow,
    state: tauri::State<'_, AppState>,
) -> bool {
    let mut slot = lock(&state);
    let docked_here =
        |session: &&mut NativeSession| session.view.owner == window.label() && session.is_embedded();
    let Some(session) = slot.as_mut().filter(docked_here) else { return false };
    let previous = std::mem::replace(&mut session.bounds, bounds);
    let was_hidden = std::mem::take(&mut session.suspended);
    let paintable = bounds.is_paintable();
    if paintable && (was_hidden || previous != bounds) {
        windows_embed::resize(session.hwnd(), &bounds);
    }
    if paintable != session.visible {
        session.show(paintable);
    }
    paintable
}

#[tauri::command]
pub(crate) fn float_window(
    geometry: FloatGeometry,
    state: tauri::State<'_, AppState>,
) -> Result<FloatApplied, String> {
    let slot = lock(&state);
    let session = slot.as_ref().ok_or("Nenhum espelhamento ativo.")?;
    if session.is_embedded() {
        return Err("O modo encaixado não tem janela flutuante para mover.".to_owned());
    }
    if session.hwnd() == 0 {
        return Err("A janela do scrcpy não foi encontrada.".to_owned());
    }
    let opacity = geometry.opacity_percent();
    Ok(FloatApplied {
        moved: windows_embed::move_float(session.hwnd(), &geometry),
        layered: windows_embed::set_opacity(session.hwnd(), opacity),
        opacity,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_closed_window_ends_the_floating_session() {
        assert_eq!(loss_reason(Some(0)), None);
        assert!(loss_reason(Some(2)).is_some());
        assert!(loss_reason(Some(1)).is_some());
        assert!(loss_reason(None).is_some());
    }

    #[test]
    fn fps_lines_from_scrcpy_are_parsed() {
        assert_eq!(parse_fps_line("123 fps"), Some(123));
        assert_eq!(parse_fps_line("  60 fps\n"), Some(60));
        assert_eq!(parse_fps_line("[server] INFO: Device: Pixel 6"), None);
        assert_eq!(parse_fps_line("Texture: 1080x2340"), None);
        assert_eq!(parse_fps_line("fps"), None);
        assert_eq!(parse_fps_line(""), None);
    }

    #[test]
    fn texture_lines_carry_the_live_geometry() {
        assert_eq!(parse_texture_line("INFO: Texture: 1080x2400"), Some((1080, 2400)));
        assert_eq!(parse_texture_line("[server] INFO: Texture: 800x1776\n"), Some((800, 1776)));
        assert_eq!(parse_texture_line("INFO: Device: Pixel 8"), None);
    }

    #[test]
    fn the_renderer_comes_from_the_line_scrcpy_prints() {
        assert_eq!(parse_renderer_line("INFO: Renderer: direct3d11"), Some("direct3d11".to_owned()));
        assert_eq!(parse_renderer_line("[server] INFO: Renderer: opengl"), Some("opengl".to_owned()));
        assert_eq!(parse_renderer_line("INFO: Renderer:"), None);
        assert_eq!(parse_renderer_line("INFO: Device: Pixel 6"), None);
        assert_eq!(parse_renderer_line("123 fps"), None);
    }

    #[test]
    fn a_hidden_or_collapsed_viewport_never_paints() {
        let bounds = MirrorBounds { x: 0, y: 0, width: 300, height: 600, visible: true };
        assert!(bounds.is_paintable());
        assert!(!MirrorBounds { visible: false, ..bounds }.is_paintable());
        assert!(!MirrorBounds { width: 2, ..bounds }.is_paintable());
    }
}
