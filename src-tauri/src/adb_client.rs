//! Native Rust ADB Smart-Socket Client (`127.0.0.1:5037`).
//!
//! Speaks the ADB server TCP wire protocol directly (`{:04x}<payload>` -> `OKAY`
//! or `FAIL` + 4-hex error length) so device shell commands, binary `exec:`
//! streams (`screencap -p`), and real-time `host:track-devices-l` notifications
//! run in ~2–5 ms without `CreateProcessW("adb.exe")` or `%TEMP%` files.

use crate::Device;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const ADB_HOST_PORT: u16 = 5037;
const MAX_STREAM_BYTES: usize = 64 * 1024 * 1024;
const START_COOLDOWN: Duration = Duration::from_secs(4);

static ADB_EXE_PATH: OnceLock<PathBuf> = OnceLock::new();
static LAST_SERVER_START: Mutex<Option<Instant>> = Mutex::new(None);

pub(crate) fn init_adb_path(path: PathBuf) {
    let _ = ADB_EXE_PATH.set(path);
}

fn resolve_adb_exe() -> Option<PathBuf> {
    if let Some(path) = ADB_EXE_PATH.get() {
        return Some(path.clone());
    }
    if let Ok(cwd) = std::env::current_dir() {
        for candidate in [
            cwd.join("scrcpy-win64-v4.1").join("adb.exe"),
            cwd.join("..").join("scrcpy-win64-v4.1").join("adb.exe"),
        ] {
            if candidate.exists() {
                return Some(candidate);
            }
        }
    }
    None
}

fn adb_addr() -> SocketAddr {
    SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, ADB_HOST_PORT))
}

#[cfg(target_os = "windows")]
fn apply_no_window(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    let _ = cmd.creation_flags(0x0800_0000);
}

#[cfg(not(target_os = "windows"))]
fn apply_no_window(_cmd: &mut Command) {}

/// Starts the ADB server (`adb start-server`) at most once per cooldown window
/// when `127.0.0.1:5037` refuses a connection.
fn try_start_adb_server() {
    if let Ok(mut guard) = LAST_SERVER_START.lock() {
        if let Some(prev) = *guard {
            if prev.elapsed() < START_COOLDOWN {
                return;
            }
        }
        *guard = Some(Instant::now());
    }
    let Some(adb) = resolve_adb_exe() else {
        return;
    };
    let mut cmd = Command::new(&adb);
    cmd.arg("start-server")
        .env("ADB_MDNS_OPENSCREEN", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(dir) = adb.parent() {
        cmd.current_dir(dir);
    }
    apply_no_window(&mut cmd);
    if let Ok(mut child) = cmd.spawn() {
        let deadline = Instant::now() + Duration::from_secs(6);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                Ok(None) => thread::sleep(Duration::from_millis(20)),
                Err(_) => break,
            }
        }
    }
}

/// Encodes an ADB smart-socket request frame: 4 lowercase hex length digits + UTF-8 payload.
pub(crate) fn encode_packet(payload: &str) -> Result<Vec<u8>, String> {
    let bytes = payload.as_bytes();
    if bytes.len() > 0xffff {
        return Err(format!("comando ADB excede 65535 bytes ({} bytes)", bytes.len()));
    }
    let mut frame = Vec::with_capacity(4 + bytes.len());
    frame.extend_from_slice(format!("{:04x}", bytes.len()).as_bytes());
    frame.extend_from_slice(bytes);
    Ok(frame)
}

fn normalize_service(service: &str) -> String {
    if service.starts_with("exec:")
        || service.starts_with("shell:")
        || service.starts_with("abb:")
        || service.starts_with("abb_exec:")
        || service.starts_with("sync:")
        || service.starts_with("localabstract:")
        || service.starts_with("tcp:")
    {
        service.to_owned()
    } else {
        format!("exec:{service}")
    }
}

fn connect_sync_at(addr: SocketAddr, timeout: Duration, allow_start: bool) -> Result<TcpStream, String> {
    let connect_budget = timeout.min(Duration::from_millis(1200)).max(Duration::from_millis(250));
    match TcpStream::connect_timeout(&addr, connect_budget) {
        Ok(stream) => {
            let _ = stream.set_nodelay(true);
            let _ = stream.set_read_timeout(Some(timeout));
            let _ = stream.set_write_timeout(Some(timeout));
            Ok(stream)
        }
        Err(first_err) => {
            if !allow_start {
                return Err(format!("nao foi possivel conectar ao servidor ADB em {addr}: {first_err}"));
            }
            try_start_adb_server();
            let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2))
                .map_err(|e| format!("servidor ADB indisponivel em {addr} ({first_err}; apos start-server: {e})"))?;
            let _ = stream.set_nodelay(true);
            let _ = stream.set_read_timeout(Some(timeout));
            let _ = stream.set_write_timeout(Some(timeout));
            Ok(stream)
        }
    }
}

pub(crate) fn send_request_sync(stream: &mut TcpStream, payload: &str) -> Result<(), String> {
    let frame = encode_packet(payload)?;
    stream
        .write_all(&frame)
        .map_err(|e| format!("falha ao enviar '{payload}' ao ADB: {e}"))?;
    stream
        .flush()
        .map_err(|e| format!("falha no flush ADB: {e}"))?;

    let mut status = [0u8; 4];
    stream
        .read_exact(&mut status)
        .map_err(|e| format!("ADB fechou sem responder a '{payload}': {e}"))?;
    match &status {
        b"OKAY" => Ok(()),
        b"FAIL" => {
            let mut len_hex = [0u8; 4];
            if stream.read_exact(&mut len_hex).is_ok() {
                if let Ok(hex_str) = std::str::from_utf8(&len_hex) {
                    if let Ok(len) = usize::from_str_radix(hex_str, 16) {
                        let mut msg = vec![0u8; len.min(8192)];
                        if stream.read_exact(&mut msg).is_ok() {
                            let detail = String::from_utf8_lossy(&msg).trim().to_owned();
                            return Err(if detail.is_empty() {
                                format!("ADB recusou '{payload}'")
                            } else {
                                detail
                            });
                        }
                    }
                }
            }
            let mut rest = Vec::new();
            let _ = stream.take(1024).read_to_end(&mut rest);
            let detail = String::from_utf8_lossy(&rest).trim().to_owned();
            Err(if detail.is_empty() {
                format!("ADB recusou '{payload}'")
            } else {
                detail
            })
        }
        other => Err(format!(
            "resposta inesperada do protocolo ADB para '{payload}': {}",
            String::from_utf8_lossy(other)
        )),
    }
}

pub(crate) fn read_length_prefixed_sync(stream: &mut TcpStream) -> Result<String, String> {
    let mut len_hex = [0u8; 4];
    stream
        .read_exact(&mut len_hex)
        .map_err(|e| format!("falha ao ler tamanho da resposta ADB: {e}"))?;
    let hex_str = std::str::from_utf8(&len_hex)
        .map_err(|_| format!("tamanho hexadecimal ADB invalido: {:?}", len_hex))?;
    let len = usize::from_str_radix(hex_str, 16)
        .map_err(|_| format!("tamanho hexadecimal ADB invalido: '{hex_str}'"))?;
    if len == 0 {
        return Ok(String::new());
    }
    if len > MAX_STREAM_BYTES {
        return Err(format!("resposta ADB grande demais: {len} bytes"));
    }
    let mut buf = vec![0u8; len];
    stream
        .read_exact(&mut buf)
        .map_err(|e| format!("falha ao ler payload ADB ({len} bytes): {e}"))?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// Runs a `host:*` query against `127.0.0.1:5037` (e.g. `"host:devices-l"`, `"host:version"`).
pub(crate) fn host_query(service: &str, timeout: Duration) -> Result<String, String> {
    host_query_at(adb_addr(), service, timeout, true)
}

fn host_query_at(
    addr: SocketAddr,
    service: &str,
    timeout: Duration,
    allow_start: bool,
) -> Result<String, String> {
    let mut stream = connect_sync_at(addr, timeout, allow_start)?;
    send_request_sync(&mut stream, service)?;
    read_length_prefixed_sync(&mut stream)
}

/// Parses both `adb devices -l` CLI output (with `"List of devices attached"` header)
/// and raw `host:devices-l` / `host:track-devices-l` smart-socket payloads.
pub(crate) fn parse_device_lines(raw: &str) -> Vec<Device> {
    raw.lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty()
                || trimmed.starts_with("List of devices")
                || trimmed.starts_with('*')
                || trimmed.starts_with("adb server")
            {
                return None;
            }
            let cols: Vec<&str> = trimmed.split_whitespace().collect();
            if cols.len() < 2 {
                return None;
            }
            let mut props = HashMap::new();
            for col in cols.iter().skip(2) {
                if let Some((key, value)) = col.split_once(':') {
                    props.insert(key, value);
                }
            }
            let is_wifi = cols[0].contains(':');
            Some(Device {
                serial: cols[0].to_owned(),
                state: cols[1].to_owned(),
                model: props
                    .get("model")
                    .map(|v| v.replace('_', " "))
                    .unwrap_or_else(|| "Android device".to_owned()),
                transport: if is_wifi {
                    "Wi-Fi".to_owned()
                } else {
                    "USB".to_owned()
                },
            })
        })
        .collect()
}

pub(crate) fn list_devices_fast(timeout: Duration) -> Result<Vec<Device>, String> {
    let raw = host_query("host:devices-l", timeout)?;
    Ok(parse_device_lines(&raw))
}

/// Executes a binary service (`exec:...` or `shell:...`) on `serial` over ADB smart-socket.
pub(crate) fn exec_bytes(serial: &str, service: &str, timeout_ms: u64) -> Result<Vec<u8>, String> {
    exec_bytes_at(adb_addr(), serial, service, timeout_ms, true)
}

fn exec_bytes_at(
    addr: SocketAddr,
    serial: &str,
    service: &str,
    timeout_ms: u64,
    allow_start: bool,
) -> Result<Vec<u8>, String> {
    let serial = serial.trim();
    if serial.is_empty() {
        return Err("serial ADB vazio".to_owned());
    }
    let timeout = Duration::from_millis(timeout_ms.max(500));
    let mut stream = connect_sync_at(addr, timeout, allow_start)?;
    send_request_sync(&mut stream, &format!("host:transport:{serial}"))?;
    let normalized = normalize_service(service);
    send_request_sync(&mut stream, &normalized)?;

    let deadline = Instant::now() + timeout;
    let mut out = Vec::with_capacity(8192);
    let mut chunk = vec![0u8; 32 * 1024];
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err(format!(
                "ADB excedeu o tempo limite de {} ms em '{normalized}' ({serial})",
                timeout.as_millis()
            ));
        }
        let remaining = deadline.saturating_duration_since(now);
        let _ = stream.set_read_timeout(Some(remaining));
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if out.len() + n > MAX_STREAM_BYTES {
                    return Err(format!(
                        "saida de '{normalized}' excedeu o limite de {} MB",
                        MAX_STREAM_BYTES / (1024 * 1024)
                    ));
                }
                out.extend_from_slice(&chunk[..n]);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                return Err(format!(
                    "falha de leitura ADB em '{normalized}' ({serial}): {e}"
                ))
            }
        }
    }
    Ok(out)
}

/// Executes an on-device shell command via `host:transport:<serial>` + `shell:<cmd>`.
pub(crate) fn exec_shell(serial: &str, cmd: &str, timeout_ms: u64) -> Result<String, String> {
    let bytes = exec_bytes(serial, &format!("shell:{cmd}"), timeout_ms)?;
    let text = String::from_utf8_lossy(&bytes);
    if text.contains('\r') {
        Ok(text.replace("\r\n", "\n").trim().to_owned())
    } else {
        Ok(text.trim().to_owned())
    }
}

// ---------------------------------------------------------------------------
// Async Smart-Socket Helpers (used by `mirror_stream` on Tokio)
// ---------------------------------------------------------------------------

async fn connect_async(timeout: Duration) -> Result<tokio::net::TcpStream, String> {
    let addr = adb_addr();
    let connect_budget = timeout.min(Duration::from_millis(1200)).max(Duration::from_millis(250));
    match tokio::time::timeout(connect_budget, tokio::net::TcpStream::connect(addr)).await {
        Ok(Ok(stream)) => {
            let _ = stream.set_nodelay(true);
            Ok(stream)
        }
        first => {
            tokio::task::spawn_blocking(try_start_adb_server)
                .await
                .ok();
            let stream = tokio::time::timeout(
                Duration::from_secs(2),
                tokio::net::TcpStream::connect(addr),
            )
            .await
            .map_err(|_| format!("timeout conectando ao servidor ADB em {addr}"))?
            .map_err(|e| format!("servidor ADB indisponivel em {addr} ({first:?}; {e})"))?;
            let _ = stream.set_nodelay(true);
            Ok(stream)
        }
    }
}

pub(crate) async fn send_request_async(
    stream: &mut tokio::net::TcpStream,
    payload: &str,
) -> Result<(), String> {
    let frame = encode_packet(payload)?;
    stream
        .write_all(&frame)
        .await
        .map_err(|e| format!("falha ao enviar '{payload}' ao ADB: {e}"))?;
    stream
        .flush()
        .await
        .map_err(|e| format!("falha no flush ADB: {e}"))?;

    let mut status = [0u8; 4];
    stream
        .read_exact(&mut status)
        .await
        .map_err(|e| format!("ADB fechou sem responder a '{payload}': {e}"))?;
    match &status {
        b"OKAY" => Ok(()),
        b"FAIL" => {
            let mut len_hex = [0u8; 4];
            if stream.read_exact(&mut len_hex).await.is_ok() {
                if let Ok(hex_str) = std::str::from_utf8(&len_hex) {
                    if let Ok(len) = usize::from_str_radix(hex_str, 16) {
                        let mut msg = vec![0u8; len.min(8192)];
                        if stream.read_exact(&mut msg).await.is_ok() {
                            let detail = String::from_utf8_lossy(&msg).trim().to_owned();
                            return Err(if detail.is_empty() {
                                format!("ADB recusou '{payload}'")
                            } else {
                                detail
                            });
                        }
                    }
                }
            }
            Err(format!("ADB recusou '{payload}'"))
        }
        other => Err(format!(
            "resposta inesperada do protocolo ADB para '{payload}': {}",
            String::from_utf8_lossy(other)
        )),
    }
}

pub(crate) async fn exec_bytes_async(
    serial: &str,
    service: &str,
    timeout_ms: u64,
) -> Result<Vec<u8>, String> {
    let serial = serial.trim();
    if serial.is_empty() {
        return Err("serial ADB vazio".to_owned());
    }
    let timeout = Duration::from_millis(timeout_ms.max(500));
    let normalized = normalize_service(service);
    tokio::time::timeout(timeout, async {
        let mut stream = connect_async(timeout).await?;
        send_request_async(&mut stream, &format!("host:transport:{serial}")).await?;
        send_request_async(&mut stream, &normalized).await?;
        let mut out = Vec::with_capacity(8192);
        let mut chunk = vec![0u8; 32 * 1024];
        loop {
            let n = stream
                .read(&mut chunk)
                .await
                .map_err(|e| format!("falha de leitura ADB em '{normalized}': {e}"))?;
            if n == 0 {
                break;
            }
            if out.len() + n > MAX_STREAM_BYTES {
                return Err("resposta ADB excedeu 64 MB".to_owned());
            }
            out.extend_from_slice(&chunk[..n]);
        }
        Ok(out)
    })
    .await
    .map_err(|_| format!("ADB excedeu {timeout_ms} ms em '{normalized}' ({serial})"))?
}

pub(crate) async fn exec_shell_async(
    serial: &str,
    cmd: &str,
    timeout_ms: u64,
) -> Result<String, String> {
    let bytes = exec_bytes_async(serial, &format!("shell:{cmd}"), timeout_ms).await?;
    let text = String::from_utf8_lossy(&bytes);
    if text.contains('\r') {
        Ok(text.replace("\r\n", "\n").trim().to_owned())
    } else {
        Ok(text.trim().to_owned())
    }
}

/// Opens a persistent streaming `shell:<cmd>` socket on `serial` (used to host
/// `scrcpy-server` without spawning `adb.exe`). Dropping the returned stream
/// sends EOF/HUP to the remote process.
pub(crate) async fn open_shell_stream(
    serial: &str,
    cmd: &str,
) -> Result<tokio::net::TcpStream, String> {
    let timeout = Duration::from_secs(6);
    tokio::time::timeout(timeout, async {
        let mut stream = connect_async(timeout).await?;
        send_request_async(&mut stream, &format!("host:transport:{serial}")).await?;
        send_request_async(&mut stream, &format!("shell:{cmd}")).await?;
        Ok(stream)
    })
    .await
    .map_err(|_| format!("timeout abrindo shell stream em {serial}"))?
}

/// Persistent `host:track-devices-l` watcher. Emits `"devices-changed"` (`Vec<Device>`)
/// immediately whenever a USB/Wi-Fi device or emulator connects, boots, or disconnects.
pub(crate) fn spawn_device_tracker(app: AppHandle) {
    thread::spawn(move || {
        let mut last_devices: Option<Vec<Device>> = None;
        loop {
            let connect = connect_sync_at(adb_addr(), Duration::from_secs(4), true);
            let mut stream = match connect {
                Ok(s) => s,
                Err(_) => {
                    thread::sleep(Duration::from_secs(3));
                    continue;
                }
            };
            if send_request_sync(&mut stream, "host:track-devices-l").is_err() {
                thread::sleep(Duration::from_secs(2));
                continue;
            }
            // `track-devices-l` blocks until the device list changes, so clear read timeout.
            let _ = stream.set_read_timeout(None);
            loop {
                match read_length_prefixed_sync(&mut stream) {
                    Ok(raw) => {
                        let devices = parse_device_lines(&raw);
                        if last_devices.as_ref() != Some(&devices) {
                            last_devices = Some(devices.clone());
                            let _ = app.emit("devices-changed", &devices);
                        }
                    }
                    Err(_) => break,
                }
            }
            thread::sleep(Duration::from_millis(1200));
        }
    });
}

/// Fast zero-Base64 screenshot command returning raw PNG bytes (`ArrayBuffer` in JS).
#[tauri::command(async)]
pub(crate) fn screen_png(serial: String) -> Result<tauri::ipc::Response, String> {
    let bytes = exec_bytes(&serial, "exec:screencap -p", 12_000)?;
    if bytes.len() < 8 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" {
        return Err("screencap nao devolveu um PNG valido: verifique se o dispositivo esta online.".to_owned());
    }
    if bytes.len() > 24_000_000 {
        return Err(format!(
            "screencap devolveu {} bytes, acima do limite de 24 MB.",
            bytes.len()
        ));
    }
    Ok(tauri::ipc::Response::new(bytes))
}

#[allow(dead_code)]
pub(crate) fn adb_exe_exists(dir: &Path) -> bool {
    dir.join("adb.exe").exists()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn encodes_length_prefixed_adb_packets() {
        assert_eq!(encode_packet("host:version").unwrap(), b"000chost:version");
        assert_eq!(
            encode_packet("host:devices-l").unwrap(),
            b"000ehost:devices-l"
        );
    }

    #[test]
    fn parses_device_lines_from_both_cli_and_smart_socket() {
        let cli = "List of devices attached\n\
                   emulator-5554          device product:sdk_gphone64_x86_64 model:Pixel_6 device:emu64x transport_id:1\n\
                   192.168.1.42:5555      device product:panther model:Pixel_7 device:panther transport_id:2\n";
        let from_cli = parse_device_lines(cli);
        assert_eq!(from_cli.len(), 2);
        assert_eq!(from_cli[0].serial, "emulator-5554");
        assert_eq!(from_cli[0].state, "device");
        assert_eq!(from_cli[0].model, "Pixel 6");
        assert_eq!(from_cli[0].transport, "USB");
        assert_eq!(from_cli[1].transport, "Wi-Fi");

        let socket_raw =
            "emulator-5554          device product:sdk_gphone64_x86_64 model:Pixel_6\n";
        let from_socket = parse_device_lines(socket_raw);
        assert_eq!(from_socket.len(), 1);
        assert_eq!(from_socket[0].serial, "emulator-5554");
        assert_eq!(from_socket[0].model, "Pixel 6");
    }

    #[test]
    fn smart_socket_handles_okay_fail_and_transport_streams() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let server = thread::spawn(move || {
            // 1) host:version -> OKAY00040029
            if let Ok((mut sock, _)) = listener.accept() {
                let mut req = [0u8; 16];
                sock.read_exact(&mut req).unwrap();
                assert_eq!(&req, b"000chost:version");
                sock.write_all(b"OKAY00040029").unwrap();
            }
            // 2) transport + shell -> OKAY, OKAY, raw stream + EOF
            if let Ok((mut sock, _)) = listener.accept() {
                let mut hdr = [0u8; 4];
                sock.read_exact(&mut hdr).unwrap();
                let n = usize::from_str_radix(std::str::from_utf8(&hdr).unwrap(), 16).unwrap();
                let mut body = vec![0u8; n];
                sock.read_exact(&mut body).unwrap();
                assert_eq!(body, b"host:transport:emulator-5554");
                sock.write_all(b"OKAY").unwrap();

                sock.read_exact(&mut hdr).unwrap();
                let n2 = usize::from_str_radix(std::str::from_utf8(&hdr).unwrap(), 16).unwrap();
                let mut body2 = vec![0u8; n2];
                sock.read_exact(&mut body2).unwrap();
                assert_eq!(body2, b"shell:echo hello");
                sock.write_all(b"OKAYhello\r\n").unwrap();
            }
            // 3) FAIL response -> returns decoded error string
            if let Ok((mut sock, _)) = listener.accept() {
                let mut buf = [0u8; 64];
                let _ = sock.read(&mut buf);
                sock.write_all(b"FAIL0011device not found!").unwrap();
            }
        });

        let ver = host_query_at(addr, "host:version", Duration::from_secs(2), false).unwrap();
        assert_eq!(ver, "0029");

        let out =
            exec_bytes_at(addr, "emulator-5554", "shell:echo hello", 2000, false).unwrap();
        assert_eq!(out, b"hello\r\n");

        let err = host_query_at(addr, "host:devices", Duration::from_secs(2), false).unwrap_err();
        assert_eq!(err, "device not found!");

        server.join().unwrap();
    }

    #[test]
    fn async_adb_futures_stay_small_for_windows_ui_thread_stack() {
        let f1 = exec_bytes_async("serial", "shell:echo 1", 1000);
        let f2 = exec_shell_async("serial", "echo 1", 1000);
        assert!(
            std::mem::size_of_val(&f1) < 4096,
            "exec_bytes_async future too large: {} bytes",
            std::mem::size_of_val(&f1)
        );
        assert!(
            std::mem::size_of_val(&f2) < 4096,
            "exec_shell_async future too large: {} bytes",
            std::mem::size_of_val(&f2)
        );
    }
}
