//! Extra device tooling behind the Emu-style tabs: packages, intents, files,
//! snapshots, performance, accessibility dumps and the system-image catalog.
//!
//! Every command here is a thin, honest wrapper over `adb`/`sdkmanager`: when
//! the device cannot do something the error text says so instead of inventing
//! a result.

use base64::Engine as _;
use chrono::Local;
use crate::{run_adb_with_timeout, run_sdk_tool, sdk_root, sdk_tool, AppState};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fs;
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Deadline for commands that answer immediately.
const SHORT: Duration = Duration::from_secs(12);
/// Deadline for transfers, installs and screen records.
const LONG: Duration = Duration::from_secs(320);
/// Saving or loading a snapshot pushes a whole RAM image through the emulator
/// console: measured at ~27 s on this machine, well beyond the 12 s the other
/// console commands live with.
const SNAPSHOT: Duration = Duration::from_secs(180);
/// `logcat -d` answers in well under a second on a healthy device, but on a
/// device that vanished mid-call it used to hold the whole bundle for the 320 s
/// transfer deadline.
pub(crate) const LOGCAT: Duration = Duration::from_secs(45);
/// An mp4 that lost its `moov` trailer weighs a few kB; anything below this is a
/// recording that never finished and must not be shipped as a video.
pub(crate) const MIN_VIDEO_BYTES: u64 = 16 * 1024;
/// `sdkmanager --list` pulls the remote repository index. 75 s is already
/// generous for it, and the call runs off the main thread so a slow network
/// can no longer freeze the window.
const SDK_LIST_TIMEOUT: Duration = Duration::from_secs(75);

// ---------------------------------------------------------------------------
// Process / path helpers
// ---------------------------------------------------------------------------

fn no_window(cmd: &mut Command) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        let _ = cmd.creation_flags(0x0800_0000);
    }
}

/// `adb -s <serial> shell <command>` over native ADB smart-socket (`127.0.0.1:5037`).
pub(crate) fn sh(_state: &AppState, serial: &str, command: &str) -> Result<String, String> {
    crate::adb_client::exec_shell(serial, command, 30_000)
}

/// Same, with a caller-chosen deadline for console commands that flush state to
/// disk (snapshot save/load) and take tens of seconds on a real emulator.
pub(crate) fn emu_within(state: &AppState, serial: &str, command: &str, timeout: Duration) -> Result<String, String> {
    let mut args: Vec<String> = vec!["-s".to_owned(), serial.to_owned(), "emu".to_owned()];
    args.extend(command.split_whitespace().map(|s| s.to_owned()));
    let borrowed: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    run_adb_with_timeout(state, &borrowed, timeout)
}

/// Single-quotes a device path for the on-device shell.
pub(crate) fn sq(path: &str) -> String {
    format!("'{}'", path.replace('\'', "'\\''"))
}

pub(crate) fn export_dir() -> Result<PathBuf, String> {
    let base = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("Documents").join("DroidDock");
    fs::create_dir_all(&dir).map_err(|e| format!("Nao foi possivel criar {}: {e}", dir.display()))?;
    Ok(dir)
}

pub(crate) fn sanitize(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' { c } else { '-' })
        .collect();
    let trimmed = cleaned.trim_matches('.').trim_matches('-').to_owned();
    if trimmed.is_empty() { "droiddock".to_owned() } else { trimmed }
}

fn now_nanos() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)
}

fn stamp() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    format!("{secs}")
}

// ---------------------------------------------------------------------------
// Small parsers
// ---------------------------------------------------------------------------

/// First `key=value` (or `key: value`) hit anywhere in a dumpsys blob.
pub(crate) fn first_value(text: &str, keys: &[&str]) -> String {
    for line in text.lines() {
        let trimmed = line.trim();
        for key in keys {
            if let Some(rest) = trimmed.strip_prefix(key) {
                let value = rest.trim_start_matches(['=', ':']).trim();
                if !value.is_empty() {
                    return value.to_owned();
                }
            }
        }
    }
    String::new()
}

fn token_after(text: &str, needle: &str) -> String {
    text.split(needle)
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap_or("")
        .trim_end_matches([',', ')'])
        .to_owned()
}

fn section<'a>(text: &'a str, start: &str, end: &str) -> &'a str {
    let Some(from) = text.find(start) else { return "" };
    let tail = &text[from..];
    match tail.find(end) {
        Some(to) if to > 0 => &tail[..to],
        _ => tail,
    }
}

// ---------------------------------------------------------------------------
// SHA-256 (hardware-accelerated via `ring::digest`, including 64 KB streaming)
// ---------------------------------------------------------------------------

fn digest_to_hex(digest: ring::digest::Digest) -> String {
    let mut out = String::with_capacity(64);
    for byte in digest.as_ref() {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

pub(crate) fn sha256_hex(data: &[u8]) -> String {
    digest_to_hex(ring::digest::digest(&ring::digest::SHA256, data))
}

pub(crate) fn sha256_file_hex(path: &Path) -> Result<String, String> {
    let mut file = fs::File::open(path)
        .map_err(|e| format!("Nao foi possivel abrir {} para SHA-256: {e}", path.display()))?;
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("Falha ao ler {} para SHA-256: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n]);
    }
    Ok(digest_to_hex(ctx.finish()))
}

// ---------------------------------------------------------------------------
// CRC-32 + STORED zip writer (bug bundles, no extra dependency)
// ---------------------------------------------------------------------------

fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (i, slot) in table.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
        }
        *slot = c;
    }
    let mut crc = 0xffff_ffffu32;
    for byte in data {
        crc = table[((crc ^ *byte as u32) & 0xff) as usize] ^ (crc >> 8);
    }
    crc ^ 0xffff_ffff
}

pub(crate) struct ZipBuilder {
    out: Vec<u8>,
    central: Vec<u8>,
    count: u16,
    names: Vec<String>,
}

impl ZipBuilder {
    pub(crate) fn new() -> Self {
        Self { out: Vec::new(), central: Vec::new(), count: 0, names: Vec::new() }
    }

    pub(crate) fn add(&mut self, name: &str, data: &[u8]) {
        let offset = self.out.len() as u32;
        let crc = crc32(data);
        let size = data.len() as u32;
        let name_bytes = name.as_bytes();
        self.out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        self.out.extend_from_slice(&20u16.to_le_bytes());
        self.out.extend_from_slice(&0u16.to_le_bytes());
        self.out.extend_from_slice(&0u16.to_le_bytes());
        self.out.extend_from_slice(&0u16.to_le_bytes());
        self.out.extend_from_slice(&0u16.to_le_bytes());
        self.out.extend_from_slice(&crc.to_le_bytes());
        self.out.extend_from_slice(&size.to_le_bytes());
        self.out.extend_from_slice(&size.to_le_bytes());
        self.out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        self.out.extend_from_slice(&0u16.to_le_bytes());
        self.out.extend_from_slice(name_bytes);
        self.out.extend_from_slice(data);

        self.central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        self.central.extend_from_slice(&20u16.to_le_bytes());
        self.central.extend_from_slice(&20u16.to_le_bytes());
        self.central.extend_from_slice(&0u16.to_le_bytes());
        self.central.extend_from_slice(&0u16.to_le_bytes());
        self.central.extend_from_slice(&0u16.to_le_bytes());
        self.central.extend_from_slice(&0u16.to_le_bytes());
        self.central.extend_from_slice(&crc.to_le_bytes());
        self.central.extend_from_slice(&size.to_le_bytes());
        self.central.extend_from_slice(&size.to_le_bytes());
        self.central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        self.central.extend_from_slice(&0u16.to_le_bytes());
        self.central.extend_from_slice(&0u16.to_le_bytes());
        self.central.extend_from_slice(&0u16.to_le_bytes());
        self.central.extend_from_slice(&0u16.to_le_bytes());
        self.central.extend_from_slice(&0u32.to_le_bytes());
        self.central.extend_from_slice(&offset.to_le_bytes());
        self.central.extend_from_slice(name_bytes);

        self.count += 1;
        self.names.push(name.to_owned());
    }

    pub(crate) fn finish(mut self) -> (Vec<u8>, Vec<String>) {
        let central_offset = self.out.len() as u32;
        let central_size = self.central.len() as u32;
        self.out.extend_from_slice(&self.central);
        self.out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        self.out.extend_from_slice(&0u16.to_le_bytes());
        self.out.extend_from_slice(&0u16.to_le_bytes());
        self.out.extend_from_slice(&self.count.to_le_bytes());
        self.out.extend_from_slice(&self.count.to_le_bytes());
        self.out.extend_from_slice(&central_size.to_le_bytes());
        self.out.extend_from_slice(&central_offset.to_le_bytes());
        self.out.extend_from_slice(&0u16.to_le_bytes());
        (self.out, self.names)
    }
}

// ---------------------------------------------------------------------------
// Shared mutable state for the background system-image install
// ---------------------------------------------------------------------------

#[derive(Default)]
pub(crate) struct InstallJob {
    pub(crate) running: bool,
    pub(crate) image: String,
    pub(crate) progress: u32,
    pub(crate) last_line: String,
    pub(crate) finished: bool,
    pub(crate) ok: bool,
    pub(crate) log: Vec<String>,
}

pub(crate) static CATALOG_JOB: Mutex<Option<InstallJob>> = Mutex::new(None);

fn job_update<F: FnOnce(&mut InstallJob)>(f: F) {
    if let Ok(mut guard) = CATALOG_JOB.lock() {
        let job = guard.get_or_insert_with(InstallJob::default);
        f(job);
    }
}

pub(crate) fn job_snapshot() -> Value {
    let guard = CATALOG_JOB.lock().ok();
    let job = guard.as_ref().and_then(|g| g.as_ref());
    match job {
        Some(job) => json!({
            "running": job.running,
            "image": job.image,
            "progress": job.progress,
            "lastLine": job.last_line,
            "finished": job.finished,
            "ok": job.ok,
            "log": job.log.iter().rev().take(120).collect::<Vec<_>>().iter().rev().cloned().collect::<Vec<_>>(),
        }),
        None => json!({
            "running": false, "image": "", "progress": 0, "lastLine": "",
            "finished": false, "ok": false, "log": [],
        }),
    }
}
// ---------------------------------------------------------------------------
// Packages (Apps tab)
// ---------------------------------------------------------------------------

/// `pm list packages -f` prints `package:<apk>=<package>`, and Android 11+ nests
/// `==` inside the APK path, so the package name is the token after the LAST `=`.
fn parse_package_line(line: &str) -> Option<(&str, &str)> {
    let rest = line.trim().strip_prefix("package:")?;
    let (path, package) = rest.rsplit_once('=')?;
    Some((path, package))
}

#[tauri::command(async)]
pub(crate) fn pkg_list(serial: String, state: tauri::State<'_, AppState>) -> Result<Vec<Value>, String> {
    let combined = sh(
        &state,
        &serial,
        "pm list packages -s; echo ___DD_PKG_SEP___; (pm list packages -f --show-versioncode 2>/dev/null || pm list packages -f)",
    )?;
    let (system_raw, listed) = combined
        .split_once("___DD_PKG_SEP___")
        .unwrap_or(("", combined.as_str()));
    let system: HashSet<String> = system_raw
        .lines()
        .filter_map(|line| line.trim().strip_prefix("package:"))
        .map(|name| name.trim().to_owned())
        .collect();
    let mut out: Vec<Value> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for line in listed.lines() {
        let Some((path, tail)) = parse_package_line(line) else { continue };
        let mut parts = tail.split_whitespace();
        let package = parts.next().unwrap_or("").trim().to_owned();
        if package.is_empty() || !seen.insert(package.clone()) {
            continue;
        }
        let version_code = parts
            .next()
            .and_then(|token| token.strip_prefix("versionCode:"))
            .unwrap_or("")
            .to_owned();
        let is_system = system.contains(&package);
        out.push(json!({
            "package": package,
            "label": package,
            "path": path,
            "versionCode": version_code,
            "system": is_system,
        }));
    }
    out.sort_by(|a, b| {
        a["package"].as_str().unwrap_or("").cmp(b["package"].as_str().unwrap_or(""))
    });
    if out.is_empty() {
        return Err("O adb nao retornou nenhum pacote. Confirme se o dispositivo esta desbloqueado.".to_owned());
    }
    Ok(out)
}

fn collect_tokens(text: &str, needle: &str, extra: &[String]) -> Vec<String> {
    let mut seen: HashSet<String> = extra.iter().cloned().collect();
    let mut out: Vec<String> = extra.to_vec();
    for line in text.lines() {
        for token in line.split_whitespace() {
            if token.contains(needle) {
                let cleaned = token.trim_end_matches([',', ')', ';', ':', '}']).to_owned();
                if !cleaned.is_empty() && seen.insert(cleaned.clone()) {
                    out.push(cleaned);
                }
            }
        }
    }
    out
}

#[tauri::command(async)]
pub(crate) fn pkg_detail(serial: String, package: String, state: tauri::State<'_, AppState>) -> Result<Value, String> {
    if !package.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_') {
        return Err(format!("Nome de pacote invalido: {package}"));
    }
    let raw = sh(&state, &serial, &format!("dumpsys package {package}"))?;
    if raw.trim().is_empty() {
        return Err(format!("O dispositivo nao retornou dados para {package}."));
    }
    if !raw.contains(package.as_str()) {
        return Err(format!("O pacote {package} nao esta instalado no dispositivo."));
    }
    let version_name = first_value(&raw, &["versionName"]);
    let version_line = first_value(&raw, &["versionCode"]);
    let version_code = version_line.split_whitespace().next().unwrap_or("").to_owned();
    let min_sdk = token_after(&version_line, "minSdk=");
    let target_sdk = token_after(&version_line, "targetSdk=");
    let first_install = first_value(&raw, &["firstInstallTime"]);
    let last_update = first_value(&raw, &["lastUpdateTime"]);
    let code_path = first_value(&raw, &["codePath"]);
    let signer_raw = first_value(&raw, &["signatures", "signingDetails"]);
    let signer = if signer_raw.is_empty() {
        String::new()
    } else {
        sha256_hex(signer_raw.as_bytes())[..32].to_owned()
    };
    let system = raw.contains(" pkgFlags=[ SYSTEM") || raw.contains("pkgFlags=[ SYSTEM") || code_path.starts_with("/system");

    let activities_raw = section(&raw, "Activity Resolver Table", "Receiver Resolver Table");
    let receivers_raw = section(&raw, "Receiver Resolver Table", "Service Resolver Table");
    let services_raw = section(&raw, "Service Resolver Table", "Registered ContentProviders");
    let activities = collect_tokens(activities_raw, &format!("{package}/"), &[]);
    let receivers = collect_tokens(receivers_raw, &format!("{package}/"), &[]);
    let services = collect_tokens(services_raw, &format!("{package}/"), &[]);

    // Permissoes: apenas a secao "requested permissions:" do dumpsys. O scan
    // antigo pegava qualquer token com ".permission." do dump inteiro, o que em
    // pacotes de sistema (ex.: "android") devolvia ~1950 entradas e quebrava a UI.
    let mut permissions: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut inside = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.ends_with("permissions:") {
            inside = trimmed.starts_with("requested permissions");
            continue;
        }
        if !inside || trimmed.is_empty() {
            continue;
        }
        if trimmed.ends_with(':') && !trimmed.contains('.') {
            inside = false;
            continue;
        }
        for token in trimmed.split_whitespace() {
            let cleaned = token.trim_end_matches([',', ')', ';', ':', '}']).to_owned();
            if cleaned.contains('.') && !cleaned.contains('=') && seen.insert(cleaned.clone()) {
                permissions.push(cleaned);
            }
        }
    }
    if permissions.is_empty() {
        for line in raw.lines() {
            for token in line.split_whitespace() {
                if token.contains(".permission.") {
                    let cleaned = token.trim_end_matches([',', ')', ';', ':', '}']).to_owned();
                    if !cleaned.is_empty() && seen.insert(cleaned.clone()) {
                        permissions.push(cleaned);
                    }
                }
            }
            if permissions.len() >= 400 {
                break;
            }
        }
    }

    Ok(json!({
        "package": package,
        "versionName": if version_name.is_empty() { "—".to_owned() } else { version_name },
        "versionCode": if version_code.is_empty() { "—".to_owned() } else { version_code },
        "minSdk": if min_sdk.is_empty() { "—".to_owned() } else { min_sdk },
        "targetSdk": if target_sdk.is_empty() { "—".to_owned() } else { target_sdk },
        "signer": if signer.is_empty() { "nao reportado".to_owned() } else { signer },
        "firstInstall": if first_install.is_empty() { "—".to_owned() } else { first_install },
        "lastUpdate": if last_update.is_empty() { "—".to_owned() } else { last_update },
        "system": system,
        "permissions": permissions,
        "activities": activities,
        "services": services,
        "receivers": receivers,
        "path": if code_path.is_empty() { "—".to_owned() } else { code_path },
        "note": "signer e um hash SHA-256 local do bloco de assinaturas reportado pelo dumpsys, nao o certificado X.509.",
    }))
}

#[tauri::command(async)]
pub(crate) fn pkg_action(serial: String, package: String, action: String, state: tauri::State<'_, AppState>) -> Result<String, String> {
    if !package.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_') {
        return Err(format!("Nome de pacote invalido: {package}"));
    }
    match action.as_str() {
        "stop" => {
            sh(&state, &serial, &format!("am force-stop {package}"))?;
            Ok(format!("am force-stop {package}: processo encerrado."))
        }
        "clear" => {
            let out = sh(&state, &serial, &format!("pm clear {package}"))?;
            Ok(format!("pm clear {package}: {out}"))
        }
        "uninstall" => match sh(&state, &serial, &format!("pm uninstall {package}")) {
            Ok(out) => Ok(format!("pm uninstall {package}: {out}")),
            Err(first) => {
                let out = sh(&state, &serial, &format!("pm uninstall --user 0 {package}"))
                    .map_err(|second| format!("pm uninstall {package} falhou ({first}); --user 0 tambem falhou ({second})"))?;
                Ok(format!("pm uninstall --user 0 {package}: {out}"))
            }
        },
        "enable" => Ok(sh(&state, &serial, &format!("pm enable {package}"))?),
        "disable" => Ok(sh(&state, &serial, &format!("pm disable-user --user 0 {package}"))?),
        "restart" => {
            sh(&state, &serial, &format!("am force-stop {package}"))?;
            let launched = pkg_launch(serial, package, state)?;
            Ok(format!("Reiniciado.\n{launched}"))
        }
        other => Err(format!("Acao desconhecida: {other}")),
    }
}

#[tauri::command(async)]
pub(crate) fn pkg_launch(serial: String, package: String, state: tauri::State<'_, AppState>) -> Result<String, String> {
    if !package.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_') {
        return Err(format!("Nome de pacote invalido: {package}"));
    }
    let resolved = sh(
        &state,
        &serial,
        &format!("cmd package resolve-activity --brief -c android.intent.category.LAUNCHER {package}"),
    )
    .unwrap_or_default();
    let component = resolved
        .lines()
        .map(|line| line.trim())
        .filter(|line| line.contains('/') && !line.contains(' '))
        .next_back()
        .unwrap_or("")
        .to_owned();
    if component.contains('/') {
        let out = sh(&state, &serial, &format!("am start -n {component}"))?;
        Ok(format!("Activity iniciada: {component}\n{out}"))
    } else {
        let out = sh(&state, &serial, &format!("monkey -p {package} -c android.intent.category.LAUNCHER 1"))?;
        Ok(format!("Sem activity LAUNCHER resolvivel; usei o monkey.\n{out}"))
    }
}

// ---------------------------------------------------------------------------
// Intents
// ---------------------------------------------------------------------------

fn qv(value: &str) -> String {
    if value.contains(' ') || value.contains('&') || value.contains('(') {
        sq(value)
    } else {
        value.to_owned()
    }
}

fn normalize_flag(flag: &str) -> String {
    let trimmed = flag.trim();
    if trimmed.starts_with("0x") || trimmed.chars().all(|c| c.is_ascii_digit()) {
        return trimmed.to_owned();
    }
    let upper = trimmed.to_ascii_uppercase();
    let upper = upper.trim_start_matches("FLAG_ACTIVITY_").to_owned();
    let mapped = match upper.as_str() {
        "NEW_TASK" => "0x10000000".to_owned(),
        "CLEAR_TASK" => "0x00008000".to_owned(),
        "CLEAR_TOP" => "0x04000000".to_owned(),
        "SINGLE_TOP" => "0x20000000".to_owned(),
        "NO_ANIMATION" => "0x00010000".to_owned(),
        "EXCLUDE_FROM_RECENTS" => "0x00800000".to_owned(),
        "REORDER_TO_FRONT" => "0x00020000".to_owned(),
        "RESET_TASK_IF_NEEDED" => "0x00200000".to_owned(),
        "MULTIPLE_TASK" => "0x08000000".to_owned(),
        "FORWARD_RESULT" => "0x02000000".to_owned(),
        other => {
            if other.starts_with("0X") {
                other.to_ascii_lowercase()
            } else {
                flag.trim().to_owned()
            }
        }
    };
    mapped
}

fn intent_extras(extras: &[Value], parts: &mut Vec<String>) -> Result<(), String> {
    for extra in extras {
        let key = extra.get("key").and_then(|v| v.as_str()).unwrap_or("").trim().to_owned();
        if key.is_empty() {
            continue;
        }
        let raw = extra.get("value").cloned().unwrap_or(Value::Null);
        let declared = extra.get("type").and_then(|v| v.as_str()).unwrap_or("").trim().to_ascii_lowercase();
        let as_text = match &raw {
            Value::String(text) => text.clone(),
            Value::Bool(flag) => flag.to_string(),
            Value::Number(number) => number.to_string(),
            Value::Null => String::new(),
            other => other.to_string(),
        };
        let kind = if declared.is_empty() {
            if as_text == "true" || as_text == "false" {
                "bool".to_owned()
            } else if as_text.parse::<i64>().is_ok() {
                "int".to_owned()
            } else {
                "text".to_owned()
            }
        } else {
            declared
        };
        let flag = match kind.as_str() {
            "bool" | "boolean" | "ez" => "--ez",
            "int" | "integer" | "ei" => "--ei",
            "long" | "el" => "--el",
            "float" | "ef" => "--ef",
            "uri" | "eu" => "--eu",
            "string-array" | "stringarray" | "string[]" | "esa" => "--esa",
            "int-array" | "intarray" | "int[]" | "eia" => "--eia",
            "long-array" | "longarray" | "long[]" | "ela" => "--ela",
            _ => "--es",
        };
        parts.push(flag.to_owned());
        parts.push(key);
        parts.push(qv(&as_text));
    }
    Ok(())
}

#[tauri::command(async)]
pub(crate) fn intent_send(
    serial: String,
    action: String,
    data: Option<String>,
    mime: Option<String>,
    component: Option<String>,
    extras: Option<Vec<Value>>,
    flags: Option<Vec<String>>,
    state: tauri::State<'_, AppState>,
) -> Result<String, String> {
    let action = action.trim().to_owned();
    if action.is_empty() {
        return Err("Informe a action do intent (ex.: android.intent.action.VIEW).".to_owned());
    }
    let mut parts: Vec<String> = vec!["am".to_owned(), "start".to_owned(), "-a".to_owned(), action.clone()];
    if let Some(data) = data.as_deref().map(str::trim).filter(|value| !value.is_empty()) {
        parts.push("-d".to_owned());
        parts.push(qv(data));
    }
    if let Some(mime) = mime.as_deref().map(str::trim).filter(|value| !value.is_empty()) {
        parts.push("-t".to_owned());
        parts.push(mime.to_owned());
    }
    if let Some(component) = component.as_deref().map(str::trim).filter(|value| !value.is_empty()) {
        parts.push("-n".to_owned());
        parts.push(component.to_owned());
    }
    for flag in flags.unwrap_or_default() {
        if flag.trim().is_empty() {
            continue;
        }
        parts.push("-f".to_owned());
        parts.push(normalize_flag(&flag));
    }
    intent_extras(&extras.unwrap_or_default(), &mut parts)?;
    let command = parts.join(" ");
    let out = sh(&state, &serial, &command)?;
    Ok(format!("$ {command}\n{out}"))
}

// ---------------------------------------------------------------------------
// Files & data
// ---------------------------------------------------------------------------

fn parse_ls_line(line: &str, base: &str) -> Option<Value> {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    if tokens.len() < 5 {
        return None;
    }
    let mode = tokens[0];
    let kind = mode.chars().next()?;
    if !matches!(kind, 'd' | '-' | 'l') || mode.len() < 9 {
        return None;
    }
    let (size, mut cursor) = match tokens[4].parse::<u64>() {
        Ok(size) => (size, 5usize),
        Err(_) => match tokens[3].parse::<u64>() {
            Ok(size) => (size, 4usize),
            Err(_) => return None,
        },
    };
    // The timestamp is the token right after the size, before the name.
    let date_at = cursor;
    if tokens.len() <= cursor {
        return None;
    }
    let mut name_at = cursor + 1;
    if tokens.get(name_at).map(|token| token.contains(':')).unwrap_or(false) {
        name_at += 1;
    }
    if name_at >= tokens.len() {
        return None;
    }
    cursor = name_at;
    /* `ls -l` writes the timestamp between the size column and the name, and
       nothing else: owner, group and size are their own columns. Taking the
       whole prefix put the owner, the group and the byte size inside the
       "Modificado" cell. */
    let modified = tokens[date_at..name_at].join(" ");
    let mut name = tokens[cursor..].join(" ");
    let mut link = String::new();
    if kind == 'l' {
        if let Some((head, target)) =
            name.split_once(" -> ").map(|(head, target)| (head.to_owned(), target.to_owned()))
        {
            name = head.trim().to_owned();
            link = target.trim().to_owned();
        }
    }
    let full = if base.ends_with('/') {
        format!("{base}{name}")
    } else {
        format!("{base}/{name}")
    };
    Some(json!({
        "name": name,
        "path": full,
        "dir": kind == 'd',
        "size": size,
        "mode": mode,
        "modified": if modified.is_empty() { "—".to_owned() } else { modified },
        "link": link,
    }))
}

#[tauri::command(async)]
pub(crate) fn fs_list(serial: String, path: String, state: tauri::State<'_, AppState>) -> Result<Vec<Value>, String> {
    let base = if path.trim().is_empty() { "/sdcard".to_owned() } else { path.trim().to_owned() };
    let probe = base.trim_end_matches('/');
    let probe = if probe.is_empty() { "/" } else { probe };
    // /sdcard is a symlink to /storage/self/primary and `ls -la /sdcard` prints
    // the link itself instead of its children, so a directory is always listed
    // with a trailing slash in one compound round-trip.
    let quoted = sq(probe);
    let combined = sh(
        &state,
        &serial,
        &format!("if [ -d {quoted} ]; then echo ___DD_DIR___; ls -la {quoted}/; else echo ___DD_NOT_DIR___; fi"),
    )?;
    if combined.contains("___DD_NOT_DIR___") || !combined.contains("___DD_DIR___") {
        return Err(format!("{base} nao e um diretorio (o probe [ -d {probe} ] falhou)."));
    }
    let raw = combined.split_once("___DD_DIR___").map(|(_, tail)| tail).unwrap_or("");
    let mut out: Vec<Value> = Vec::new();
    for line in raw.lines() {
        if let Some(entry) = parse_ls_line(line, &base) {
            let name = entry["name"].as_str().unwrap_or("");
            if name == "." || name == ".." {
                continue;
            }
            out.push(entry);
        }
    }
    out.sort_by(|a, b| {
        let ad = a["dir"].as_bool().unwrap_or(false);
        let bd = b["dir"].as_bool().unwrap_or(false);
        bd.cmp(&ad).then_with(|| {
            a["name"].as_str().unwrap_or("").to_lowercase().cmp(&b["name"].as_str().unwrap_or("").to_lowercase())
        })
    });
    Ok(out)
}

#[tauri::command(async)]
pub(crate) fn fs_push(serial: String, local: String, remote: String, state: tauri::State<'_, AppState>) -> Result<String, String> {
    let source = PathBuf::from(local.trim());
    if !source.exists() {
        return Err(format!("Arquivo local nao encontrado: {}", source.display()));
    }
    let file_name = source
        .file_name()
        .map(|name| name.to_string_lossy().to_owned())
        .ok_or_else(|| "O caminho local nao tem nome de arquivo.".to_owned())?;
    let base = remote.trim();
    let target = if base.is_empty() {
        format!("/sdcard/{file_name}")
    } else if base.ends_with('/') {
        format!("{base}{file_name}")
    } else {
        base.to_owned()
    };
    let out = run_adb_with_timeout(&state, &["-s", &serial, "push", source.to_string_lossy().as_ref(), &target], LONG)?;
    Ok(format!("{out}\nDestino: {target}"))
}

#[tauri::command(async)]
pub(crate) fn fs_pull(serial: String, remote: String, local: String, state: tauri::State<'_, AppState>) -> Result<String, String> {
    let source = remote.trim().to_owned();
    if source.is_empty() {
        return Err("Informe o caminho no dispositivo.".to_owned());
    }
    let destination = if local.trim().is_empty() {
        let name = source.rsplit('/').next().unwrap_or("arquivo").to_owned();
        export_dir()?.join(sanitize(&name)).to_string_lossy().into_owned()
    } else {
        local.trim().to_owned()
    };
    let out = run_adb_with_timeout(&state, &["-s", &serial, "pull", &source, &destination], LONG)?;
    let digest = sha256_file_hex(Path::new(&destination)).unwrap_or_default();
    Ok(format!(
        "{out}\nArquivo local: {destination}{}",
        if digest.is_empty() { String::new() } else { format!("\nSHA-256 local: {digest}") }
    ))
}

pub(crate) fn guard_path(path: &str) -> Result<String, String> {
    let trimmed = path.trim();
    if trimmed.len() < 2 || !trimmed.starts_with('/') || trimmed.starts_with("//") {
        return Err(format!("Caminho recusado por seguranca: {trimmed}"));
    }
    Ok(trimmed.to_owned())
}

#[tauri::command(async)]
pub(crate) fn fs_delete(serial: String, path: String, state: tauri::State<'_, AppState>) -> Result<String, String> {
    let target = guard_path(&path)?;
    sh(&state, &serial, &format!("rm -rf {}", sq(&target)))?;
    Ok(format!("rm -rf {target}: removido."))
}

#[tauri::command(async)]
pub(crate) fn fs_mkdir(serial: String, path: String, state: tauri::State<'_, AppState>) -> Result<String, String> {
    let target = guard_path(&path)?;
    sh(&state, &serial, &format!("mkdir -p {}", sq(&target)))?;
    Ok(format!("mkdir -p {target}: criado."))
}

fn parse_df_first_row(raw: &str) -> Option<(u64, u64)> {
    for line in raw.lines().skip(1) {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() >= 4 && tokens[0].starts_with('/') {
            let total = tokens[1].parse::<u64>().ok()?;
            let free = tokens[3].parse::<u64>().ok()?;
            return Some((total * 1024, free * 1024));
        }
    }
    None
}

#[tauri::command(async)]
pub(crate) fn fs_storage(serial: String, state: tauri::State<'_, AppState>) -> Result<Value, String> {
    let combined = sh(
        &state,
        &serial,
        "df -k /data; echo ___DD_DF___; df -k /storage/emulated/0 2>/dev/null",
    )?;
    let (data_raw, sd_raw) = combined
        .split_once("___DD_DF___")
        .unwrap_or((combined.as_str(), ""));
    let (total, free) = parse_df_first_row(data_raw)
        .ok_or_else(|| "O df do dispositivo nao reportou /data.".to_owned())?;
    let (sdcard_total, sdcard_free) = parse_df_first_row(sd_raw).unwrap_or((0, 0));
    Ok(json!({
        "totalBytes": total,
        "freeBytes": free,
        "usedBytes": total.saturating_sub(free),
        "sdcardTotalBytes": sdcard_total,
        "sdcardFreeBytes": sdcard_free,
        "note": if sdcard_total == 0 { "O armazenamento compartilhado nao respondeu ao df; apenas /data esta disponivel." } else { "" },
    }))
}

// ---------------------------------------------------------------------------
// Snapshots (emulator console)
// ---------------------------------------------------------------------------

/// Emulator-console command where a `KO` reply becomes a real error.
fn emu_ok(state: &AppState, serial: &str, command: &str) -> Result<String, String> {
    emu_ok_within(state, serial, command, SHORT)
}

/// Same, but the caller decides how long the console may take: saving a
/// snapshot flushes a whole RAM image and needs far more than 12 s.
fn emu_ok_within(
    state: &AppState,
    serial: &str,
    command: &str,
    timeout: Duration,
) -> Result<String, String> {
    let raw = emu_within(state, serial, command, timeout)?;
    for line in raw.lines() {
        let text = line.trim();
        if text.starts_with("KO") {
            return Err(format!("O emulador recusou '{command}': {text}"));
        }
    }
    Ok(raw)
}

/// `avd snapshot list` prints a banner, an `ID TAG VM SIZE DATE VM CLOCK`
/// header and one row per snapshot — or a bare name per line on other releases.
/// The parser therefore walks the columns instead of trusting the line shape:
/// reading the header as data is what used to turn "CLOCK" into a snapshot.
pub(crate) fn parse_snapshot_names(raw: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for line in raw.lines() {
        let text = line.trim();
        if text.is_empty() || text.eq_ignore_ascii_case("ok") {
            continue;
        }
        let lower = text.to_ascii_lowercase();
        if lower.starts_with("list of snapshots")
            || lower.contains("vm clock")
            || lower.contains("vm size")
            || lower.starts_with("id ")
        {
            continue;
        }
        // A row looks like `--  default_boot  393M 2026-09-21 18:32:34
        // 19:01:30.859`; the name is the first token that is neither a dash
        // marker nor the numeric id column.
        let mut tokens = text.split_whitespace().peekable();
        while let Some(token) = tokens.peek() {
            let marker = !token.is_empty() && token.chars().all(|c| c == '-');
            let numeric = token.chars().all(|c| c.is_ascii_digit());
            if marker || numeric {
                tokens.next();
            } else {
                break;
            }
        }
        let Some(candidate) = tokens.next() else { continue };
        let clean = candidate.trim_matches(|c: char| c == '\'' || c == '"' || c == ',');
        if clean.is_empty() || clean.len() > 64 {
            continue;
        }
        if !clean.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
            continue;
        }
        if !names.iter().any(|n| n == clean) {
            names.push(clean.to_owned());
        }
    }
    names.sort();
    names
}

#[tauri::command(async)]
pub(crate) fn snapshot_list(serial: String, state: tauri::State<'_, AppState>) -> Result<Vec<String>, String> {
    let raw = emu_ok(&state, &serial, "avd snapshot list")?;
    Ok(parse_snapshot_names(&raw))
}

#[tauri::command(async)]
pub(crate) fn snapshot_save(serial: String, name: String, state: tauri::State<'_, AppState>) -> Result<String, String> {
    let clean = sanitize(&name);
    let raw = emu_ok_within(&state, &serial, &format!("avd snapshot save {clean}"), SNAPSHOT)?;
    Ok(format!("snapshot '{clean}' salvo pelo console do emulador\n{}", raw.trim()))
}

#[tauri::command(async)]
pub(crate) fn snapshot_load(serial: String, name: String, state: tauri::State<'_, AppState>) -> Result<String, String> {
    let clean = sanitize(&name);
    let raw = emu_ok_within(&state, &serial, &format!("avd snapshot load {clean}"), SNAPSHOT)?;
    Ok(format!("snapshot '{clean}' carregado; o adb pode cair por alguns segundos\n{}", raw.trim()))
}

#[tauri::command(async)]
pub(crate) fn snapshot_delete(serial: String, name: String, state: tauri::State<'_, AppState>) -> Result<String, String> {
    let clean = sanitize(&name);
    let raw = emu_ok_within(&state, &serial, &format!("avd snapshot delete {clean}"), SNAPSHOT)?;
    Ok(format!("snapshot '{clean}' apagado\n{}", raw.trim()))
}

// ---------------------------------------------------------------------------
// Performance
// ---------------------------------------------------------------------------

/// Last `(serial, nanos, total_frames)` reading, so FPS is a real delta
/// between consecutive polls instead of a made-up instantaneous number.
static PERF_LAST: Mutex<Option<(String, u128, u64)>> = Mutex::new(None);

/// `dumpsys gfxinfo` sometimes truncates on old images; count every rendered
/// frame the dump reports and keep the busiest process' percentiles.
fn parse_gfxinfo(text: &str) -> (u64, u64, f64, f64, f64, String) {
    let mut total = 0u64;
    let mut janky = 0u64;
    let mut p50 = 0.0f64;
    let mut p90 = 0.0f64;
    let mut p99 = 0.0f64;
    let mut owner = String::new();
    let mut current = String::new();
    let mut best = 0u64;
    let mut seen_p50 = false;
    for line in text.lines() {
        let text = line.trim();
        if text.starts_with("** Graphics info for pid") {
            current = text
                .split('[')
                .nth(1)
                .and_then(|s| s.split(']').next())
                .unwrap_or("")
                .to_owned();
            continue;
        }
        if let Some(rest) = text.strip_prefix("Total frames rendered:") {
            let value = rest.trim().parse::<u64>().unwrap_or(0);
            total += value;
            if value > best {
                best = value;
                owner = current.clone();
                seen_p50 = false;
            }
            continue;
        }
        if let Some(rest) = text.strip_prefix("Janky frames:") {
            janky += rest.trim().split_whitespace().next().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
            continue;
        }
        for (needle, slot) in [("50th percentile:", 0u8), ("90th percentile:", 1), ("99th percentile:", 2)] {
            if let Some(rest) = text.strip_prefix(needle) {
                let value = rest.trim().trim_end_matches("ms").trim().parse::<f64>().unwrap_or(0.0);
                // Percentiles belong to the block that is currently the busiest.
                if current == owner || owner.is_empty() {
                    match slot {
                        0 => { p50 = value; seen_p50 = true; }
                        1 => p90 = value,
                        _ => p99 = value,
                    }
                }
                break;
            }
        }
    }
    let _ = seen_p50;
    (total, janky, p50, p90, p99, owner)
}

#[cfg_attr(not(test), allow(dead_code))]
fn parse_cpuinfo(text: &str) -> (f64, Vec<(String, f64)>) {
    let mut total = 0.0f64;
    let mut rows: Vec<(String, f64)> = Vec::new();
    for line in text.lines() {
        let text = line.trim();
        if let Some(index) = text.find("TOTAL:") {
            let rest = &text[index + "TOTAL:".len()..];
            for part in rest.split('+') {
                let part = part.trim();
                let value = part
                    .split_whitespace()
                    .next()
                    .and_then(|v| v.trim_end_matches('%').parse::<f64>().ok())
                    .unwrap_or(0.0);
                if part.contains("user") || part.contains("kernel") || part.contains("irq") {
                    total += value;
                }
            }
            continue;
        }
        // "  12% 1234/com.example: 8% user + 4% kernel + ..."
        let Some((head, _)) = text.split_once(':') else { continue };
        let mut pieces = head.split_whitespace();
        let Some(first) = pieces.next() else { continue };
        let Some(percent) = first.trim_end_matches('%').parse::<f64>().ok() else { continue };
        let Some(slot) = pieces.next() else { continue };
        let Some((_pid, name)) = slot.split_once('/') else { continue };
        if name.is_empty() {
            continue;
        }
        rows.push((name.to_owned(), percent));
    }
    rows.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    (total, rows)
}

/// `dumpsys meminfo` per-package PSS, in KiB, keyed by package name.
#[cfg_attr(not(test), allow(dead_code))]
fn parse_meminfo(text: &str) -> Vec<(String, u64)> {
    let mut rows: Vec<(String, u64)> = Vec::new();
    for line in text.lines() {
        let text = line.trim();
        let Some((left, right)) = text.split_once(": ") else { continue };
        let lower = left.to_ascii_lowercase();
        let digits = if lower.ends_with("kb") {
            &left[..left.len() - 2]
        } else if lower.ends_with('k') {
            &left[..left.len() - 1]
        } else {
            continue;
        };
        let Some(value) = digits.trim().replace(',', "").parse::<u64>().ok() else { continue };
        let name = right.split(" (pid").next().unwrap_or(right).trim();
        if name.is_empty() || name.contains(' ') {
            continue;
        }
        rows.push((name.to_owned(), value));
    }
    rows.sort_by(|a, b| b.1.cmp(&a.1));
    rows
}

fn parse_meminfo_totals(text: &str) -> (u64, u64) {
    let mut total = 0u64;
    let mut free = 0u64;
    let mut available = 0u64;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total = rest.trim().split_whitespace().next().and_then(|v| v.parse().ok()).unwrap_or(0);
        } else if let Some(rest) = line.strip_prefix("MemFree:") {
            free = rest.trim().split_whitespace().next().and_then(|v| v.parse().ok()).unwrap_or(0);
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            available = rest.trim().split_whitespace().next().and_then(|v| v.parse().ok()).unwrap_or(0);
        }
    }
    (total, if available > 0 { available } else { free })
}

#[cfg_attr(not(test), allow(dead_code))]
fn human_kb(kb: u64) -> String {
    if kb >= 1_048_576 {
        format!("{:.1} GB", kb as f64 / 1_048_576.0)
    } else if kb >= 1024 {
        format!("{:.0} MB", kb as f64 / 1024.0)
    } else {
        format!("{kb} KB")
    }
}

/// Parses toybox `top -b -n 1` output (~25 ms on device vs ~1200 ms for `dumpsys meminfo`),
/// returning normalized total CPU% (`0..100`) and top process `(name, cpu%, res_mem)` rows.
pub(crate) fn parse_top_output(text: &str) -> (f64, Vec<(String, f64, String)>) {
    let mut total_cpu = 0.0f64;
    let mut header_seen = false;
    let mut rows: Vec<(String, f64, String)> = Vec::new();
    let mut cores = 1.0f64;

    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        // Toybox summary: `400%cpu  48%user   0%nice  36%sys 316%idle ...`
        if line.contains("%cpu") && line.contains("%idle") {
            let mut cap = 100.0f64;
            let mut idle = 0.0f64;
            for tok in line.split_whitespace() {
                if let Some(num) = tok.strip_suffix("%cpu") {
                    cap = num.parse::<f64>().unwrap_or(100.0).max(100.0);
                    cores = (cap / 100.0).max(1.0);
                } else if let Some(num) = tok.strip_suffix("%idle") {
                    idle = num.parse::<f64>().unwrap_or(0.0);
                }
            }
            total_cpu = (((cap - idle) / cap) * 100.0).clamp(0.0, 100.0);
            continue;
        }
        if line.starts_with("PID ") || line.contains("%CPU") && line.contains("ARGS") {
            header_seen = true;
            continue;
        }
        if !header_seen {
            continue;
        }
        let cols: Vec<&str> = line.split_whitespace().collect();
        // Toybox default columns: PID USER PR NI VIRT RES SHR S [%CPU] %MEM TIME+ ARGS
        if cols.len() >= 12 && cols[0].chars().all(|c| c.is_ascii_digit()) {
            let res = cols[5];
            let cpu = cols[8].trim_end_matches('%').parse::<f64>().unwrap_or(0.0);
            let name = cols[11..].join(" ");
            let clean_name = name
                .split_whitespace()
                .next()
                .unwrap_or(&name)
                .trim_matches(|c| c == '[' || c == ']')
                .to_owned();
            if !clean_name.is_empty() && clean_name != "top" {
                let norm_cpu = (cpu / cores).clamp(0.0, 100.0);
                rows.push((clean_name, norm_cpu, format_top_mem(res)));
            }
        }
    }
    rows.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    if total_cpu == 0.0 && !rows.is_empty() {
        total_cpu = rows.iter().map(|(_, c, _)| *c).sum::<f64>().clamp(0.0, 100.0);
    }
    (total_cpu, rows)
}

fn format_top_mem(raw: &str) -> String {
    let upper = raw.trim().to_ascii_uppercase();
    if let Some(g) = upper.strip_suffix('G') {
        if let Ok(v) = g.parse::<f64>() {
            return format!("{v:.1} GB");
        }
    }
    if let Some(m) = upper.strip_suffix('M') {
        if let Ok(v) = m.parse::<f64>() {
            return format!("{v:.0} MB");
        }
    }
    if let Some(k) = upper.strip_suffix('K') {
        if let Ok(v) = k.parse::<u64>() {
            return human_kb(v);
        }
    }
    if let Ok(bytes_or_kb) = upper.parse::<u64>() {
        return human_kb(bytes_or_kb);
    }
    raw.to_owned()
}

#[tauri::command(async)]
pub(crate) fn perf_sample(serial: String, state: tauri::State<'_, AppState>) -> Result<Value, String> {
    let mut notes: Vec<String> = Vec::new();
    // Single compound round-trip (~40 ms) replacing 4 separate ADB spawns + slow `dumpsys meminfo`.
    let compound = sh(
        &state,
        &serial,
        "(dumpsys gfxinfo | grep -E 'Total frames rendered|Janky frames|percentile|Graphics info for pid' 2>/dev/null); \
         echo ___DD_PERF___; \
         cat /proc/meminfo 2>/dev/null; \
         echo ___DD_PERF___; \
         (top -b -n 1 -m 12 2>/dev/null || top -b -n 1 2>/dev/null | head -n 30)",
    )?;
    let parts: Vec<&str> = compound.split("___DD_PERF___").collect();
    let gfx = parts.first().copied().unwrap_or("");
    let mem_raw = parts.get(1).copied().unwrap_or("");
    let top_raw = parts.get(2).copied().unwrap_or("");

    if gfx.trim().is_empty() {
        notes.push("dumpsys gfxinfo sem quadros ativos".to_owned());
    }
    let (total_frames, janky, p50, p90, p99, owner) = parse_gfxinfo(gfx);

    let (mem_total, mem_free) = parse_meminfo_totals(mem_raw);
    if mem_total == 0 {
        notes.push("nao foi possivel ler /proc/meminfo".to_owned());
    }

    let (cpu_percent, top_rows) = parse_top_output(top_raw);
    let top: Vec<Value> = top_rows
        .into_iter()
        .take(8)
        .map(|(name, pct, mem)| json!({ "name": name, "cpu": format!("{pct:.1}%"), "mem": mem }))
        .collect();

    // FPS is the delta against the previous poll, never a constant.
    let now = now_nanos();
    let mut fps = 0.0f64;
    if let Ok(mut guard) = PERF_LAST.lock() {
        if let Some((prev_serial, prev_nanos, prev_frames)) = guard.as_ref() {
            if prev_serial == &serial && now > *prev_nanos && total_frames >= *prev_frames {
                let dt = (now - *prev_nanos) as f64 / 1_000_000_000.0;
                if dt > 0.05 {
                    fps = (total_frames - *prev_frames) as f64 / dt;
                }
            }
        } else {
            notes.push("primeira amostra: o FPS aparece na proxima leitura".to_owned());
        }
        *guard = Some((serial.clone(), now, total_frames));
    }

    let mut note = notes.join("; ");
    if !owner.is_empty() {
        if !note.is_empty() {
            note.push_str("; ");
        }
        note.push_str(&format!("percentis do pacote mais ativo ({owner})"));
    }
    Ok(json!({
        "fps": (fps * 10.0).round() / 10.0,
        "jankyFrames": janky,
        "totalFrames": total_frames,
        "p50": p50,
        "p90": p90,
        "p99": p99,
        "cpuPercent": (cpu_percent * 10.0).round() / 10.0,
        "memTotalKb": mem_total,
        "memFreeKb": mem_free,
        "top": top,
        "note": note,
    }))
}

// ---------------------------------------------------------------------------
// Device state (Controls tab + Live rail)
// ---------------------------------------------------------------------------

fn setting(state: &AppState, serial: &str, namespace: &str, key: &str) -> String {
    sh(state, serial, &format!("settings get {namespace} {key}"))
        .unwrap_or_default()
        .trim()
        .to_owned()
}

fn is_on(value: &str) -> bool {
    matches!(value.trim(), "1" | "true" | "yes" | "on")
}

/// `cmd wifi status` prints the SSID inside the WifiInfo line
/// (`WifiInfo: SSID: "AndroidWifi", BSSID: ...`), never at the start of a line,
/// so a line-prefix match never finds it and the panel always fell back to
/// "ligado". The quoted value is taken wherever `SSID:` appears.
fn wifi_ssid_from_status(text: &str) -> Option<String> {
    text.lines()
        .find_map(|line| {
            let at = line.find("SSID:")?;
            let rest = line[at + "SSID:".len()..].trim_start();
            let value = match rest.strip_prefix('"') {
                Some(quoted) => quoted.split('"').next().unwrap_or(""),
                None => rest.split(',').next().unwrap_or("").trim(),
            };
            Some(value.to_owned())
        })
        .filter(|value| !value.is_empty() && value != "<unknown ssid>")
}

fn parse_settings_kv(raw: &str) -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::new();
    for line in raw.lines() {
        if let Some((k, v)) = line.trim().split_once('=') {
            map.insert(k.trim().to_owned(), v.trim().to_owned());
        }
    }
    map
}

fn parse_battery_blob(raw: &str, saver: bool) -> Value {
    let level = first_value(raw, &["level", "level:"]);
    let status_code = first_value(raw, &["status", "status:"]);
    let health_code = first_value(raw, &["health", "health:"]);
    let temperature = first_value(raw, &["temperature", "temperature:"]);
    let present = first_value(raw, &["present", "present:"]);
    let ac = first_value(raw, &["AC powered", "AC powered:"]);
    let usb = first_value(raw, &["USB powered", "USB powered:"]);
    let status = match status_code.trim() {
        "1" => "unknown",
        "2" => "charging",
        "3" => "discharging",
        "4" => "not charging",
        "5" => "full",
        other => other,
    }
    .to_owned();
    let health = match health_code.trim() {
        "1" => "unknown",
        "2" => "good",
        "3" => "overheat",
        "4" => "dead",
        "5" => "over voltage",
        "6" => "unspecified failure",
        "7" => "cold",
        other => other,
    }
    .to_owned();
    let temperature_tenths = temperature.trim().parse::<f64>().unwrap_or(0.0);
    json!({
        "level": level.trim().parse::<i64>().unwrap_or(0),
        "status": status,
        "charging": is_on(&ac) || is_on(&usb) || status_code.trim() == "2" || status_code.trim() == "5",
        "health": health,
        "temperature": (temperature_tenths / 10.0 * 10.0).round() / 10.0,
        "saver": saver,
        "overheated": health_code.trim() == "3",
        "present": is_on(&present) || present.trim().eq_ignore_ascii_case("true"),
    })
}

fn parse_connectivity_blob(
    global_map: &std::collections::HashMap<String, String>,
    location_mode_raw: &str,
    wifi_status_raw: &str,
) -> Value {
    let get = |k: &str| global_map.get(k).map(|s| s.as_str()).unwrap_or("");
    let airplane = is_on(get("airplane_mode_on"));
    let wifi = is_on(get("wifi_on"));
    let mobile = is_on(get("mobile_data"));
    let bluetooth = is_on(get("bluetooth_on"));
    let location = location_mode_raw
        .trim()
        .parse::<i64>()
        .map(|mode| mode > 0)
        .unwrap_or(false);
    let ssid = wifi_ssid_from_status(wifi_status_raw);
    json!({
        "airplaneMode": airplane,
        "wifi": wifi,
        "mobileData": mobile,
        "bluetooth": bluetooth,
        "location": location,
        "wifiSsid": ssid,
    })
}

/// Combined single-round-trip telemetry (`{ battery, connectivity }`) for `LiveView`.
#[tauri::command(async)]
pub(crate) fn live_telemetry(serial: String, state: tauri::State<'_, AppState>) -> Result<Value, String> {
    let compound = sh(
        &state,
        &serial,
        "dumpsys battery; echo ___DD_TEL___; (cmd settings list global 2>/dev/null || settings list global); echo ___DD_TEL___; settings get secure location_mode; echo ___DD_TEL___; cmd wifi status 2>/dev/null",
    )?;
    let parts: Vec<&str> = compound.split("___DD_TEL___").collect();
    let bat_raw = parts.first().copied().unwrap_or("");
    let global_map = parse_settings_kv(parts.get(1).copied().unwrap_or(""));
    let loc_raw = parts.get(2).copied().unwrap_or("");
    let wifi_raw = parts.get(3).copied().unwrap_or("");
    let saver = global_map
        .get("low_power")
        .map(|v| is_on(v))
        .unwrap_or(false);
    Ok(json!({
        "battery": parse_battery_blob(bat_raw, saver),
        "connectivity": parse_connectivity_blob(&global_map, loc_raw, wifi_raw),
    }))
}

#[tauri::command(async)]
pub(crate) fn battery_state(serial: String, state: tauri::State<'_, AppState>) -> Result<Value, String> {
    let compound = sh(
        &state,
        &serial,
        "dumpsys battery; echo ___DD_BAT___; settings get global low_power",
    )?;
    let (bat_raw, saver_raw) = compound
        .split_once("___DD_BAT___")
        .unwrap_or((compound.as_str(), "0"));
    Ok(parse_battery_blob(bat_raw, is_on(saver_raw)))
}

#[tauri::command(async)]
pub(crate) fn connectivity_state(serial: String, state: tauri::State<'_, AppState>) -> Result<Value, String> {
    let compound = sh(
        &state,
        &serial,
        "(cmd settings list global 2>/dev/null || settings list global); echo ___DD_CON___; settings get secure location_mode; echo ___DD_CON___; cmd wifi status 2>/dev/null",
    )?;
    let parts: Vec<&str> = compound.split("___DD_CON___").collect();
    let global_map = parse_settings_kv(parts.first().copied().unwrap_or(""));
    let loc_raw = parts.get(1).copied().unwrap_or("");
    let wifi_raw = parts.get(2).copied().unwrap_or("");
    Ok(parse_connectivity_blob(&global_map, loc_raw, wifi_raw))
}

#[tauri::command(async)]
pub(crate) fn cellular_state(serial: String, state: tauri::State<'_, AppState>) -> Result<Value, String> {
    let raw = sh(&state, &serial, "dumpsys telephony.registry").unwrap_or_default();
    let mut voice = String::new();
    let mut data = String::new();
    let mut operator = String::new();
    let mut level = String::new();
    if let Some(rest) = raw.split("mServiceState=").nth(1) {
        let block = rest.split('}').next().unwrap_or(rest);
        voice = first_value(block, &["mVoiceRegState", "mVoiceRegState="]);
        data = first_value(block, &["mDataRegState", "mDataRegState="]);
        operator = first_value(block, &["mOperatorAlphaLong", "mOperatorAlphaLong="]);
    }
    if let Some(rest) = raw.split("mSignalStrength=").nth(1) {
        let block = rest.lines().next().unwrap_or(rest);
        level = first_value(block, &["level", "level="]);
    }
    let state_label = |value: &str| -> String {
        let trimmed = value.trim();
        if let Some((_code, name)) = trimmed.split_once('(') {
            name.trim_end_matches(')').to_owned()
        } else {
            trimmed.to_owned()
        }
    };
    let network = {
        let prop = sh(&state, &serial, "getprop gsm.network.type").unwrap_or_default();
        if prop.trim().is_empty() { "desconhecida".to_owned() } else { prop.trim().to_owned() }
    };
    let signal = match level.trim().parse::<i64>().unwrap_or(-1) {
        0 => "none",
        1 => "poor",
        2 => "moderate",
        3 => "good",
        4 => "great",
        _ => "unknown",
    }
    .to_owned();
    Ok(json!({
        "network": network,
        "voiceState": state_label(&voice),
        "dataState": state_label(&data),
        "signal": signal,
        "operator": operator.trim().to_owned(),
    }))
}

#[tauri::command(async)]
pub(crate) fn sensor_state(serial: String, state: tauri::State<'_, AppState>) -> Result<Value, String> {
    let raw = sh(&state, &serial, "dumpsys sensorservice")?;
    let mut sensors: Vec<Value> = Vec::new();
    for line in raw.lines() {
        let text = line.trim();
        // "0x00000000) BMI160 Accelerometer | Bosch | version=1 | type=..."
        let Some((_handle, rest)) = text.split_once(')') else { continue };
        let rest = rest.trim();
        if !rest.contains('|') {
            continue;
        }
        let mut fields = rest.split('|').map(|part| part.trim());
        let name = fields.next().unwrap_or("").to_owned();
        let vendor = fields.next().unwrap_or("").to_owned();
        if name.is_empty() || name.eq_ignore_ascii_case("sensor") {
            continue;
        }
        sensors.push(json!({ "name": name, "vendor": vendor, "value": "" }));
    }
    let note = if sensors.is_empty() {
        "dumpsys sensorservice nao listou sensores neste dispositivo".to_owned()
    } else {
        "valores ao vivo exigem uma amostra do sensorservice; aqui aparecem nome e fabricante reais".to_owned()
    };
    Ok(json!({ "sensors": sensors, "note": note }))
}

fn density_from_wm(raw: &str) -> i64 {
    let mut values: Vec<i64> = Vec::new();
    for line in raw.lines() {
        if let Some(value) = line.split(':').nth(1) {
            if let Ok(number) = value.trim().parse::<i64>() {
                values.push(number);
            }
        }
    }
    *values.last().unwrap_or(&0)
}

#[tauri::command(async)]
pub(crate) fn display_state(serial: String, state: tauri::State<'_, AppState>) -> Result<Value, String> {
    let _ = setting;
    let compound = sh(
        &state,
        &serial,
        "wm size; echo ___DD_DSP___; \
         wm density; echo ___DD_DSP___; \
         (dumpsys display | grep -E 'DisplayDeviceInfo|fps=' 2>/dev/null); echo ___DD_DSP___; \
         (dumpsys input | grep SurfaceOrientation 2>/dev/null); echo ___DD_DSP___; \
         cmd uimode night 2>/dev/null; echo ___DD_DSP___; \
         getprop persist.sys.locale; echo ___DD_DSP___; \
         getprop ro.product.locale; echo ___DD_DSP___; \
         getprop persist.sys.timezone; echo ___DD_DSP___; \
         (cmd settings list system 2>/dev/null || settings list system); echo ___DD_DSP___; \
         (cmd settings list global 2>/dev/null || settings list global); echo ___DD_DSP___; \
         (cmd settings list secure 2>/dev/null || settings list secure)",
    )?;
    let parts: Vec<&str> = compound.split("___DD_DSP___").collect();
    let size_raw = parts.first().copied().unwrap_or("");
    let density_raw = parts.get(1).copied().unwrap_or("");
    let display_raw = parts.get(2).copied().unwrap_or("");
    let input_raw = parts.get(3).copied().unwrap_or("");
    let night_raw = parts.get(4).copied().unwrap_or("");
    let prop_persist_locale = parts.get(5).copied().unwrap_or("").trim();
    let prop_product_locale = parts.get(6).copied().unwrap_or("").trim();
    let timezone = parts.get(7).copied().unwrap_or("").trim().to_owned();
    let sys_map = parse_settings_kv(parts.get(8).copied().unwrap_or(""));
    let glob_map = parse_settings_kv(parts.get(9).copied().unwrap_or(""));
    let sec_map = parse_settings_kv(parts.get(10).copied().unwrap_or(""));

    let mut width = 0i64;
    let mut height = 0i64;
    for line in size_raw.lines() {
        if let Some(value) = line.split(':').nth(1) {
            if let Some((w, h)) = value.trim().split_once('x') {
                if let (Ok(w), Ok(h)) = (w.trim().parse::<i64>(), h.trim().parse::<i64>()) {
                    width = w;
                    height = h;
                }
            }
        }
    }
    let density = density_from_wm(density_raw);
    let refresh = display_raw
        .split("fps=")
        .nth(1)
        .and_then(|rest| rest.split(|c: char| !(c.is_ascii_digit() || c == '.')).next())
        .and_then(|value| value.parse::<f64>().ok())
        .or_else(|| crate::parse_refresh_rate(display_raw))
        .unwrap_or(0.0);
    let rotation = input_raw
        .lines()
        .find(|line| line.contains("SurfaceOrientation:"))
        .and_then(|line| line.split(':').nth(1))
        .and_then(|value| value.trim().parse::<i64>().ok())
        .unwrap_or_else(|| {
            sys_map
                .get("user_rotation")
                .and_then(|v| v.parse::<i64>().ok())
                .unwrap_or(0)
        });
    let font_scale = sys_map
        .get("font_scale")
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(1.0);
    let night_lower = night_raw.to_lowercase();
    let dark_theme = if night_lower.contains("night mode: yes") {
        true
    } else if night_lower.contains("night mode: no") {
        false
    } else {
        sec_map.get("ui_night_mode").map(|v| v.as_str()) == Some("2")
    };
    let locale = [
        sys_map.get("system_locales").map(|s| s.as_str()).unwrap_or(""),
        prop_persist_locale,
        prop_product_locale,
    ]
    .into_iter()
    .find(|v| !v.is_empty() && *v != "null")
    .unwrap_or_default()
    .to_owned();
    let demo_allowed = glob_map
        .get("sysui_demo_allowed")
        .map(|v| is_on(v))
        .unwrap_or(false);
    let show_touches = sys_map
        .get("show_touches")
        .map(|v| is_on(v))
        .unwrap_or(false);
    let demo_clock = glob_map.get("sysui_demo_clock").map(|v| v.as_str()) == Some("1");

    Ok(json!({
        "width": width,
        "height": height,
        "density": density,
        "rotation": rotation,
        "refreshRate": (refresh * 1000.0).round() / 1000.0,
        "fontScale": font_scale,
        "darkTheme": dark_theme,
        "locale": locale,
        "timezone": timezone,
        "showTouches": show_touches,
        "demoMode": demo_allowed,
        "statusBarDemo": demo_allowed && demo_clock,
    }))
}

#[tauri::command(async)]
pub(crate) fn settings_get(
    serial: String,
    namespace: String,
    key: String,
    state: tauri::State<'_, AppState>,
) -> Result<String, String> {
    let raw = sh(&state, &serial, &format!("settings get {} {}", sanitize(&namespace), sanitize(&key)))?;
    Ok(raw.trim().to_owned())
}

#[tauri::command(async)]
pub(crate) fn settings_put(
    serial: String,
    namespace: String,
    key: String,
    value: String,
    state: tauri::State<'_, AppState>,
) -> Result<String, String> {
    let ns = sanitize(&namespace);
    let name = sanitize(&key);
    let raw = sh(&state, &serial, &format!("settings put {ns} {name} {value}"))?;
    if raw.trim().is_empty() {
        Ok(format!("settings put aplicado: {ns}/{name} = {value}"))
    } else {
        Ok(raw.trim().to_owned())
    }
}
/* --------------------------------------------------- accessibility bridge */

pub(crate) fn extract_hierarchy_xml(raw: &str) -> Option<String> {
    let start = raw.find("<hierarchy")?;
    let tail = &raw[start..];
    if let Some(end_rel) = tail.rfind("</hierarchy>") {
        Some(tail[..end_rel + "</hierarchy>".len()].trim().to_owned())
    } else {
        Some(tail.trim().to_owned())
    }
}

/// Dumps the live window hierarchy in-memory via `uiautomator dump /dev/tty`
/// (zero `/sdcard` temp files!), falling back to a single compound `/sdcard`
/// dump only if an older image rejects `/dev/tty`.
#[tauri::command(async)]
pub(crate) fn a11y_dump(serial: String, _state: tauri::State<'_, AppState>) -> Result<String, String> {
    let tty_out = crate::adb_client::exec_shell(&serial, "uiautomator dump /dev/tty", 20_000)
        .unwrap_or_default();
    if let Some(xml) = extract_hierarchy_xml(&tty_out) {
        return Ok(xml);
    }
    let remote = "/sdcard/droiddock-a11y.xml";
    let fallback = crate::adb_client::exec_shell(
        &serial,
        &format!("rm -f {remote} && uiautomator dump {remote} && cat {remote}; rm -f {remote}"),
        25_000,
    )?;
    if let Some(xml) = extract_hierarchy_xml(&fallback) {
        return Ok(xml);
    }
    let head: String = if !tty_out.trim().is_empty() {
        tty_out.trim().chars().take(200).collect()
    } else {
        fallback.trim().chars().take(200).collect()
    };
    Err(format!(
        "uiautomator não devolveu uma hierarquia legível (saída: \"{head}\"). \
         Telas seguras e apps com FLAG_SECURE bloqueiam o dump."
    ))
}

/// Taps a physical coordinate. The accessibility view uses this for the
/// highlight-both-ways interaction: the UI says what it tapped and why.
#[tauri::command(async)]
pub(crate) fn a11y_tap(serial: String, x: i64, y: i64, state: tauri::State<'_, AppState>) -> Result<String, String> {
    let out = sh(&state, &serial, &format!("input tap {x} {y}"))?;
    Ok(if out.trim().is_empty() {
        format!("input tap {x} {y}")
    } else {
        out.trim().to_owned()
    })
}

/// One full-resolution screenshot as a data URL in memory (zero temp files!).
#[tauri::command(async)]
pub(crate) fn screen_data_url(serial: String, _state: tauri::State<'_, AppState>) -> Result<String, String> {
    let bytes = crate::adb_client::exec_bytes(&serial, "exec:screencap -p", 12_000)?;
    if bytes.len() < 8 {
        return Err("screencap não devolveu bytes: o dispositivo está offline ou sem permissão.".to_owned());
    }
    if bytes.len() > 24_000_000 {
        return Err(format!("screencap devolveu {} bytes, acima do limite de 24 MB.", bytes.len()));
    }
    let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Ok(format!("data:image/png;base64,{encoded}"))
}

/* --------------------------------------------------------------- adb info */

static ADB_VERSION_CACHE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

#[tauri::command(async)]
pub(crate) fn adb_server_version(state: tauri::State<'_, AppState>) -> Result<Value, String> {
    let path = crate::adb_exe(&state);
    if let Some(cached) = ADB_VERSION_CACHE.get() {
        return Ok(json!({ "version": cached, "path": path.display().to_string() }));
    }
    let raw = run_adb_with_timeout(&state, &["version"], SHORT)?;
    let version = raw
        .lines()
        .find_map(|line| line.split("version").nth(1))
        .map(|rest| rest.trim().to_owned())
        .unwrap_or_default();
    if !version.is_empty() {
        let _ = ADB_VERSION_CACHE.set(version.clone());
    }
    Ok(json!({ "version": version, "path": path.display().to_string() }))
}

/* ---------------------------------------------------------- logcat export */

#[tauri::command(async)]
pub(crate) fn logcat_export(lines: Vec<String>, name: String) -> Result<String, String> {
    if lines.is_empty() {
        return Err("Nada para exportar: o buffer de logcat está vazio.".to_owned());
    }
    let lower = name.to_ascii_lowercase();
    let keeps_extension = [".log", ".txt", ".json", ".xml", ".csv"]
        .iter()
        .any(|ext| lower.ends_with(ext));
    let mut file = sanitize(&name);
    if file.is_empty() {
        file = "logcat".to_owned();
    }
    if !keeps_extension {
        file.push_str(".log");
    }
    let dir = export_dir()?;
    let path = dir.join(format!("{}-{file}", stamp()));
    let mut body = lines.join("\n");
    body.push('\n');
    fs::write(&path, body.as_bytes())
        .map_err(|e| format!("Não foi possível gravar {}: {e}", path.display()))?;
    Ok(path.display().to_string())
}

/// Writes the app's own log buffer (scrcpy stdout/stderr, mirror lifecycle and
/// the other backend notices) to a file. The mirror timeout error tells the
/// user to consult these lines, so they have to be reachable as a file and not
/// only as a transient toast. Shares the export directory with the logcat
/// export so everything lands in Documents\DroidDock.
#[tauri::command(async)]
pub(crate) fn app_log_export(lines: Vec<String>, name: String) -> Result<String, String> {
    if lines.is_empty() {
        return Err("Nada para exportar: nenhum log do app foi registrado ainda.".to_owned());
    }
    let lower = name.to_ascii_lowercase();
    let keeps_extension = [".log", ".txt", ".json", ".csv"]
        .iter()
        .any(|ext| lower.ends_with(ext));
    let mut file = sanitize(&name);
    if file.is_empty() {
        file = "droiddock-app".to_owned();
    }
    if !keeps_extension {
        file.push_str(".log");
    }
    let dir = export_dir()?;
    let path = dir.join(format!("{}-{file}", stamp()));
    let mut body = lines.join("\n");
    body.push('\n');
    fs::write(&path, body.as_bytes())
        .map_err(|e| format!("Não foi possível gravar {}: {e}", path.display()))?;
    Ok(path.display().to_string())
}

/* ------------------------------------------------------- network throttle */

#[tauri::command(async)]
pub(crate) fn net_throttle(serial: String, profile: String, state: tauri::State<'_, AppState>) -> Result<String, String> {
    let key = profile.trim().to_ascii_lowercase();
    let (speed, delay, label) = match key.as_str() {
        "none" | "full" | "off" | "unthrottled" => ("full", "none", "sem throttling"),
        "gsm" | "2g" | "gprs" => ("gsm", "none", "GSM / 2G"),
        "edge" => ("edge", "none", "EDGE / 2.5G"),
        "umts" | "3g" => ("umts", "none", "UMTS / 3G"),
        "hsdpa" | "4g" => ("hsdpa", "none", "HSDPA / 4G"),
        "lte" | "5g" => ("lte", "none", "LTE / 5G"),
        other => {
            return Err(format!(
                "Perfil de rede desconhecido: \"{other}\". Use none, gsm, edge, umts, hsdpa ou lte."
            ))
        }
    };
    let speed_out = emu_ok(&state, &serial, &format!("network speed {speed}"))?;
    let delay_out = emu_ok(&state, &serial, &format!("network delay {delay}"))?;
    let mut message = format!("network speed {speed} + network delay {delay} — {label}");
    let echo = format!("{} {}", speed_out.trim(), delay_out.trim());
    if !echo.trim().is_empty() {
        message.push_str(&format!(" · {}", echo.trim()));
    }
    Ok(message)
}

/* ------------------------------------------------------------------ SDK catalog */

const SDK_LIST_TTL_NANOS: u128 = 120_000_000_000;

static SDK_LIST_CACHE: Mutex<Option<(u128, Result<String, String>)>> = Mutex::new(None);
/// Serializes `sdkmanager --list` so two concurrent `catalog_list` calls never spawn two JVMs.
static SDK_LIST_INFLIGHT: Mutex<()> = Mutex::new(());

fn cached_sdkmanager_list() -> Option<Result<String, String>> {
    let now = now_nanos();
    let guard = SDK_LIST_CACHE.lock().ok()?;
    let (at, cached) = guard.as_ref()?;
    (now.saturating_sub(*at) < SDK_LIST_TTL_NANOS).then(|| cached.clone())
}

/// `sdkmanager --list` is a multi-second call kept strictly inside `catalog_list`,
/// serialized behind `SDK_LIST_INFLIGHT` with a two-minute TTL cache.
fn sdkmanager_list() -> Result<String, String> {
    if let Some(hit) = cached_sdkmanager_list() {
        return hit;
    }
    let _inflight = SDK_LIST_INFLIGHT.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(hit) = cached_sdkmanager_list() {
        return hit;
    }
    let now = now_nanos();
    let result = (|| -> Result<String, String> {
        let root = sdk_root().ok_or_else(|| {
            "SDK do Android não encontrado. Defina ANDROID_HOME ou ANDROID_SDK_ROOT.".to_owned()
        })?;
        let tool = sdk_tool(&root, "sdkmanager").ok_or_else(|| {
            format!(
                "sdkmanager não encontrado em {} — instale o pacote \"cmdline-tools;latest\".",
                root.join("cmdline-tools").display()
            )
        })?;
        run_sdk_tool(&tool, &["--list"], SDK_LIST_TIMEOUT).map_err(|e| format!("sdkmanager --list falhou: {e}"))
    })();
    if let Ok(mut guard) = SDK_LIST_CACHE.lock() {
        *guard = Some((now, result.clone()));
    }
    result
}

fn parse_sys_image_path(path: &str) -> (String, String, String) {
    let parts: Vec<&str> = path.split(';').collect();
    let api = parts
        .get(1)
        .map(|value| value.trim_start_matches("android-").to_owned())
        .unwrap_or_default();
    let variant = parts.get(2).map(|value| (*value).to_owned()).unwrap_or_default();
    let abi = parts.get(3).map(|value| (*value).to_owned()).unwrap_or_default();
    (api, variant, abi)
}

fn dir_size(path: &Path) -> u64 {
    let mut total = 0u64;
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            total += dir_size(&entry.path());
        } else {
            total += meta.len();
        }
    }
    total
}

/// Parses the two tables of `sdkmanager --list` into one flat image list plus
/// the counters and filter facets the Catalog tab shows.
pub(crate) fn parse_catalog(text: &str) -> Value {
    let mut installed_rows: Vec<(String, String, String, String)> = Vec::new();
    let mut available_rows: Vec<(String, String, String)> = Vec::new();
    let mut bucket = 0u8;

    for raw in text.replace('\r', "\n").lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("installed packages") {
            bucket = 1;
            continue;
        }
        if lower.starts_with("available packages") {
            bucket = 2;
            continue;
        }
        if bucket == 0 || !line.contains('|') {
            continue;
        }
        let cols: Vec<String> = line.split('|').map(|col| col.trim().to_owned()).collect();
        if cols.len() < 3 {
            continue;
        }
        let path = cols[0].clone();
        if path.is_empty() || path.chars().all(|ch| ch == '-') {
            continue;
        }
        if bucket == 1 {
            let location = cols.get(3).cloned().unwrap_or_default();
            installed_rows.push((path, cols[1].clone(), cols[2].clone(), location));
        } else {
            available_rows.push((path, cols[1].clone(), cols[2].clone()));
        }
    }

    let root = sdk_root();
    let job = job_snapshot();
    let downloading = job
        .get("image")
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .to_owned();
    let job_running = job.get("running").and_then(|value| value.as_bool()).unwrap_or(false);

    let mut images: Vec<Value> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut installed_bytes = 0u64;

    for (path, _version, desc, location) in installed_rows {
        if !path.starts_with("system-images;") || !seen.insert(path.clone()) {
            continue;
        }
        let (api, variant, abi) = parse_sys_image_path(&path);
        let bytes = match root.as_ref() {
            Some(root) if !location.is_empty() => {
                let cleaned = location.replace('\\', "/");
                let full = root.join(cleaned.replace('/', std::path::MAIN_SEPARATOR_STR));
                dir_size(&full)
            }
            _ => 0,
        };
        installed_bytes += bytes;
        images.push(json!({
            "path": path, "api": api, "variant": variant, "abi": abi,
            "state": "installed", "bytes": bytes, "desc": desc
        }));
    }

    for (path, _version, desc) in available_rows {
        if !path.starts_with("system-images;") || !seen.insert(path.clone()) {
            continue;
        }
        let (api, variant, abi) = parse_sys_image_path(&path);
        images.push(json!({
            "path": path, "api": api, "variant": variant, "abi": abi,
            "state": "available", "bytes": 0, "desc": desc
        }));
    }

    if job_running && !downloading.is_empty() {
        if !seen.contains(&downloading) {
            let (api, variant, abi) = parse_sys_image_path(&downloading);
            images.push(json!({
                "path": downloading, "api": api, "variant": variant, "abi": abi,
                "state": "downloading", "bytes": 0, "desc": "download em andamento"
            }));
            seen.insert(downloading.clone());
        }
        for image in images.iter_mut() {
            if image.get("path").and_then(|value| value.as_str()) == Some(downloading.as_str()) {
                if let Some(object) = image.as_object_mut() {
                    object.insert("state".to_owned(), json!("downloading"));
                }
            }
        }
    }

    let mut available = 0usize;
    let mut installed = 0usize;
    for image in &images {
        if image.get("state").and_then(|value| value.as_str()) == Some("installed") {
            installed += 1;
        } else {
            available += 1;
        }
    }

    let facet = |key: &str| -> Vec<String> {
        let mut values: Vec<String> = Vec::new();
        for image in &images {
            if let Some(value) = image.get(key).and_then(|value| value.as_str()) {
                if !value.is_empty() && !values.iter().any(|existing| existing == value) {
                    values.push(value.to_owned());
                }
            }
        }
        values
    };

    let mut apis = facet("api");
    apis.sort_by_key(|api| api.parse::<u32>().unwrap_or(u32::MAX));
    let mut variant_names = facet("variant");
    variant_names.sort();
    let mut abis = facet("abi");
    abis.sort();

    json!({
        "available": available,
        "installed": installed,
        "variants": variant_names.len(),
        "installedBytes": installed_bytes,
        "apis": apis,
        "variantNames": variant_names,
        "abis": abis,
        "images": images,
        "command": "sdkmanager --list"
    })
}

#[tauri::command(async)]
pub(crate) fn catalog_list() -> Value {
    match sdkmanager_list() {
        Ok(text) => parse_catalog(&text),
        Err(err) => json!({
            "available": 0, "installed": 0, "variants": 0, "installedBytes": 0,
            "apis": [], "variantNames": [], "abis": [], "images": [],
            "parseError": err, "command": "sdkmanager --list"
        }),
    }
}
/* ------------------------------------------------------- catalog install */

fn parse_progress(line: &str) -> Option<u32> {
    let index = line.find('%')?;
    let digits: String = line[..index]
        .chars()
        .rev()
        .take_while(|ch| ch.is_ascii_digit())
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<u32>().ok().map(|value| value.min(100))
}

fn report_sdkmanager_line(line: &str) {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return;
    }
    let clipped: String = trimmed.chars().take(300).collect();
    if let Some(percent) = parse_progress(&clipped) {
        job_update(|job| {
            job.progress = percent;
            job.last_line = clipped.clone();
        });
        return;
    }
    job_update(|job| {
        if job.last_line != clipped {
            job.log.push(clipped.clone());
            if job.log.len() > 400 {
                let excess = job.log.len() - 400;
                job.log.drain(0..excess);
            }
        }
        job.last_line = clipped.clone();
    });
}

/// sdkmanager writes both its licence prompts and its progress bar to the same
/// stream, splitting on `\r`; read it in chunks so the Catalog tab can show the
/// real percentage while the download runs.
fn spawn_sdkmanager_reader<R: Read + Send + 'static>(source: R) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut reader = BufReader::new(source);
        let mut buffer = [0u8; 512];
        let mut pending = String::new();
        loop {
            match reader.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(count) => {
                    pending.push_str(&String::from_utf8_lossy(&buffer[..count]));
                    let mut parts: Vec<String> = pending
                        .split(|ch| ch == '\r' || ch == '\n')
                        .map(|part| part.trim().to_owned())
                        .collect();
                    let tail = if pending.ends_with('\r') || pending.ends_with('\n') {
                        String::new()
                    } else {
                        parts.pop().unwrap_or_default()
                    };
                    for line in parts.into_iter().filter(|line| !line.is_empty()) {
                        report_sdkmanager_line(&line);
                    }
                    pending = tail;
                }
            }
        }
        if !pending.trim().is_empty() {
            report_sdkmanager_line(pending.trim());
        }
    })
}

fn run_sdkmanager_install(tool: &Path, target: &str) -> Result<(), String> {
    let mut command = Command::new(tool);
    command.arg("--install").arg(target);
    no_window(&mut command);
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|e| format!("não foi possível iniciar sdkmanager: {e}"))?;
    let mut sink = child.stdin.take();
    if let Some(handle) = sink.as_mut() {
        // Licence prompts are answered up-front; the stream stays open so
        // sdkmanager never blocks waiting for a terminal that is not there.
        let _ = handle.write_all(&[b'y', b'\n'].repeat(40));
        let _ = handle.flush();
    }
    let out_handle = child.stdout.take().map(spawn_sdkmanager_reader);
    let err_handle = child.stderr.take().map(spawn_sdkmanager_reader);
    let status = child.wait();
    drop(sink);
    if let Some(handle) = out_handle {
        let _ = handle.join();
    }
    if let Some(handle) = err_handle {
        let _ = handle.join();
    }
    match status {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!("sdkmanager terminou com {status}")),
        Err(err) => Err(format!("falha ao aguardar sdkmanager: {err}")),
    }
}

#[tauri::command(async)]
pub(crate) fn catalog_install(image: String) -> Result<String, String> {
    let target = image.trim().to_owned();
    if target.is_empty() {
        return Err("Informe o pacote a instalar, por exemplo system-images;android-34;google_apis;x86_64.".to_owned());
    }
    let known = ["system-images;", "platforms;", "build-tools;", "emulator", "platform-tools", "cmdline-tools;"];
    if !known.iter().any(|prefix| target.starts_with(prefix)) {
        return Err(format!("\"{target}\" não parece um pacote do SDK do Android."));
    }
    if let Ok(guard) = CATALOG_JOB.lock() {
        if let Some(job) = guard.as_ref() {
            if job.running {
                return Err(format!("Já existe um download em andamento: {}.", job.image));
            }
        }
    }
    let root = sdk_root()
        .ok_or_else(|| "SDK do Android não encontrado. Defina ANDROID_HOME ou ANDROID_SDK_ROOT.".to_owned())?;
    let tool = sdk_tool(&root, "sdkmanager")
        .ok_or_else(|| format!("sdkmanager não encontrado em {}", root.join("cmdline-tools").display()))?;
    let label = target.clone();
    job_update(|job| {
        *job = InstallJob {
            running: true,
            image: label.clone(),
            progress: 0,
            last_line: "iniciando sdkmanager".to_owned(),
            finished: false,
            ok: false,
            log: vec![format!("$ sdkmanager --install {label}")],
        };
    });
    let job_target = target.clone();
    thread::spawn(move || {
        let outcome = run_sdkmanager_install(&tool, &job_target);
        if let Ok(mut guard) = SDK_LIST_CACHE.lock() {
            *guard = None;
        }
        match outcome {
            Ok(()) => job_update(|job| {
                job.running = false;
                job.finished = true;
                job.ok = true;
                job.progress = 100;
                job.last_line = format!("{job_target} instalado");
                job.log.push("OK: pacote instalado".to_owned());
            }),
            Err(err) => job_update(|job| {
                job.running = false;
                job.finished = true;
                job.ok = false;
                job.last_line = err.clone();
                job.log.push(format!("erro: {err}"));
            }),
        }
    });
    Ok(format!("Download de {target} iniciado via sdkmanager --install."))
}

#[tauri::command(async)]
pub(crate) fn catalog_install_status() -> Value {
    job_snapshot()
}

/* ------------------------------------------- 0-JVM Cold Start SDK Parsers */

fn xml_tag_text(block: &str, local_name: &str) -> String {
    for prefix in ["d:", ""] {
        let open = format!("<{prefix}{local_name}>");
        let close = format!("</{prefix}{local_name}>");
        if let Some(s) = block.find(&open) {
            let tail = &block[s + open.len()..];
            if let Some(e) = tail.find(&close) {
                return tail[..e].trim().to_owned();
            }
        }
    }
    String::new()
}

/// Extracts `<revision><major>X</major><minor>Y</minor><micro>Z</micro></revision>` from `package.xml`.
pub(crate) fn parse_package_xml_revision(xml: &str) -> Option<String> {
    let rev_start = xml.find("<revision>")?;
    let tail = &xml[rev_start..];
    let rev_end = tail.find("</revision>")?;
    let block = &tail[..rev_end];
    let major = xml_tag_text(block, "major");
    if major.is_empty() {
        return None;
    }
    let minor = xml_tag_text(block, "minor");
    let micro = xml_tag_text(block, "micro");
    let mut ver = major;
    if !minor.is_empty() {
        ver.push('.');
        ver.push_str(&minor);
        if !micro.is_empty() {
            ver.push('.');
            ver.push_str(&micro);
        }
    }
    Some(ver)
}

pub(crate) fn parse_package_xml_path(xml: &str) -> Option<String> {
    let idx = xml.find("<localPackage")?;
    let tail = &xml[idx..];
    let end = tail.find('>')?;
    let tag = &tail[..end];
    let p_idx = tag.find("path=\"")?;
    let after = &tag[p_idx + 6..];
    let q_end = after.find('"')?;
    let val = after[..q_end].trim();
    (!val.is_empty()).then(|| val.to_owned())
}

pub(crate) fn avd_home_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("ANDROID_AVD_HOME") {
        let p = PathBuf::from(dir);
        if p.exists() {
            return Some(p);
        }
    }
    if let Some(sdk_home) = std::env::var_os("ANDROID_SDK_HOME") {
        let p = PathBuf::from(&sdk_home).join(".android").join("avd");
        if p.exists() {
            return Some(p);
        }
        let direct = PathBuf::from(sdk_home).join("avd");
        if direct.exists() {
            return Some(direct);
        }
    }
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)?;
    Some(home.join(".android").join("avd"))
}

pub(crate) fn parse_avd_entry(
    name: &str,
    ini_text: &str,
    config_text: Option<&str>,
    fallback_avd_dir: &Path,
) -> crate::AvdInfo {
    let ini_map = parse_settings_kv(ini_text);
    let avd_path = ini_map
        .get("path")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| fallback_avd_dir.to_path_buf());
    let mut target = ini_map.get("target").cloned().unwrap_or_default();
    let mut device = String::new();
    let mut tag = String::new();
    let mut abi_type = String::new();

    if let Some(cfg_raw) = config_text {
        let cfg = parse_settings_kv(cfg_raw);
        let dev_name = cfg.get("hw.device.name").map(|s| s.as_str()).unwrap_or("");
        let dev_mfg = cfg
            .get("hw.device.manufacturer")
            .map(|s| s.as_str())
            .unwrap_or("");
        if !dev_name.is_empty() {
            if !dev_mfg.is_empty() && !dev_name.contains('(') {
                device = format!("{dev_name} ({dev_mfg})");
            } else {
                device = dev_name.to_owned();
            }
        }
        if let Some(sysdir) = cfg.get("image.sysdir.1") {
            let parts: Vec<&str> = sysdir
                .split(['\\', '/'])
                .filter(|seg| !seg.is_empty())
                .collect();
            // e.g. ["system-images", "android-35", "google_apis_playstore", "x86_64"]
            if let Some(pos) = parts.iter().position(|seg| *seg == "system-images") {
                if let Some(api_seg) = parts.get(pos + 1) {
                    if target.is_empty() {
                        target = (*api_seg).to_owned();
                    }
                }
                if let Some(var_seg) = parts.get(pos + 2) {
                    tag = (*var_seg).to_owned();
                }
                if let Some(abi_seg) = parts.get(pos + 3) {
                    abi_type = (*abi_seg).to_owned();
                }
            }
        }
        if tag.is_empty() {
            if let Some(t) = cfg.get("tag.id").filter(|v| !v.is_empty()) {
                tag = t.clone();
            }
        }
        if abi_type.is_empty() {
            abi_type = cfg
                .get("abi.type")
                .or_else(|| cfg.get("hw.cpu.arch"))
                .cloned()
                .unwrap_or_default();
        }
    }

    let abi = if !tag.is_empty() && !abi_type.is_empty() {
        format!("{tag}/{abi_type}")
    } else if !abi_type.is_empty() {
        abi_type
    } else {
        tag
    };

    if let Some(level) = target.strip_prefix("android-") {
        target = format!("Android API {level}");
    }

    crate::AvdInfo {
        name: name.to_owned(),
        device,
        target,
        abi,
        path: avd_path.display().to_string(),
    }
}

/// 0-JVM AVD discovery: reads `~/.android/avd/*.ini` + `<name>.avd/config.ini` in `< 1 ms`.
pub(crate) fn list_avds_native() -> Result<Vec<crate::AvdInfo>, String> {
    if sdk_root().is_none() {
        return Err("Android SDK nao encontrado (ANDROID_HOME/LOCALAPPDATA).".to_owned());
    }
    let Some(home) = avd_home_dir() else {
        return Ok(Vec::new());
    };
    if !home.exists() {
        return Ok(Vec::new());
    }
    let mut avds: Vec<crate::AvdInfo> = Vec::new();
    let entries = fs::read_dir(&home)
        .map_err(|e| format!("Nao foi possivel listar {}: {e}", home.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("ini") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let Ok(ini_text) = fs::read_to_string(&path) else {
            continue;
        };
        let fallback_dir = home.join(format!("{stem}.avd"));
        let ini_map = parse_settings_kv(&ini_text);
        let real_dir = ini_map
            .get("path")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| fallback_dir.clone());
        let config_text = fs::read_to_string(real_dir.join("config.ini")).ok();
        if config_text.is_none() && !real_dir.exists() {
            continue;
        }
        avds.push(parse_avd_entry(
            stem,
            &ini_text,
            config_text.as_deref(),
            &fallback_dir,
        ));
    }
    avds.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    Ok(avds)
}

pub(crate) fn parse_devices_xml(xml: &str) -> Vec<crate::DeviceProfile> {
    let mut out = Vec::new();
    for open_tag in ["<d:device>", "<device>"] {
        let close_tag = if open_tag.starts_with("<d:") {
            "</d:device>"
        } else {
            "</device>"
        };
        let mut rest = xml;
        while let Some(s) = rest.find(open_tag) {
            let after = &rest[s + open_tag.len()..];
            let Some(e) = after.find(close_tag) else {
                break;
            };
            let block = &after[..e];
            rest = &after[e + close_tag.len()..];
            let id = xml_tag_text(block, "id");
            let name = xml_tag_text(block, "name");
            if id.is_empty() || name.is_empty() {
                continue;
            }
            let oem = xml_tag_text(block, "manufacturer");
            let tag = xml_tag_text(block, "tag-id");
            let mut p = crate::DeviceProfile {
                id,
                name,
                oem: if oem.is_empty() { "Google".to_owned() } else { oem },
                tag,
                category: String::new(),
            };
            p.category = crate::profile_category(&p).to_owned();
            out.push(p);
        }
    }
    out
}

fn builtin_device_profiles() -> Vec<crate::DeviceProfile> {
    const BUILTINS: &[(&str, &str, &str, &str)] = &[
        ("pixel_9_pro_xl", "Pixel 9 Pro XL", "Google", ""),
        ("pixel_9_pro", "Pixel 9 Pro", "Google", ""),
        ("pixel_9", "Pixel 9", "Google", ""),
        ("pixel_9_pro_fold", "Pixel 9 Pro Fold", "Google", ""),
        ("pixel_8_pro", "Pixel 8 Pro", "Google", ""),
        ("pixel_8", "Pixel 8", "Google", ""),
        ("pixel_8a", "Pixel 8a", "Google", ""),
        ("pixel_7_pro", "Pixel 7 Pro", "Google", ""),
        ("pixel_7", "Pixel 7", "Google", ""),
        ("pixel_7a", "Pixel 7a", "Google", ""),
        ("pixel_6_pro", "Pixel 6 Pro", "Google", ""),
        ("pixel_6", "Pixel 6", "Google", ""),
        ("pixel_6a", "Pixel 6a", "Google", ""),
        ("pixel_5", "Pixel 5", "Google", ""),
        ("pixel_fold", "Pixel Fold", "Google", ""),
        ("medium_phone", "Medium Phone", "Generic", ""),
        ("small_phone", "Small Phone", "Generic", ""),
        ("pixel_tablet", "Pixel Tablet", "Google", ""),
        ("medium_tablet", "Medium Tablet", "Generic", ""),
        ("pixel_c", "Pixel C", "Google", ""),
        ("wearos_large_round", "Wear OS Large Round", "Google", "android-wear"),
        ("wearos_small_round", "Wear OS Small Round", "Google", "android-wear"),
        ("wearos_square", "Wear OS Square", "Google", "android-wear"),
        ("wearos_rect", "Wear OS Rectangular", "Google", "android-wear"),
        ("tv_4k", "Television (4K)", "Google", "android-tv"),
        ("tv_1080p", "Television (1080p)", "Google", "android-tv"),
        ("tv_720p", "Television (720p)", "Google", "android-tv"),
        ("automotive_1080p_landscape", "Automotive (1080p landscape)", "Google", "android-automotive"),
        ("automotive_1024p_landscape", "Automotive (1024p landscape)", "Google", "android-automotive"),
        ("desktop_medium", "Medium Desktop", "Google", "android-desktop"),
        ("desktop_large", "Large Desktop", "Google", "android-desktop"),
        ("desktop_small", "Small Desktop", "Google", "android-desktop"),
    ];
    BUILTINS
        .iter()
        .map(|(id, name, oem, tag)| {
            let mut p = crate::DeviceProfile {
                id: (*id).to_owned(),
                name: (*name).to_owned(),
                oem: (*oem).to_owned(),
                tag: (*tag).to_owned(),
                category: String::new(),
            };
            p.category = crate::profile_category(&p).to_owned();
            p
        })
        .collect()
}

/// 0-JVM device profile loader: reads local `devices.xml` files from the SDK and
/// `~/.android/devices.xml`, merged with standard `sdklib` device definitions.
pub(crate) fn list_device_profiles_native() -> Result<Vec<crate::DeviceProfile>, String> {
    let root = sdk_root().ok_or_else(|| "Android SDK nao encontrado.".to_owned())?;
    let mut profiles: Vec<crate::DeviceProfile> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    let mut xml_paths: Vec<PathBuf> = Vec::new();
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        xml_paths.push(PathBuf::from(home).join(".android").join("devices.xml"));
    }
    let sys_dir = root.join("system-images");
    if let Ok(apis) = fs::read_dir(&sys_dir) {
        for api in apis.flatten() {
            if let Ok(vars) = fs::read_dir(api.path()) {
                for var in vars.flatten() {
                    if let Ok(abis) = fs::read_dir(var.path()) {
                        for abi in abis.flatten() {
                            let candidate = abi.path().join("devices.xml");
                            if candidate.exists() {
                                xml_paths.push(candidate);
                            }
                        }
                    }
                }
            }
        }
    }

    for xml_path in xml_paths {
        if let Ok(raw) = fs::read_to_string(&xml_path) {
            for p in parse_devices_xml(&raw) {
                if seen.insert(p.id.to_lowercase()) {
                    profiles.push(p);
                }
            }
        }
    }

    for p in builtin_device_profiles() {
        if seen.insert(p.id.to_lowercase()) {
            profiles.push(p);
        }
    }
    Ok(profiles)
}

/// 0-JVM installed system-image scanner reading `system-images/*/*/*/package.xml`.
pub(crate) fn list_system_images_native() -> Result<Vec<String>, String> {
    let root = sdk_root().ok_or_else(|| "Android SDK nao encontrado.".to_owned())?;
    let dir = root.join("system-images");
    let mut images = Vec::new();
    let mut seen = HashSet::new();
    if let Ok(entries) = fs::read_dir(&dir) {
        for api in entries.flatten() {
            if let Ok(variants) = fs::read_dir(api.path()) {
                for variant in variants.flatten() {
                    if let Ok(abis) = fs::read_dir(variant.path()) {
                        for abi in abis.flatten() {
                            let abi_dir = abi.path();
                            let pkg_xml = abi_dir.join("package.xml");
                            let has_marker = pkg_xml.exists()
                                || abi_dir.join("source.properties").exists()
                                || abi_dir.join("system.img").exists();
                            if !has_marker {
                                continue;
                            }
                            let id = fs::read_to_string(&pkg_xml)
                                .ok()
                                .and_then(|xml| parse_package_xml_path(&xml))
                                .unwrap_or_else(|| {
                                    format!(
                                        "system-images;{};{};{}",
                                        api.file_name().to_string_lossy(),
                                        variant.file_name().to_string_lossy(),
                                        abi.file_name().to_string_lossy()
                                    )
                                });
                            if seen.insert(id.clone()) {
                                images.push(id);
                            }
                        }
                    }
                }
            }
        }
    }
    images.sort();
    Ok(images)
}

/* ---------------------------------------------------------- emulator info */

fn emulator_package_version(text: &str, wanted_bucket: u8) -> Option<String> {
    let mut bucket = 0u8;
    for raw in text.replace('\r', "\n").lines() {
        let line = raw.trim();
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("installed packages") {
            bucket = 1;
            continue;
        }
        if lower.starts_with("available packages") {
            bucket = 2;
            continue;
        }
        if bucket != wanted_bucket || !line.contains('|') {
            continue;
        }
        let cols: Vec<&str> = line.split('|').map(|col| col.trim()).collect();
        if cols.len() >= 2 && cols[0] == "emulator" {
            return Some(cols[1].to_owned());
        }
    }
    None
}

/// 0-JVM emulator metadata: reads `emulator/package.xml` and `emulator/source.properties`
/// directly from disk without spawning `sdkmanager.bat` or `emulator.exe`.
#[tauri::command(async)]
pub(crate) fn emulator_info() -> Value {
    let root = sdk_root();
    let path = root.as_ref().and_then(|root| sdk_tool(root, "emulator"));
    let installed = path.as_ref().map(|path| path.exists()).unwrap_or(false);
    let emu_dir = path
        .as_ref()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .or_else(|| root.as_ref().map(|r| r.join("emulator")));

    let pkg_xml_revision = emu_dir
        .as_ref()
        .map(|dir| dir.join("package.xml"))
        .and_then(|file| fs::read_to_string(file).ok())
        .and_then(|xml| parse_package_xml_revision(&xml))
        .unwrap_or_default();

    let property_revision = emu_dir
        .as_ref()
        .map(|dir| dir.join("source.properties"))
        .and_then(|file| fs::read_to_string(file).ok())
        .and_then(|text| {
            text.lines()
                .find_map(|line| line.strip_prefix("Pkg.Revision=").map(|value| value.trim().to_owned()))
        })
        .unwrap_or_default();

    // Only consult `SDK_LIST_CACHE` if `catalog_list` has ALREADY warmed it; never spawn a JVM here.
    let (available_version, installed_package) = match cached_sdkmanager_list() {
        Some(Ok(text)) => (
            emulator_package_version(&text, 2),
            emulator_package_version(&text, 1),
        ),
        _ => (None, None),
    };

    let local_rev = if !pkg_xml_revision.is_empty() {
        pkg_xml_revision
    } else {
        property_revision
    };

    let revision = installed_package.clone().unwrap_or_else(|| local_rev.clone());
    let version = if !local_rev.is_empty() {
        local_rev
    } else {
        revision.clone()
    };

    let note = if !installed {
        "emulator.exe não encontrado: instale o pacote \"emulator\" pelo Catalog.".to_owned()
    } else if let (Some(available), Some(have)) = (available_version.as_ref(), installed_package.as_ref()) {
        if available == have {
            format!("Atualizado: o pacote \"emulator\" {have} é a versão mais recente publicada pelo sdkmanager.")
        } else {
            format!("Atualização disponível: instalado {have}, disponível {available}.")
        }
    } else if !revision.is_empty() {
        format!("Android Emulator {revision} instalado localmente.")
    } else {
        "Android Emulator instalado localmente.".to_owned()
    };

    json!({
        "version": version,
        "path": path.as_ref().map(|path| path.display().to_string()).unwrap_or_default(),
        "revision": revision,
        "installed": installed,
        "note": note
    })
}

/* ------------------------------------------------------------- bug replay */

#[tauri::command(async)]
pub(crate) fn bug_capture(
    serial: String,
    seconds: u32,
    actions: Vec<String>,
    state: tauri::State<'_, AppState>,
) -> Result<Value, String> {
    let window = seconds.clamp(3, 180);
    let directory = export_dir()?;
    let stamp_value = stamp();
    let scratch = std::env::temp_dir().join(format!("droiddock-bug-{stamp_value}"));
    fs::create_dir_all(&scratch).map_err(|e| format!("não foi possível criar {}: {e}", scratch.display()))?;
    let remote = format!("/sdcard/droiddock-bug-{stamp_value}.mp4");
    let mut note = String::new();
    let mut members: Vec<String> = Vec::new();

    let video_path = scratch.join("video.mp4");
    let mut command = Command::new(crate::adb_exe(&state));
    command.args([
        "-s",
        serial.as_str(),
        "shell",
        "screenrecord",
        "--time-limit",
        &window.to_string(),
        remote.as_str(),
    ]);
    no_window(&mut command);
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    match command.spawn() {
        Ok(mut child) => {
            // `screenrecord` stops itself at `--time-limit` and only then writes
            // the mp4 trailer. Killing the adb client in that same second cut
            // the recording down to its header, so wait past the limit and reap
            // the process instead of shooting it.
            thread::sleep(Duration::from_secs(window as u64 + 3));
            if matches!(child.try_wait(), Ok(None)) {
                let _ = child.kill();
            }
            let _ = child.wait();
            let local = video_path.to_string_lossy().to_string();
            match run_adb_with_timeout(&state, &["-s", serial.as_str(), "pull", remote.as_str(), local.as_str()], LONG) {
                Ok(_) => {
                    let size = fs::metadata(&video_path).map(|meta| meta.len()).unwrap_or(0);
                    if size > MIN_VIDEO_BYTES {
                        members.push("video.mp4".to_owned());
                    } else {
                        note.push_str(&format!(
                            "o screenrecord devolveu um mp4 sem trailer ({size} bytes); o bundle seguiu sem o vídeo. "
                        ));
                        let _ = fs::remove_file(&video_path);
                    }
                }
                Err(err) => note.push_str(&format!("vídeo indisponível ({err}). ")),
            }
        }
        Err(err) => note.push_str(&format!("screenrecord não pôde ser iniciado ({err}). ")),
    }

    let logcat = match crate::adb_client::exec_shell(
        &serial,
        "logcat -d -v threadtime -t 4000",
        LOGCAT.as_millis() as u64,
    ) {
        Ok(text) => text,
        Err(err) => {
            note.push_str(&format!("logcat indisponível ({err}). "));
            String::new()
        }
    };

    let meta_blob = sh(
        &state,
        &serial,
        "getprop ro.product.model; echo ___DD_BUG___; getprop ro.build.version.sdk; echo ___DD_BUG___; (dumpsys activity activities | grep -E 'ResumedActivity|mResumedActivity' 2>/dev/null)",
    )
    .unwrap_or_default();
    let meta_parts: Vec<&str> = meta_blob.split("___DD_BUG___").collect();
    let model = meta_parts.first().copied().unwrap_or("").trim().to_owned();
    let sdk = meta_parts.get(1).copied().unwrap_or("").trim().to_owned();
    let top_activity = meta_parts
        .get(2)
        .and_then(|s| s.lines().find(|l| !l.trim().is_empty()))
        .map(|l| l.trim().to_owned())
        .unwrap_or_default();

    let timeline = json!({
        "serial": serial,
        "windowSeconds": window,
        "capturedAt": Local::now().to_rfc3339(),
        "actions": actions,
        "note": "Cada ação vem prefixada com a hora local em que foi disparada na interface do DroidDock."
    });
    // metadata.json must list what the archive really carries, so the decision
    // about the video taken above is reflected here instead of hard-coded.
    let mut declared: Vec<String> = members.clone();
    declared.push("logcat.txt".to_owned());
    declared.push("timeline.json".to_owned());
    declared.push("metadata.json".to_owned());
    let metadata = json!({
        "app": "DroidDock",
        "kind": "bug-replay",
        "serial": serial,
        "model": model.trim(),
        "sdk": sdk.trim(),
        "windowSeconds": window,
        "generatedAt": Local::now().to_rfc3339(),
        "topActivity": top_activity,
        "members": declared,
        "notes": note.trim(),
        "source": ["adb shell screenrecord", "adb logcat -d -v threadtime -t 4000", "UI action log"]
    });

    let mut archive = ZipBuilder::new();
    if video_path.exists() {
        match fs::read(&video_path) {
            Ok(bytes) => archive.add("video.mp4", &bytes),
            Err(err) => note.push_str(&format!("vídeo ilegível ({err}). ")),
        }
    }
    if logcat.trim().is_empty() {
        note.push_str("logcat vazio: o buffer do dispositivo não devolveu linhas. ");
        archive.add("logcat.txt", b"# logcat vazio no momento da captura\n");
        members.push("logcat.txt".to_owned());
    } else {
        archive.add("logcat.txt", logcat.as_bytes());
        members.push("logcat.txt".to_owned());
    }
    let timeline_text = serde_json::to_string_pretty(&timeline).unwrap_or_else(|_| "{}".to_owned());
    archive.add("timeline.json", timeline_text.as_bytes());
    members.push("timeline.json".to_owned());
    let metadata_text = serde_json::to_string_pretty(&metadata).unwrap_or_else(|_| "{}".to_owned());
    archive.add("metadata.json", metadata_text.as_bytes());
    members.push("metadata.json".to_owned());

    let (bytes, packed) = archive.finish();
    let packed_members = if packed.is_empty() { members.clone() } else { packed.clone() };
    let destination = directory.join(format!("bug-{stamp_value}.zip"));
    fs::write(&destination, &bytes)
        .map_err(|e| format!("não foi possível gravar {}: {e}", destination.display()))?;

    let _ = crate::adb_client::exec_shell(&serial, &format!("rm -f {}", sq(&remote)), 10_000);
    let _ = fs::remove_dir_all(&scratch);

    Ok(json!({
        "path": destination.display().to_string(),
        "members": packed_members,
        "seconds": window,
        "bytes": bytes.len(),
        "note": note.trim().to_owned()
    }))
}
// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------
//
// Only the pure parsers are covered here. Anything that needs a live device
// (`sh`, `emu`, the install job) is exercised from the running app instead of
// being faked with a fixture that would prove nothing.

#[cfg(test)]
mod tests {
    use super::*;

    fn system_image(api: u32, variant: &str, abi: &str) -> String {
        format!("  system-images;android-{api};{variant};{abi} | {api} | {variant} {abi} system image\n")
    }

    /// The Catalog tab is only trustworthy if it survives a real sdkmanager
    /// listing, so the fixture is generated across every API level, variant and
    /// ABI shape the tool actually prints.
    #[test]
    fn parse_catalog_reads_more_than_a_hundred_images() {
        let mut text = String::new();
        text.push_str("Installed packages:\n");
        text.push_str("  Path | Version | Description | Location\n");
        text.push_str("  ------- | ------- | ------- | -------\n");
        text.push_str("  build-tools;34.0.0 | 34.0.0 | Android SDK Build-Tools 34 | build-tools\\34.0.0\n");
        text.push_str("  emulator | 35.1.4 | Android Emulator | emulator\n");
        text.push_str(
            "  system-images;android-34;google_apis;x86_64 | 14 | Google APIs Intel x86_64 Atom System Image | system-images\\android-34\\google_apis\\x86_64\n",
        );
        text.push_str("\nAvailable Packages:\n");
        text.push_str("  Path | Version | Description\n");
        text.push_str("  ------- | ------- | -------\n");
        for api in 19u32..=35 {
            for variant in ["default", "google_apis", "google_apis_playstore"] {
                for abi in ["arm64-v8a", "x86_64"] {
                    text.push_str(&system_image(api, variant, abi));
                }
            }
        }

        let value = parse_catalog(&text);
        let images = value.get("images").and_then(|value| value.as_array()).expect("lista de imagens");
        assert!(images.len() > 100, "esperava mais de 100 imagens, veio {}", images.len());
        assert_eq!(value.get("installed").and_then(|value| value.as_u64()), Some(1));
        assert_eq!(value.get("variants").and_then(|value| value.as_u64()), Some(3));
        assert!(value.get("apis").and_then(|value| value.as_array()).map(|list| list.len()).unwrap_or(0) >= 17);

        let installed = images
            .iter()
            .find(|image| image.get("state").and_then(|value| value.as_str()) == Some("installed"))
            .expect("imagem instalada");
        assert_eq!(installed.get("api").and_then(|value| value.as_str()), Some("34"));
        assert_eq!(installed.get("variant").and_then(|value| value.as_str()), Some("google_apis"));
        assert_eq!(installed.get("abi").and_then(|value| value.as_str()), Some("x86_64"));

        let abis = value.get("abis").and_then(|value| value.as_array()).expect("abis");
        assert_eq!(abis.len(), 2, "abis distintas esperadas: {abis:?}");
        assert!(abis.iter().any(|abi| abi.as_str() == Some("arm64-v8a")));
        assert!(abis.iter().any(|abi| abi.as_str() == Some("x86_64")));

        // Non system-image rows (build-tools, emulator) must never leak in.
        assert!(!images.iter().any(|image| image
            .get("path")
            .and_then(|value| value.as_str())
            .map(|path| path == "emulator" || path.starts_with("build-tools"))
            .unwrap_or(false)));
    }

    #[test]
    fn parse_catalog_ignores_progress_noise() {
        let text = "Installed packages:\r  Path | Version | Description | Location\r  ------- | ------- | ------- | -------\r  platform-tools | 35.0.2 | Android SDK Platform-Tools | platform-tools\r\rAvailable Packages:\r[==========>     ] 92% Downloading\r  system-images;android-35;google_apis;x86_64 | 35 | Google APIs Intel x86_64\r";
        let value = parse_catalog(text);
        assert_eq!(value.get("installed").and_then(|value| value.as_u64()), Some(0));
        let images = value.get("images").and_then(|value| value.as_array()).expect("imagens");
        let android35 = images
            .iter()
            .find(|image| image.get("path").and_then(|value| value.as_str()) == Some("system-images;android-35;google_apis;x86_64"))
            .expect("imagem android-35");
        assert_eq!(android35.get("api").and_then(|value| value.as_str()), Some("35"));
        assert!(!images.iter().any(|image| image
            .get("path")
            .and_then(|value| value.as_str())
            .map(|path| path == "platform-tools")
            .unwrap_or(false)));
    }

    #[test]
    fn parse_sys_image_path_splits_android_api() {
        let (api, variant, abi) = parse_sys_image_path("system-images;android-34;google_apis_playstore;arm64-v8a");
        assert_eq!(api, "34");
        assert_eq!(variant, "google_apis_playstore");
        assert_eq!(abi, "arm64-v8a");
    }

    #[test]
    fn parse_progress_reads_sdkmanager_bars() {
        assert_eq!(parse_progress("[========>      ] 45% Downloading"), Some(45));
        assert_eq!(parse_progress("100% Unzipping... package"), Some(100));
        assert_eq!(parse_progress("Warning: package not found"), None);
        assert_eq!(parse_progress("  7%"), Some(7));
        assert_eq!(parse_progress("500% nonsense"), Some(100));
    }

    #[test]
    fn parse_snapshot_names_keeps_real_entries() {
        let raw = "OK\n  default_boot\n  clean_state\n";
        let names = parse_snapshot_names(raw);
        assert_eq!(names.len(), 2, "esperava dois snapshots, veio {names:?}");
        assert!(names.contains(&"default_boot".to_owned()));
        assert!(names.contains(&"clean_state".to_owned()));
    }

    /// The shape this emulator actually prints: a banner, a column header and a
    /// row whose name is not the last token. The header used to be read as a
    /// snapshot ("CLOCK") while the real entry was dropped.
    #[test]
    fn parse_snapshot_names_reads_the_emulator_table() {
        let raw = "\
List of snapshots present on all disks:

ID        TAG                 VM SIZE                DATE       VM CLOCK

--        default_boot           393M 2026-09-21 18:32:34   19:01:30.859

OK
";
        let names = parse_snapshot_names(raw);
        assert_eq!(names, vec!["default_boot".to_owned()], "veio {names:?}");
    }

    #[test]
    fn parse_gfxinfo_aggregates_every_pid() {
        let text = "\
Applications Graphics Acceleration Info:
** Graphics info for pid 100 [com.example.one] **
Total frames rendered: 60
Janky frames: 6
50th percentile: 8ms
90th percentile: 16ms
99th percentile: 32ms

** Graphics info for pid 200 [com.example.two] **
Total frames rendered: 40
Janky frames: 2
50th percentile: 5ms
90th percentile: 9ms
99th percentile: 12ms
";
        let (total, janky, p50, p90, p99, _package) = parse_gfxinfo(text);
        assert_eq!(total, 100, "frames somados de todos os pids");
        assert_eq!(janky, 8, "frames com jank somados de todos os pids");
        assert!(p50 <= p90 && p90 <= p99, "percentis fora de ordem: {p50} {p90} {p99}");
        assert!(p99 > 0.0, "percentil 99 zerado");
    }

    #[test]
    fn parse_cpuinfo_reads_total_and_processes() {
        let text = "\
Load: 2.11 / 1.94 / 1.71
CPU usage from 1000ms to 0ms ago (2026-01-01 00:00:00.000):
  12% 1234/com.example.app: 8% user + 4% kernel
  3% 999/system_server: 2% user + 1% kernel
  85% TOTAL: 70% user + 15% kernel
";
        let (total, rows) = parse_cpuinfo(text);
        assert!(total > 0.0, "total de CPU não detectado: {total}");
        assert!(!rows.is_empty(), "nenhum processo agregado");
        assert!(rows.iter().any(|(name, _)| name.contains("example") || name.contains("system_server")));
    }

    #[test]
    fn parse_meminfo_reads_pss_rows() {
        let text = "\
Total PSS by process:
    208,520K: com.example.app (pid 12)
    120000K: com.example.plain (pid 7)
     40000K: system_server (pid 583)
Total PSS: 999999 (nao e uma linha de processo)
   123456: com.example.unitless (pid 9)
Total PSS by OOM adjustment:
";
        let rows = parse_meminfo(text);
        assert!(
            rows.iter().any(|(name, kb)| name == "com.example.app" && *kb == 208_520),
            "linha PSS real (com separador de milhar) não interpretada: {rows:?}"
        );
        assert!(
            rows.iter().any(|(name, kb)| name == "com.example.plain" && *kb == 120_000),
            "linha PSS sem separador não interpretada: {rows:?}"
        );
        assert_eq!(
            rows.len(),
            3,
            "linha sem unidade de kilobyte foi interpretada como PSS: {rows:?}"
        );
    }

    #[test]
    fn parse_meminfo_keeps_descending_order() {
        let text = "\
    120000K: com.example.small (pid 7)
    208,520K: com.example.big (pid 12)
     40000K: com.example.tiny (pid 583)
";
        let rows = parse_meminfo(text);
        assert_eq!(rows.first().map(|(name, _)| name.as_str()), Some("com.example.big"));
        assert!(
            rows.windows(2).all(|pair| pair[0].1 >= pair[1].1),
            "linhas PSS fora de ordem decrescente: {rows:?}"
        );
    }

    #[test]
    fn parse_meminfo_skips_names_with_spaces_and_accepts_the_kb_unit() {
        let text = "\
    12,345 kB: com.example.kb (pid 3)
    9,000K: com.example spaced (pid 4)
     1,024K: com.example.small (pid 5)
";
        let rows = parse_meminfo(text);
        assert!(
            rows.iter().any(|(name, kb)| name == "com.example.kb" && *kb == 12_345),
            "unidade kB não interpretada: {rows:?}"
        );
        assert!(
            !rows.iter().any(|(name, _)| name.contains("spaced")),
            "nome com espaço foi aceito: {rows:?}"
        );
        assert_eq!(rows.len(), 2, "linhas inesperadas: {rows:?}");
    }

    #[test]
    fn parse_meminfo_totals_reads_proc_meminfo() {
        let text = "\
MemTotal:        4000000 kB
MemFree:         1000000 kB
MemAvailable:    2000000 kB
";
        let (total, free) = parse_meminfo_totals(text);
        assert!(free > 0, "memória livre lida como zero");
        assert!(total > free, "memória total ({total}) não é maior que a livre ({free})");
    }

    #[test]
    fn parse_catalog_marks_the_running_download() {
        job_update(|job| {
            *job = InstallJob {
                running: true,
                image: "system-images;android-15;google_apis;x86_64".to_owned(),
                last_line: "preparando".to_owned(),
                ..InstallJob::default()
            };
        });
        let text = "\
Available Packages:
  Path | Version | Description
  ------- | ------- | -------
  system-images;android-15;google_apis;x86_64 | 35 | Google APIs Intel x86_64
";
        let value = parse_catalog(text);
        let state = value
            .get("images")
            .and_then(|value| value.as_array())
            .and_then(|list| list.first())
            .and_then(|image| image.get("state"))
            .and_then(|value| value.as_str());
        assert_eq!(state, Some("downloading"));
        job_update(|job| *job = InstallJob::default());
    }
}

#[cfg(test)]
mod package_line_tests {
    use super::parse_package_line;

    /// Android 11+ stores the APK under `/data/app/~~<hash>==/<pkg>-<hash>==/`, so a
    /// split at the first `=` returns a path fragment instead of the package name.
    #[test]
    fn package_names_survive_the_android_11_apk_path() {
        let line = "package:/data/app/~~k1AA==/com.android.chrome-mOYmanAHhYEOUbtSDOW_Qw==/base.apk=com.android.chrome";
        assert_eq!(
            parse_package_line(line),
            Some((
                "/data/app/~~k1AA==/com.android.chrome-mOYmanAHhYEOUbtSDOW_Qw==/base.apk",
                "com.android.chrome"
            ))
        );
    }

    /// `--show-versioncode` appends ` versionCode:<n>` after the package name.
    #[test]
    fn version_code_stays_out_of_the_package_name() {
        let line = "package:/system/priv-app/Foo/Foo.apk=com.example.foo versionCode:12";
        let (path, tail) = parse_package_line(line).expect("package line");
        assert_eq!(path, "/system/priv-app/Foo/Foo.apk");
        assert_eq!(tail.split_whitespace().next(), Some("com.example.foo"));
    }

    #[test]
    fn lines_without_a_separator_are_ignored() {
        assert_eq!(parse_package_line("package:com.android.chrome"), None);
        assert_eq!(parse_package_line("noise"), None);
    }

    /// Real `cmd wifi status` output from emulator-5554: the SSID lives inside
    /// the WifiInfo line, not at the start of one.
    #[test]
    fn wifi_ssid_is_read_from_the_wifi_info_line() {
        let status = "Wifi is enabled\n\
==== Primary ClientModeManager instance ====\n\
Wifi is connected to \"AndroidWifi\"\n\
WifiInfo: SSID: \"AndroidWifi\", BSSID: 00:13:10:85:fe:01, MAC: 02:15:b2:00:00:00, IP: /10.0.2.16\n\
successfulTxPackets: 42969";
        assert_eq!(super::wifi_ssid_from_status(status), Some("AndroidWifi".to_owned()));
        // wifi off / no network must not invent a name
        assert_eq!(super::wifi_ssid_from_status("Wifi is disabled"), None);
        assert_eq!(super::wifi_ssid_from_status("WifiInfo: SSID: <unknown ssid>, BSSID: none"), None);
    }

    #[test]
    fn zero_jvm_avd_and_package_xml_parsers_extract_metadata() {
        let ini = "avd.ini.encoding=UTF-8\npath=C:\\Users\\Dev\\.android\\avd\\Pixel_8_API_35.avd\ntarget=android-35\n";
        let cfg = "\
hw.device.name=pixel_8
hw.device.manufacturer=Google
image.sysdir.1=system-images\\android-35\\google_apis_playstore\\x86_64\\
abi.type=x86_64
";
        let avd = super::parse_avd_entry(
            "Pixel_8_API_35",
            ini,
            Some(cfg),
            std::path::Path::new("C:\\fallback"),
        );
        assert_eq!(avd.name, "Pixel_8_API_35");
        assert_eq!(avd.device, "pixel_8 (Google)");
        assert_eq!(avd.target, "Android API 35");
        assert_eq!(avd.abi, "google_apis_playstore/x86_64");

        let pkg_xml = r#"<?xml version="1.0"?><ns2:repository><localPackage path="emulator"><revision><major>35</major><minor>2</minor><micro>10</micro></revision></localPackage></ns2:repository>"#;
        assert_eq!(
            super::parse_package_xml_revision(pkg_xml).as_deref(),
            Some("35.2.10")
        );
        assert_eq!(
            super::parse_package_xml_path(pkg_xml).as_deref(),
            Some("emulator")
        );

        let dev_xml = r#"<d:devices><d:device><d:name>Automotive 1408p</d:name><d:id>automotive_1408p</d:id><d:manufacturer>Google</d:manufacturer><d:tag-id>android-automotive</d:tag-id></d:device></d:devices>"#;
        let parsed = super::parse_devices_xml(dev_xml);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].id, "automotive_1408p");
        assert_eq!(parsed[0].category, "Automotive");
    }

    #[test]
    fn extracts_hierarchy_xml_from_tty_and_parses_top_output() {
        let noisy = "WARNING: linker\n<?xml version='1.0'?><hierarchy rotation=\"0\"><node text=\"Hi\" /></hierarchy>UI hierchary dumped to: /dev/tty\n";
        let xml = super::extract_hierarchy_xml(noisy).expect("xml");
        assert!(xml.starts_with("<hierarchy"));
        assert!(xml.ends_with("</hierarchy>"));

        let top = "\
Tasks: 210 total,   2 running
  Mem:  3980000K total
400%cpu  60%user   0%nice  40%sys 300%idle   0%iow   0%irq   0%sirq   0%host
  PID USER         PR  NI VIRT  RES  SHR S[%CPU] %MEM     TIME+ ARGS
 1842 u0_a190      10 -10  15G 210M 140M S 44.0   5.3   0:12.34 com.example.app
  980 system       18  -2  14G 320M 210M S 16.0   8.1   1:05.11 system_server
";
        let (cpu, rows) = super::parse_top_output(top);
        assert!((cpu - 25.0).abs() < 0.1, "cpu={cpu}");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].0, "com.example.app");
        assert_eq!(rows[0].2, "210 MB");
    }
}