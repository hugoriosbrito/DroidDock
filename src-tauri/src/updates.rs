use crate::{emit_log, AppState};
use reqwest::{Client, Response};
use ring::digest::{Context, SHA256};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::AsyncWriteExt;

const LATEST: &str = "https://api.github.com/repos/hugoriosbrito/DroidDock/releases/latest";
const RELEASES: &str = "https://github.com/hugoriosbrito/DroidDock/releases";
const SECONDS_BETWEEN_CHECKS: u64 = 6 * 60 * 60;

#[derive(Debug, Deserialize)]
struct Published {
    tag_name: String,
    assets: Vec<Asset>,
}

#[derive(Debug, Deserialize)]
struct Asset {
    name: String,
    size: u64,
    digest: Option<String>,
    browser_download_url: String,
}

#[derive(Debug, Clone, PartialEq)]
struct Release {
    version: Version,
    installer: String,
    size: u64,
    sha256: String,
}

fn installer_name(version: &Version) -> String {
    format!("DroidDock_{version}_x64-setup.exe")
}

fn newer_release(published: Published, current: &Version) -> Result<Option<Release>, String> {
    let tag = &published.tag_name;
    let version = Version::parse(tag.trim_start_matches('v')).map_err(|_| format!("A versão {tag} não foi reconhecida"))?;
    if version <= *current {
        return Ok(None);
    }
    let name = installer_name(&version);
    let folder = format!("{RELEASES}/download/v{version}/");
    published
        .assets
        .into_iter()
        .find(|asset| asset.name == name && asset.browser_download_url.starts_with(&folder))
        .and_then(|asset| {
            let sha256 = asset.digest?.strip_prefix("sha256:")?.to_ascii_lowercase();
            Some(Release { version: version.clone(), installer: asset.browser_download_url, size: asset.size, sha256 })
        })
        .map(Some)
        .ok_or_else(|| format!("A versão {version} saiu sem um instalador que possa ser conferido"))
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
enum Activity {
    #[default]
    Resting,
    Checking,
    Downloading,
    Installing,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
enum Phase {
    Unknown,
    Checking,
    Current,
    Available,
    Downloading,
    Installing,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
enum Step {
    Check,
    Install,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct Failure {
    step: Step,
    reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct UpdateView {
    current: String,
    phase: Phase,
    version: Option<String>,
    size: u64,
    received: u64,
    checked_at: Option<u64>,
    failure: Option<Failure>,
}

#[derive(Default)]
struct Progress {
    activity: Activity,
    release: Option<Release>,
    received: u64,
    checked_at: Option<u64>,
    failure: Option<Failure>,
}

impl Progress {
    fn begin_check(&mut self, asked: bool, now: u64) -> bool {
        let recent = self.checked_at.is_some_and(|at| now.saturating_sub(at) < SECONDS_BETWEEN_CHECKS);
        if self.activity != Activity::Resting || (recent && !asked) {
            return false;
        }
        self.activity = Activity::Checking;
        true
    }

    fn finish_check(&mut self, outcome: Result<Option<Release>, String>, now: u64) {
        if self.activity != Activity::Checking {
            return;
        }
        self.activity = Activity::Resting;
        self.failure = match outcome {
            Ok(release) => {
                self.release = release;
                self.checked_at = Some(now);
                None
            }
            Err(reason) => Some(Failure { step: Step::Check, reason }),
        };
    }

    fn begin_download(&mut self) -> Option<Release> {
        if !matches!(self.activity, Activity::Resting | Activity::Checking) {
            return None;
        }
        let release = self.release.clone()?;
        self.activity = Activity::Downloading;
        self.received = 0;
        self.failure = None;
        Some(release)
    }

    fn received(&mut self, received: u64) -> bool {
        let size = self.release.as_ref().map_or(0, |release| release.size).max(1);
        let moved = received * 100 / size != self.received * 100 / size;
        self.received = received;
        moved
    }

    fn installing(&mut self) {
        self.activity = Activity::Installing;
    }

    fn install_failed(&mut self, reason: String) {
        self.activity = Activity::Resting;
        self.failure = Some(Failure { step: Step::Install, reason });
    }

    fn phase(&self) -> Phase {
        match self.activity {
            Activity::Downloading => Phase::Downloading,
            Activity::Installing => Phase::Installing,
            _ if self.release.is_some() => Phase::Available,
            Activity::Checking => Phase::Checking,
            Activity::Resting if self.checked_at.is_some() => Phase::Current,
            Activity::Resting => Phase::Unknown,
        }
    }

    fn view(&self, current: &Version) -> UpdateView {
        UpdateView {
            current: current.to_string(),
            phase: self.phase(),
            version: self.release.as_ref().map(|release| release.version.to_string()),
            size: self.release.as_ref().map_or(0, |release| release.size),
            received: self.received,
            checked_at: self.checked_at,
            failure: self.failure.clone(),
        }
    }
}

#[derive(Default)]
pub(crate) struct Updates(Mutex<Progress>);

impl Updates {
    fn lock(&self) -> MutexGuard<'_, Progress> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn change<T>(app: &AppHandle, apply: impl FnOnce(&mut Progress) -> T) -> T {
    let updates = app.state::<Updates>();
    let mut progress = updates.lock();
    let outcome = apply(&mut progress);
    let _ = app.emit("update-changed", progress.view(&app.package_info().version));
    outcome
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

fn explain(error: reqwest::Error) -> String {
    match error.status() {
        Some(status) => format!("O GitHub respondeu {status}"),
        None if error.is_decode() => "A resposta do GitHub não foi reconhecida".to_owned(),
        None => "Não houve resposta do GitHub, confira a internet".to_owned(),
    }
}

fn client() -> Result<Client, String> {
    Client::builder()
        .user_agent("DroidDock")
        .https_only(true)
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(30))
        .build()
        .map_err(explain)
}

async fn get(client: &Client, url: &str) -> Result<Response, String> {
    client.get(url).send().await.and_then(Response::error_for_status).map_err(explain)
}

async fn latest_release(current: &Version) -> Result<Option<Release>, String> {
    let published = get(&client()?, LATEST).await?.json::<Published>().await.map_err(explain)?;
    newer_release(published, current)
}

async fn receive(
    client: &Client,
    release: &Release,
    target: &Path,
    mut on_progress: impl FnMut(u64),
) -> Result<(), String> {
    let mut response = get(client, &release.installer).await?;
    let unsaved = |error: std::io::Error| format!("O instalador não pôde ser salvo ({error})");
    let mut file = tokio::fs::File::create(target).await.map_err(unsaved)?;
    let mut hash = Context::new(&SHA256);
    let mut received = 0;
    while let Some(chunk) = response.chunk().await.map_err(explain)? {
        received += chunk.len() as u64;
        if received > release.size {
            return Err("O instalador baixado é maior do que o publicado".to_owned());
        }
        hash.update(&chunk);
        file.write_all(&chunk).await.map_err(unsaved)?;
        on_progress(received);
    }
    file.sync_all().await.map_err(unsaved)?;
    drop(file.into_std().await);
    let sha256: String = hash.finish().as_ref().iter().map(|byte| format!("{byte:02x}")).collect();
    if sha256 != release.sha256 {
        return Err("O instalador baixado não confere com o publicado".to_owned());
    }
    Ok(())
}

async fn download(
    client: &Client,
    release: &Release,
    folder: &Path,
    on_progress: impl FnMut(u64),
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(folder).map_err(|error| format!("A pasta de atualizações não abriu ({error})"))?;
    let target = folder.join(installer_name(&release.version));
    match receive(client, release, &target, on_progress).await {
        Ok(()) => Ok(target),
        Err(reason) => {
            let _ = std::fs::remove_file(&target);
            Err(reason)
        }
    }
}

fn folder(app: &AppHandle) -> Result<PathBuf, String> {
    app.path().app_cache_dir().map(|cache| cache.join("updates")).map_err(|error| error.to_string())
}

fn recording(app: &AppHandle) -> bool {
    app.state::<AppState>().record.lock().is_ok_and(|record| record.is_some())
}

fn launch(app: &AppHandle, installer: &Path) -> Result<(), String> {
    if recording(app) {
        return Err("Há uma gravação em andamento".to_owned());
    }
    change(app, Progress::installing);
    crate::end_work(app);
    Command::new(installer)
        .args(["/P", "/R", "/UPDATE"])
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("O instalador não abriu ({error})"))
}

pub(crate) fn start(app: &AppHandle) {
    app.manage(Updates::default());
    if let Ok(folder) = folder(app) {
        let _ = std::fs::remove_dir_all(folder);
    }
}

#[tauri::command]
pub(crate) async fn check_for_updates(app: AppHandle, asked: bool) {
    if !change(&app, |progress| progress.begin_check(asked, now())) {
        return;
    }
    let outcome = latest_release(&app.package_info().version).await;
    if let Err(reason) = &outcome {
        emit_log(&app, "warn", format!("Atualizacoes nao verificadas. {reason}"));
    }
    change(&app, |progress| progress.finish_check(outcome, now()));
}

#[tauri::command]
pub(crate) async fn install_update(app: AppHandle) {
    let Some(release) = change(&app, Progress::begin_download) else { return };
    emit_log(&app, "info", format!("Baixando o DroidDock {}", release.version));
    let prepared = async {
        let on_progress = |received| {
            let moved = app.state::<Updates>().lock().received(received);
            if moved {
                change(&app, |_| ());
            }
        };
        let installer = download(&client()?, &release, &folder(&app)?, on_progress).await?;
        launch(&app, &installer)
    };
    match prepared.await {
        Ok(()) => crate::quit_app(&app),
        Err(reason) => {
            emit_log(&app, "error", format!("Atualizacao nao instalada. {reason}"));
            change(&app, |progress| progress.install_failed(reason));
        }
    }
}

#[tauri::command]
pub(crate) fn open_release_page(app: AppHandle) -> Result<(), String> {
    let page = match &app.state::<Updates>().lock().release {
        Some(release) => format!("{RELEASES}/tag/v{}", release.version),
        None => RELEASES.to_owned(),
    };
    Command::new("explorer").arg(page).spawn().map(|_| ()).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;

    const INSTALLER: &[u8] = b"installer bytes";

    fn version(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    fn published(tag: &str, digest: Option<&str>) -> Published {
        let number = tag.trim_start_matches('v');
        serde_json::from_value(serde_json::json!({
            "tag_name": tag,
            "html_url": "ignored",
            "assets": [
                { "name": "SHA256SUMS.txt", "size": 96, "digest": "sha256:00",
                  "browser_download_url": format!("{RELEASES}/download/{tag}/SHA256SUMS.txt") },
                { "name": format!("DroidDock_{number}_x64-setup.exe"), "size": 13, "digest": digest,
                  "browser_download_url": format!("{RELEASES}/download/{tag}/DroidDock_{number}_x64-setup.exe") }
            ]
        }))
        .unwrap()
    }

    fn release(number: &str) -> Release {
        newer_release(published(&format!("v{number}"), Some("sha256:AB")), &version("0.0.1")).unwrap().unwrap()
    }

    #[test]
    fn only_a_higher_version_is_an_update() {
        let current = version("0.9.0");
        for tag in ["v0.8.9", "v0.9.0"] {
            assert_eq!(newer_release(published(tag, Some("sha256:ab")), &current), Ok(None), "{tag}");
        }
        let found = newer_release(published("v0.10.0", Some("sha256:AB")), &current).unwrap().unwrap();
        assert_eq!(found.version, version("0.10.0"));
        assert_eq!(found.sha256, "ab");
        assert!(found.installer.ends_with("/v0.10.0/DroidDock_0.10.0_x64-setup.exe"));
    }

    #[test]
    fn an_installer_that_cannot_be_verified_is_never_offered() {
        let current = version("0.1.0");
        assert!(newer_release(published("v0.2.0", None), &current).is_err());
        assert!(newer_release(published("v0.2.0", Some("md5:ab")), &current).is_err());
        assert!(newer_release(published("nightly", Some("sha256:ab")), &current).is_err());
        let mut elsewhere = published("v0.2.0", Some("sha256:ab"));
        elsewhere.assets[1].browser_download_url = "https://example.com/DroidDock_0.2.0_x64-setup.exe".to_owned();
        assert!(newer_release(elsewhere, &current).is_err());
    }

    #[test]
    fn coming_back_to_the_window_does_not_ask_github_every_time() {
        let mut progress = Progress::default();
        assert!(progress.begin_check(false, 1000));
        assert!(!progress.begin_check(true, 1000));
        progress.finish_check(Ok(None), 1000);
        assert_eq!(progress.phase(), Phase::Current);
        assert!(!progress.begin_check(false, 1000 + SECONDS_BETWEEN_CHECKS - 1));
        assert!(progress.begin_check(false, 1000 + SECONDS_BETWEEN_CHECKS));
        progress.finish_check(Ok(None), 1000 + SECONDS_BETWEEN_CHECKS);
        assert!(progress.begin_check(true, 1001 + SECONDS_BETWEEN_CHECKS));
    }

    #[test]
    fn a_known_update_stays_on_screen_through_later_checks() {
        let mut progress = Progress::default();
        progress.begin_check(false, 1);
        progress.finish_check(Ok(Some(release("0.2.0"))), 1);
        assert_eq!(progress.phase(), Phase::Available);
        assert!(progress.begin_check(true, 2));
        assert_eq!(progress.phase(), Phase::Available);
        progress.finish_check(Err("offline".to_owned()), 2);
        assert_eq!(progress.phase(), Phase::Available);
        assert_eq!(progress.view(&version("0.1.0")).failure.unwrap().step, Step::Check);
    }

    #[test]
    fn a_download_is_not_disturbed_by_a_check_or_a_second_click() {
        let mut progress = Progress::default();
        assert_eq!(progress.begin_download(), None);
        progress.begin_check(false, 1);
        progress.finish_check(Ok(Some(release("0.2.0"))), 1);
        progress.begin_check(true, 2);
        assert!(progress.begin_download().is_some());
        assert_eq!(progress.begin_download(), None);
        progress.finish_check(Ok(None), 2);
        assert_eq!(progress.phase(), Phase::Downloading);
        assert!(!progress.begin_check(true, 3));
        progress.install_failed("disk full".to_owned());
        assert_eq!(progress.phase(), Phase::Available);
        assert!(progress.begin_download().is_some());
        assert_eq!(progress.view(&version("0.1.0")).failure, None);
    }

    #[test]
    fn progress_is_announced_once_per_percent() {
        let mut progress = Progress { release: Some(Release { size: 10_000, ..release("0.2.0") }), ..Progress::default() };
        let announced = (1..=10_000).filter(|received| progress.received(*received)).count();
        assert_eq!(announced, 100);
    }

    async fn serve(body: &'static [u8]) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0; 1024];
            let _ = socket.read(&mut request).await.unwrap();
            let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len());
            socket.write_all(head.as_bytes()).await.unwrap();
            socket.write_all(body).await.unwrap();
        });
        format!("http://{address}/setup.exe")
    }

    async fn fetch(body: &'static [u8], size: usize, label: &str) -> (Result<PathBuf, String>, PathBuf) {
        let digest = ring::digest::digest(&SHA256, INSTALLER);
        let offered = Release {
            version: version("0.2.0"),
            installer: serve(body).await,
            size: size as u64,
            sha256: digest.as_ref().iter().map(|byte| format!("{byte:02x}")).collect(),
        };
        let folder = std::env::temp_dir().join(format!("droiddock-update-{}-{label}", std::process::id()));
        let client = Client::builder().no_proxy().build().unwrap();
        (download(&client, &offered, &folder, |_| ()).await, folder)
    }

    #[tokio::test]
    async fn a_verified_installer_is_kept_and_ready_to_open() {
        let (outcome, folder) = fetch(INSTALLER, INSTALLER.len(), "good").await;
        let installer = outcome.unwrap();
        assert_eq!(std::fs::read(&installer).unwrap(), INSTALLER);
        assert_eq!(installer.file_name().unwrap(), "DroidDock_0.2.0_x64-setup.exe");
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[tokio::test]
    async fn a_changed_or_oversized_installer_is_thrown_away() {
        for (body, label) in [(b"installer bytez".as_slice(), "changed"), (b"installer bytes and more".as_slice(), "larger")] {
            let (outcome, folder) = fetch(body, INSTALLER.len(), label).await;
            assert!(outcome.is_err(), "{label}");
            assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0, "{label}");
            std::fs::remove_dir_all(folder).unwrap();
        }
    }

    #[tokio::test]
    #[ignore = "downloads the published installer from GitHub, run it alone with --ignored"]
    async fn the_published_installer_downloads_and_matches_its_checksum() {
        let offered = latest_release(&version("0.0.1")).await.unwrap().unwrap();
        let folder = std::env::temp_dir().join(format!("droiddock-update-{}-published", std::process::id()));
        let mut last = 0;
        let installer = download(&client().unwrap(), &offered, &folder, |received| last = received).await.unwrap();
        assert_eq!(last, offered.size);
        assert_eq!(std::fs::metadata(&installer).unwrap().len(), offered.size);
        std::fs::remove_dir_all(folder).unwrap();
    }
}
