use crate::Device;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;

const DEFAULT_ADB_PORT: u16 = 5037;
const TRACKER_RETRY: Duration = Duration::from_millis(600);
const TRACKER_REPLY: Duration = Duration::from_secs(4);
const SILENT_REPLIES_BEFORE_RESTART: u32 = 3;
const MAX_STREAM_BYTES: usize = 64 * 1024 * 1024;
const START_COOLDOWN: Duration = Duration::from_secs(4);

static ADB_EXE_PATH: OnceLock<PathBuf> = OnceLock::new();
static LAST_SERVER_START: Mutex<Option<Instant>> = Mutex::new(None);
static DEVICE_TABLE: OnceLock<watch::Sender<DeviceTable>> = OnceLock::new();

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DeviceTable {
    pub tracking: bool,
    pub devices: Vec<Device>,
}

impl DeviceTable {
    pub(crate) fn is_online(&self, serial: &str) -> bool {
        self.devices.iter().any(|d| d.serial == serial && d.state == "device")
    }
}

fn device_table_sender() -> &'static watch::Sender<DeviceTable> {
    DEVICE_TABLE.get_or_init(|| watch::channel(DeviceTable::default()).0)
}

pub(crate) fn watch_devices() -> watch::Receiver<DeviceTable> {
    device_table_sender().subscribe()
}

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

fn parse_adb_port(value: Option<&str>) -> u16 {
    value
        .and_then(|raw| raw.trim().parse::<u16>().ok())
        .filter(|port| *port > 0)
        .unwrap_or(DEFAULT_ADB_PORT)
}

/// https://developer.android.com/tools/variables#adb
pub(crate) fn adb_port() -> u16 {
    static PORT: OnceLock<u16> = OnceLock::new();
    *PORT.get_or_init(|| parse_adb_port(std::env::var("ANDROID_ADB_SERVER_PORT").ok().as_deref()))
}

fn adb_addr() -> SocketAddr {
    SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, adb_port()))
}

#[cfg(target_os = "windows")]
fn apply_no_window(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    let _ = cmd.creation_flags(0x0800_0000);
}

#[cfg(not(target_os = "windows"))]
fn apply_no_window(_cmd: &mut Command) {}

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

pub(crate) fn transport_of(serial: &str) -> &'static str {
    if serial.starts_with("emulator-") {
        "Emulator"
    } else if serial.contains(':') || serial.contains("._adb") {
        "Wi-Fi"
    } else {
        "USB"
    }
}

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
            Some(Device {
                serial: cols[0].to_owned(),
                state: cols[1].to_owned(),
                model: props
                    .get("model")
                    .map(|v| v.replace('_', " "))
                    .unwrap_or_else(|| "Android device".to_owned()),
                transport: transport_of(cols[0]).to_owned(),
                identity: None,
                owner: None,
            })
        })
        .collect()
}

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

pub(crate) fn exec_shell(serial: &str, cmd: &str, timeout_ms: u64) -> Result<String, String> {
    let bytes = exec_bytes(serial, &format!("shell:{cmd}"), timeout_ms)?;
    let text = String::from_utf8_lossy(&bytes);
    if text.contains('\r') {
        Ok(text.replace("\r\n", "\n").trim().to_owned())
    } else {
        Ok(text.trim().to_owned())
    }
}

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

pub(crate) async fn open_device_stream(
    serial: &str,
    service: &str,
) -> Result<tokio::net::TcpStream, String> {
    let timeout = Duration::from_secs(6);
    tokio::time::timeout(timeout, async {
        let mut stream = connect_async(timeout).await?;
        send_request_async(&mut stream, &format!("host:transport:{serial}")).await?;
        send_request_async(&mut stream, service).await?;
        Ok(stream)
    })
    .await
    .map_err(|_| format!("timeout abrindo '{service}' em {serial}"))?
}

fn publish_devices(next: DeviceTable) {
    device_table_sender().send_if_modified(|current| {
        let changed = *current != next;
        if changed {
            *current = next;
        }
        changed
    });
}

fn end_process_listening_on(port: u16) {
    let mut cmd = Command::new("netstat");
    cmd.args(["-ano", "-p", "TCP"]);
    apply_no_window(&mut cmd);
    let Ok(out) = cmd.output() else { return };
    let suffix = format!(":{port}");
    let table = String::from_utf8_lossy(&out.stdout);
    let owner = table.lines().find_map(|line| {
        let cols: Vec<&str> = line.split_whitespace().collect();
        (cols.len() == 5 && cols[3] == "LISTENING" && cols[1].ends_with(&suffix)).then(|| cols[4].to_owned())
    });
    let Some(pid) = owner else { return };
    let mut cmd = Command::new("taskkill");
    cmd.args(["/F", "/PID", &pid]).stdout(Stdio::null()).stderr(Stdio::null());
    apply_no_window(&mut cmd);
    let _ = cmd.status();
}

fn track_devices() -> Result<(), TrackingEnd> {
    let mut stream =
        connect_sync_at(adb_addr(), TRACKER_REPLY, true).map_err(|_| TrackingEnd::Unreachable)?;
    send_request_sync(&mut stream, "host:track-devices-l").map_err(|_| TrackingEnd::Silent)?;
    let first = read_length_prefixed_sync(&mut stream).map_err(|_| TrackingEnd::Silent)?;
    publish_devices(DeviceTable { tracking: true, devices: parse_device_lines(&first) });
    stream.set_read_timeout(None).map_err(|_| TrackingEnd::Unreachable)?;
    while let Ok(raw) = read_length_prefixed_sync(&mut stream) {
        publish_devices(DeviceTable { tracking: true, devices: parse_device_lines(&raw) });
    }
    Ok(())
}

enum TrackingEnd {
    Unreachable,
    Silent,
}

pub(crate) fn spawn_device_tracker() {
    thread::spawn(|| {
        let mut silent = 0u32;
        loop {
            silent = match track_devices() {
                Err(TrackingEnd::Silent) => silent + 1,
                Ok(()) | Err(TrackingEnd::Unreachable) => 0,
            };
            publish_devices(DeviceTable::default());
            if silent >= SILENT_REPLIES_BEFORE_RESTART {
                end_process_listening_on(adb_port());
                silent = 0;
            }
            thread::sleep(TRACKER_RETRY);
        }
    });
}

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
        assert_eq!(from_cli[0].transport, "Emulator");
        assert_eq!(from_cli[1].transport, "Wi-Fi");

        let socket_raw =
            "emulator-5554          device product:sdk_gphone64_x86_64 model:Pixel_6\n";
        let from_socket = parse_device_lines(socket_raw);
        assert_eq!(from_socket.len(), 1);
        assert_eq!(from_socket[0].serial, "emulator-5554");
        assert_eq!(from_socket[0].model, "Pixel 6");
    }

    #[test]
    fn a_device_attached_through_mdns_is_wifi_and_not_usb() {
        let raw = "adb-R3CXB0ABCDE-Yk3v9Q._adb-tls-connect._tcp device model:SM_S931B transport_id:4\n\
                   R3CXB0ABCDE device model:SM_S931B transport_id:5\n";
        let devices = parse_device_lines(raw);
        assert_eq!(devices[0].transport, "Wi-Fi");
        assert_eq!(devices[1].transport, "USB");
    }

    #[test]
    fn the_adb_port_follows_the_variable_adb_itself_reads() {
        assert_eq!(parse_adb_port(None), 5037);
        assert_eq!(parse_adb_port(Some("5038")), 5038);
        assert_eq!(parse_adb_port(Some("not-a-port")), 5037);
    }

    #[test]
    fn only_an_authorized_transport_counts_as_online() {
        let table = DeviceTable {
            tracking: true,
            devices: parse_device_lines("A device\nB offline\nC unauthorized\n"),
        };
        assert!(table.is_online("A"));
        assert!(!table.is_online("B"));
        assert!(!table.is_online("C"));
        assert!(!table.is_online("D"));
    }

    #[test]
    fn smart_socket_handles_okay_fail_and_transport_streams() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let server = thread::spawn(move || {
            if let Ok((mut sock, _)) = listener.accept() {
                let mut req = [0u8; 16];
                sock.read_exact(&mut req).unwrap();
                assert_eq!(&req, b"000chost:version");
                sock.write_all(b"OKAY00040029").unwrap();
            }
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
