use crate::connection::{self, Roster};
use crate::emulator_link::EmulatorLink;
use crate::mirror_input::ControlMessage;
use crate::scrcpy_link::ScrcpyLink;
use crate::stream_hub::{self, StreamHub};
use crate::{adb_client, emit_log, native_mirror, replay_buffer, stream_runtime, AppState, MirrorOptions};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, WebviewWindow};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot, watch};

const BOOT_BUDGET_MS: u64 = 60_000;
const FIRST_BOOT_BUDGET_MS: u64 = 600_000;
pub(crate) const STABLE_LINK: Duration = Duration::from_secs(10);
const RETRY: [Duration; 6] = [
    Duration::from_millis(400),
    Duration::from_millis(800),
    Duration::from_millis(1600),
    Duration::from_secs(3),
    Duration::from_secs(6),
    Duration::from_secs(10),
];

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MirrorStreamInfo {
    pub session_id: String,
    pub ws_url: String,
    pub mode: String,
    pub width: u32,
    pub height: u32,
    pub note: Option<String>,
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum MirrorPhase {
    Starting,
    Live,
    Reconnecting,
    Stopped,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MirrorSessionView {
    pub id: String,
    pub owner: String,
    pub serial: String,
    pub identity: String,
    pub phase: MirrorPhase,
    pub mode: String,
    pub ws_url: Option<String>,
    pub fps: u32,
    pub width: u32,
    pub height: u32,
    pub reason: Option<String>,
}

pub(crate) fn next_session_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    format!("mirror-{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

pub(crate) fn announce(app: &AppHandle, view: &MirrorSessionView) {
    let _ = app.emit("mirror-session", view);
}

struct Session {
    app: AppHandle,
    binaries_dir: PathBuf,
    options: MirrorOptions,
    viewport: (u32, u32),
    ws_url: String,
    hub: Arc<StreamHub>,
    view: watch::Sender<MirrorSessionView>,
    inputs: mpsc::UnboundedSender<ControlMessage>,
    stop: watch::Sender<bool>,
}

fn sessions() -> MutexGuard<'static, Vec<Arc<Session>>> {
    static SESSIONS: OnceLock<Mutex<Vec<Arc<Session>>>> = OnceLock::new();
    SESSIONS.get_or_init(Mutex::default).lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn find(matches: impl Fn(&MirrorSessionView) -> bool) -> Option<Arc<Session>> {
    sessions().iter().find(|session| matches(&session.view.borrow())).cloned()
}

pub(crate) fn stop_where(matches: impl Fn(&MirrorSessionView) -> bool) -> bool {
    let doomed: Vec<Arc<Session>> = {
        let mut sessions = sessions();
        let (doomed, kept) = sessions.drain(..).partition(|session| matches(&session.view.borrow()));
        *sessions = kept;
        doomed
    };
    for session in &doomed {
        session.close();
    }
    !doomed.is_empty()
}

pub(crate) fn set_presented(owner: &str, presented: bool) {
    for session in sessions().iter().filter(|session| session.view.borrow().owner == owner) {
        session.hub.set_presented(presented);
    }
}

pub(crate) fn press_key(serial: &str, key: &str) -> bool {
    let cmd = if key == "apps" { "recents" } else { key };
    find(|view| view.serial == serial && view.phase == MirrorPhase::Live)
        .is_some_and(|session| session.inputs.send(ControlMessage::Command { cmd: cmd.to_owned() }).is_ok())
}

pub(crate) fn type_text(serial: &str, text: &str) -> bool {
    find(|view| view.serial == serial && view.phase == MirrorPhase::Live)
        .is_some_and(|session| session.inputs.send(ControlMessage::Text { text: text.to_owned() }).is_ok())
}

pub(crate) fn views() -> Vec<MirrorSessionView> {
    sessions().iter().map(|session| session.view.borrow().clone()).collect()
}

pub(crate) fn records_h264(serial: &str) -> bool {
    find(|view| view.serial == serial && view.mode == "scrcpy-h264").is_some()
        || replay_buffer::has_footage(serial)
}

enum Link {
    Scrcpy(ScrcpyLink),
    Emulator(EmulatorLink),
}

impl Link {
    fn mode(&self) -> &'static str {
        match self {
            Self::Scrcpy(_) => "scrcpy-h264",
            Self::Emulator(_) => "emulator-grpc",
        }
    }

    fn size(&self) -> (u32, u32) {
        match self {
            Self::Scrcpy(link) => link.size(),
            Self::Emulator(link) => link.size(),
        }
    }
}

impl Session {
    fn update(&self, change: impl FnOnce(&mut MirrorSessionView)) {
        let changed = self.view.send_if_modified(|view| {
            let before = view.clone();
            change(view);
            *view != before
        });
        if changed {
            announce(&self.app, &self.view.borrow());
        }
    }

    fn close(&self) {
        self.stop.send_replace(true);
        self.update(|view| {
            view.phase = MirrorPhase::Stopped;
            view.fps = 0;
        });
    }

    fn receive(&self, text: &str) {
        let Ok(message) = serde_json::from_str::<ControlMessage>(text) else { return };
        if message == ControlMessage::Keyframe {
            self.hub.request_keyframe();
            return;
        }
        let live = self.view.borrow().phase == MirrorPhase::Live;
        if live && (self.options.control || !message.drives_the_phone()) {
            let _ = self.inputs.send(message);
        }
    }

    async fn open(&self, serial: &str) -> Result<Link, String> {
        let emulator = serial.starts_with("emulator-");
        if emulator {
            wait_for_boot(serial, BOOT_BUDGET_MS).await?;
        }
        let wake_screen = self.hub.is_presented();
        let opened =
            ScrcpyLink::open(&self.binaries_dir, serial, &self.options, self.viewport, wake_screen).await;
        match opened {
            Ok(link) => Ok(Link::Scrcpy(link)),
            Err(reason) if emulator => EmulatorLink::open(serial, &self.options, self.viewport)
                .await
                .map(Link::Emulator)
                .map_err(|e| format!("{reason} ({e})")),
            Err(reason) => Err(reason),
        }
    }

    fn go_live(&self, link: &Link) {
        self.hub.begin_link();
        self.hub.take_frame_count();
        let (width, height) = link.size();
        self.hub.set_geometry((width, height));
        self.update(|view| {
            view.phase = MirrorPhase::Live;
            view.mode = link.mode().to_owned();
            (view.width, view.height) = (width, height);
            view.reason = None;
        });
        let view = self.view.borrow();
        emit_log(
            &self.app,
            "info",
            format!("Espelhamento ativo em {} ({}, {width}x{height}).", view.serial, view.mode),
        );
    }

    async fn stream(
        &self,
        link: Link,
        serial: &str,
        inputs: &mut mpsc::UnboundedReceiver<ControlMessage>,
    ) -> String {
        let log = |line: &str| emit_log(&self.app, "info", format!("[{serial}] {line}"));
        let transfer = async {
            match link {
                Link::Scrcpy(link) => link.run(serial, &self.hub, inputs, &log).await,
                Link::Emulator(link) => link.run(serial, &self.hub, inputs).await,
            }
        };
        tokio::select! {
            reason = transfer => reason,
            () = self.report() => "a sessao foi encerrada".to_owned(),
        }
    }

    async fn report(&self) {
        let mut geometry = self.hub.geometry();
        let mut second = tokio::time::interval(Duration::from_secs(1));
        second.tick().await;
        loop {
            tokio::select! {
                changed = geometry.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    let (width, height) = *geometry.borrow_and_update();
                    self.update(|view| (view.width, view.height) = (width, height));
                }
                _ = second.tick() => {
                    let fps = self.hub.take_frame_count();
                    self.update(|view| view.fps = fps);
                }
            }
        }
    }

    fn info(&self) -> MirrorStreamInfo {
        let view = self.view.borrow();
        MirrorStreamInfo {
            session_id: view.id.clone(),
            ws_url: self.ws_url.clone(),
            mode: view.mode.clone(),
            width: view.width,
            height: view.height,
            note: None,
        }
    }

    async fn keep_alive(
        &self,
        mut inputs: mpsc::UnboundedReceiver<ControlMessage>,
        ready: oneshot::Sender<Result<MirrorStreamInfo, String>>,
    ) {
        let mut ready = Some(ready);
        let mut roster = connection::watch_roster();
        let mut failures = 0;
        loop {
            let (serial, identity) = {
                let view = self.view.borrow();
                (view.serial.clone(), view.identity.clone())
            };
            let reason = match Box::pin(self.open(&serial)).await {
                Ok(link) => {
                    while inputs.try_recv().is_ok() {}
                    self.go_live(&link);
                    if let Some(ready) = ready.take() {
                        let _ = ready.send(Ok(self.info()));
                    }
                    let started = Instant::now();
                    let reason = Box::pin(self.stream(link, &serial, &mut inputs)).await;
                    if started.elapsed() >= STABLE_LINK {
                        failures = 0;
                    }
                    reason
                }
                Err(reason) => {
                    if let Some(ready) = ready.take() {
                        let _ = ready.send(Err(reason));
                        return;
                    }
                    reason
                }
            };
            emit_log(&self.app, "warn", format!("Espelhamento de {serial} interrompido, retomando. {reason}"));
            self.update(|view| {
                view.phase = MirrorPhase::Reconnecting;
                view.fps = 0;
                view.reason = Some(reason);
            });
            let next = next_route(&mut roster, &identity, &serial, failures).await;
            failures += 1;
            replay_buffer::rename(&serial, &next);
            self.update(|view| view.serial = next);
        }
    }
}

pub(crate) async fn next_route(
    roster: &mut watch::Receiver<Roster>,
    identity: &str,
    serial: &str,
    failures: usize,
) -> String {
    let pause = RETRY[failures.min(RETRY.len() - 1)];
    let left = roster.wait_for(|roster| roster.route_to(identity, serial).as_deref() != Some(serial));
    if tokio::time::timeout(pause, left).await.is_err() {
        return serial.to_owned();
    }
    roster
        .wait_for(|roster| roster.route_to(identity, serial).is_some())
        .await
        .ok()
        .and_then(|roster| roster.route_to(identity, serial))
        .unwrap_or_else(|| serial.to_owned())
}

async fn wait_for_boot(serial: &str, budget_ms: u64) -> Result<(), String> {
    let booted = "until [ \"$(getprop sys.boot_completed)\" = 1 ]; do sleep 0.3; done";
    adb_client::exec_shell_async(serial, booted, budget_ms)
        .await
        .map(|_| ())
        .map_err(|_| "O emulador ainda esta iniciando. Tente de novo em alguns segundos.".to_owned())
}

#[tauri::command]
pub(crate) async fn emulator_ready(serial: String) -> Result<(), String> {
    wait_for_boot(serial.trim(), FIRST_BOOT_BUDGET_MS).await
}

#[tauri::command]
pub(crate) fn mirror_sessions(state: tauri::State<'_, AppState>) -> Vec<MirrorSessionView> {
    let mut views = views();
    views.extend(native_mirror::view(&state));
    views
}

#[tauri::command]
pub(crate) async fn start_canvas_mirror(
    window: WebviewWindow,
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    serial: String,
    options: MirrorOptions,
    max_width: Option<u32>,
    max_height: Option<u32>,
) -> Result<MirrorStreamInfo, String> {
    let serial = serial.trim().to_owned();
    if serial.is_empty() {
        return Err("Selecione um dispositivo para iniciar o espelhamento.".to_owned());
    }
    let identity = connection::identity_of(&serial).await;
    stop_where(|view| view.identity == identity);
    native_mirror::stop_where(&app, |view| view.identity == identity);

    let launch = Launch {
        owner: window.label().to_owned(),
        binaries_dir: state.binaries_dir.clone(),
        viewport: (max_width.unwrap_or(0), max_height.unwrap_or(0)),
        app,
        serial,
        identity,
        options,
    };
    stream_runtime::spawn(Box::pin(launch.run()))
        .await
        .map_err(|e| format!("o espelhamento foi interrompido: {e}"))?
}

struct Launch {
    app: AppHandle,
    owner: String,
    serial: String,
    identity: String,
    binaries_dir: PathBuf,
    options: MirrorOptions,
    viewport: (u32, u32),
}

impl Launch {
    async fn run(self) -> Result<MirrorStreamInfo, String> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| format!("nao foi possivel abrir o canal local do espelho: {e}"))?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let token = stream_hub::access_token()?;
        let (inputs, received) = mpsc::unbounded_channel();
        let (stop, stopped) = watch::channel(false);
        let ws_url = format!("ws://127.0.0.1:{port}/{token}");
        let view = MirrorSessionView {
            id: next_session_id(),
            owner: self.owner,
            serial: self.serial,
            identity: self.identity,
            phase: MirrorPhase::Starting,
            mode: String::new(),
            ws_url: Some(ws_url.clone()),
            fps: 0,
            width: 0,
            height: 0,
            reason: None,
        };
        let session = Arc::new(Session {
            app: self.app,
            binaries_dir: self.binaries_dir,
            options: self.options,
            viewport: self.viewport,
            ws_url,
            hub: StreamHub::new(),
            view: watch::channel(view.clone()).0,
            inputs,
            stop,
        });
        sessions().push(Arc::clone(&session));
        announce(&session.app, &view);

        let receiver = Arc::downgrade(&session);
        let receive = move |text: &str| {
            if let Some(session) = receiver.upgrade() {
                session.receive(text);
            }
        };
        stream_hub::serve(Arc::clone(&session.hub), listener, token, Arc::new(receive), stopped.clone());

        let (ready, opened) = oneshot::channel();
        stream_runtime::spawn(supervise(session, received, ready, stopped));
        opened.await.unwrap_or_else(|_| Err("O espelhamento foi cancelado.".to_owned()))
    }
}

async fn supervise(
    session: Arc<Session>,
    inputs: mpsc::UnboundedReceiver<ControlMessage>,
    ready: oneshot::Sender<Result<MirrorStreamInfo, String>>,
    mut stopped: watch::Receiver<bool>,
) {
    let _ended = Ended(Arc::clone(&session));
    tokio::select! {
        _ = stopped.wait_for(|stop| *stop) => {}
        () = session.keep_alive(inputs, ready) => {}
    }
}

struct Ended(Arc<Session>);

impl Drop for Ended {
    fn drop(&mut self) {
        let id = self.0.view.borrow().id.clone();
        stop_where(|view| view.id == id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Device;

    fn roster(devices: &[(&str, &str)]) -> Roster {
        Roster {
            tracking: true,
            devices: devices
                .iter()
                .map(|(serial, state)| Device {
                    serial: (*serial).to_owned(),
                    state: (*state).to_owned(),
                    model: "Phone".to_owned(),
                    transport: adb_client::transport_of(serial).to_owned(),
                    identity: Some("R3C".to_owned()),
                    owner: None,
                })
                .collect(),
        }
    }

    async fn route(sender: &watch::Sender<Roster>, serial: &str, failures: usize) -> String {
        next_route(&mut sender.subscribe(), "R3C", serial, failures).await
    }

    #[tokio::test(start_paused = true)]
    async fn an_unplugged_phone_is_waited_for_and_resumed_on_the_same_cable() {
        let sender = watch::channel(roster(&[("R3C", "device")])).0;
        let started = tokio::time::Instant::now();
        let replug = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            sender.send_replace(roster(&[]));
            tokio::time::sleep(Duration::from_secs(3600)).await;
            sender.send_replace(roster(&[("R3C", "unauthorized")]));
            sender.send_replace(roster(&[("R3C", "device")]));
        };
        let (serial, ()) = tokio::join!(route(&sender, "R3C", 0), replug);
        assert_eq!(serial, "R3C");
        assert!(started.elapsed() >= Duration::from_secs(3600));
    }

    #[tokio::test(start_paused = true)]
    async fn a_phone_that_comes_back_on_another_port_is_followed() {
        let sender = watch::channel(roster(&[])).0;
        let returned = async {
            tokio::time::sleep(Duration::from_secs(20)).await;
            sender.send_replace(roster(&[("192.168.0.9:45001", "device")]));
        };
        let (serial, ()) = tokio::join!(route(&sender, "192.168.0.9:41234", 0), returned);
        assert_eq!(serial, "192.168.0.9:45001");
    }

    #[tokio::test(start_paused = true)]
    async fn losing_the_cable_moves_the_session_to_wifi_without_waiting() {
        let sender = watch::channel(roster(&[("192.168.0.9:41234", "device")])).0;
        let started = tokio::time::Instant::now();
        assert_eq!(route(&sender, "R3C", 0).await, "192.168.0.9:41234");
        assert!(started.elapsed() < Duration::from_millis(100));
    }

    #[tokio::test(start_paused = true)]
    async fn a_link_that_keeps_failing_on_a_connected_phone_is_retried_with_pauses() {
        let sender = watch::channel(roster(&[("R3C", "device")])).0;
        let mut pauses = Vec::new();
        for failures in 0..8 {
            let started = tokio::time::Instant::now();
            assert_eq!(route(&sender, "R3C", failures).await, "R3C");
            pauses.push(started.elapsed());
        }
        assert!(pauses.windows(2).all(|pair| pair[0] <= pair[1]));
        assert!(pauses[0] < Duration::from_millis(500));
        assert!(*pauses.last().unwrap() <= Duration::from_secs(11));
    }
}
