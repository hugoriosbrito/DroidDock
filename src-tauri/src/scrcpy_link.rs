use crate::mirror_input::{coalesce, scrcpy_bytes, ControlMessage};
use crate::stream_hub::StreamHub;
use crate::{adb_client, replay_buffer, run_adb_with_timeout, AppState, MirrorOptions};
use bytes::{BufMut, Bytes, BytesMut};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

const SERVER_VERSION: &str = "4.1";
const REMOTE_JAR: &str = "/data/local/tmp/scrcpy-server-v4.1.jar";
const CONNECT_BUDGET: Duration = Duration::from_secs(8);
const CONNECT_RETRY: Duration = Duration::from_millis(40);
const HANDSHAKE_BUDGET: Duration = Duration::from_secs(6);
const VIDEO_BUFFER: usize = 256 * 1024;
const MAX_PACKET_BYTES: usize = 16 * 1024 * 1024;
const WS_HEADER_BYTES: usize = 18;

#[derive(Debug, PartialEq)]
enum Packet {
    Session { width: u32, height: u32 },
    Media { config: bool, keyframe: bool, pts_us: u64, len: usize },
}

fn parse_packet_header(header: &[u8; 12]) -> Packet {
    let flags = u64::from_be_bytes(header[..8].try_into().expect("8 bytes"));
    let tail = u32::from_be_bytes(header[8..].try_into().expect("4 bytes"));
    if flags >> 63 == 1 {
        return Packet::Session { width: flags as u32, height: tail };
    }
    Packet::Media {
        config: flags >> 62 & 1 == 1,
        keyframe: flags >> 61 & 1 == 1,
        pts_us: flags & 0x1fff_ffff_ffff_ffff,
        len: tail as usize,
    }
}

fn ws_header(config: bool, keyframe: bool, size: (u32, u32), pts_us: u64) -> BytesMut {
    let mut frame = BytesMut::with_capacity(WS_HEADER_BYTES);
    frame.put_u8(0x01);
    frame.put_u8(u8::from(config) | u8::from(keyframe) << 1);
    frame.put_u32_le(size.0);
    frame.put_u32_le(size.1);
    frame.put_u64_le(pts_us);
    frame
}

pub(crate) fn parse_bitrate_bps(raw: &str, default_bps: u32) -> u32 {
    let upper = raw.trim().to_ascii_uppercase();
    let (digits, unit) = match upper.strip_suffix('M') {
        Some(digits) => (digits, 1_000_000.0),
        None => match upper.strip_suffix('K') {
            Some(digits) => (digits, 1_000.0),
            None => (upper.as_str(), 1.0),
        },
    };
    digits
        .trim()
        .parse::<f64>()
        .map_or(default_bps, |value| ((value * unit) as u32).clamp(250_000, 100_000_000))
}

fn capture_size(serial: &str, options: &MirrorOptions, viewport: (u32, u32)) -> u32 {
    let bound = viewport.0.max(viewport.1);
    let size = if options.max_size > 0 {
        options.max_size as u32
    } else if serial.starts_with("emulator-") {
        if bound > 0 { bound.clamp(480, 768) } else { 768 }
    } else if options.max_size < 0 && bound > 0 {
        bound.clamp(640, 1920)
    } else {
        return 0;
    };
    (size & !15).max(256)
}

fn server_command(
    serial: &str,
    options: &MirrorOptions,
    viewport: (u32, u32),
    scid: u32,
    wake_screen: bool,
) -> String {
    let emulator = serial.starts_with("emulator-");
    let bitrate = match (emulator, options.bitrate.trim()) {
        (true, "32M" | "8M") => 4_000_000,
        (_, raw) => parse_bitrate_bps(raw, 8_000_000),
    };
    let restores_settings = options.stay_awake || options.show_touches;
    let own_jar = format!("/data/local/tmp/droiddock-{scid:08x}.jar");
    let (prepare, jar) = if restores_settings {
        (format!("cp {REMOTE_JAR} {own_jar} && "), own_jar.as_str())
    } else {
        (String::new(), REMOTE_JAR)
    };

    let mut args = vec![
        format!("{prepare}CLASSPATH={jar}"),
        format!("app_process / com.genymobile.scrcpy.Server {SERVER_VERSION}"),
        format!("scid={scid:08x}"),
        "log_level=info tunnel_forward=true audio=false video_codec=h264".to_owned(),
        "clipboard_autosync=false".to_owned(),
        format!("cleanup={restores_settings}"),
        format!("power_on={wake_screen}"),
        format!("video_bit_rate={bitrate}"),
    ];
    let size = capture_size(serial, options, viewport);
    if size > 0 {
        args.push(format!("max_size={size}"));
    }
    if options.max_fps > 0 {
        args.push(format!("max_fps={}", options.max_fps));
    } else if emulator {
        args.push("max_fps=60".to_owned());
    }
    if options.stay_awake {
        args.push("stay_awake=true".to_owned());
    }
    if options.show_touches {
        args.push("show_touches=true".to_owned());
    }
    if emulator {
        args.push("video_codec_options=i-frame-interval=1,priority=0".to_owned());
    }
    args.join(" ")
}

async fn ensure_server_pushed(binaries_dir: &Path, serial: &str) -> Result<(), String> {
    let local = binaries_dir.join("scrcpy-server");
    let expected = fs::metadata(&local)
        .map_err(|e| format!("scrcpy-server nao encontrado em {}: {e}", local.display()))?
        .len();
    let present = adb_client::exec_shell_async(serial, &format!("wc -c < {REMOTE_JAR} 2>/dev/null"), 3000)
        .await
        .ok()
        .and_then(|out| out.trim().parse::<u64>().ok());
    if present == Some(expected) {
        return Ok(());
    }
    let state = AppState::minimal(PathBuf::from(binaries_dir));
    let serial = serial.to_owned();
    tokio::task::spawn_blocking(move || {
        let source = local.display().to_string();
        run_adb_with_timeout(&state, &["-s", &serial, "push", &source, REMOTE_JAR], Duration::from_secs(30))
    })
    .await
    .map_err(|e| format!("push do scrcpy-server interrompido: {e}"))??;
    Ok(())
}

pub(crate) struct ScrcpyLink {
    video: BufReader<TcpStream>,
    control: TcpStream,
    server: TcpStream,
    size: (u32, u32),
}

impl ScrcpyLink {
    pub(crate) async fn open(
        binaries_dir: &Path,
        serial: &str,
        options: &MirrorOptions,
        viewport: (u32, u32),
        wake_screen: bool,
    ) -> Result<Self, String> {
        ensure_server_pushed(binaries_dir, serial).await?;
        let scid = random_scid()?;
        let command = server_command(serial, options, viewport, scid, wake_screen);
        let mut server = adb_client::open_device_stream(serial, &format!("shell:{command}")).await?;
        let socket = format!("localabstract:scrcpy_{scid:08x}");

        let mut output = Vec::new();
        let connected = tokio::select! {
            video = connect_when_listening(serial, &socket) => video,
            _ = server.read_to_end(&mut output) => Err(server_failure(&output)),
        };
        let mut video = BufReader::with_capacity(VIDEO_BUFFER, connected?);

        let handshake = async {
            let failed = |e: std::io::Error| format!("falha no cabecalho do scrcpy-server: {e}");
            video.read_u8().await.map_err(failed)?;
            let control = adb_client::open_device_stream(serial, &socket).await?;
            let mut device_and_codec = [0u8; 68];
            video.read_exact(&mut device_and_codec).await.map_err(failed)?;
            let mut header = [0u8; 12];
            video.read_exact(&mut header).await.map_err(failed)?;
            match parse_packet_header(&header) {
                Packet::Session { width, height } => Ok((control, (width.max(2), height.max(2)))),
                Packet::Media { .. } => Err("o scrcpy-server nao informou o tamanho da tela".to_owned()),
            }
        };
        let (control, size) = tokio::time::timeout(HANDSHAKE_BUDGET, handshake)
            .await
            .map_err(|_| "o scrcpy-server nao respondeu a tempo".to_owned())??;
        Ok(Self { video, control, server, size })
    }

    pub(crate) fn size(&self) -> (u32, u32) {
        self.size
    }

    pub(crate) async fn run(
        self,
        serial: &str,
        hub: &Arc<StreamHub>,
        inputs: &mut mpsc::UnboundedReceiver<ControlMessage>,
        log: &(dyn Fn(&str) + Send + Sync),
    ) -> String {
        let Self { video, control, server, size } = self;
        let (control_read, control_write) = control.into_split();
        tokio::select! {
            reason = read_video(video, serial, hub, size) => reason,
            reason = write_control(control_write, hub, inputs) => reason,
            reason = drain(control_read) => reason,
            reason = follow_server_log(server, log) => reason,
        }
    }
}

fn random_scid() -> Result<u32, String> {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut raw = [0u8; 4];
    SystemRandom::new()
        .fill(&mut raw)
        .map_err(|_| "o sistema nao gerou o identificador da sessao".to_owned())?;
    Ok(u32::from_be_bytes(raw) & 0x7fff_ffff)
}

fn server_failure(output: &[u8]) -> String {
    let text = String::from_utf8_lossy(output);
    let detail = text
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| line.contains("ERROR") || line.contains("Exception"))
        .or_else(|| text.lines().rev().map(str::trim).find(|line| !line.is_empty()));
    match detail {
        Some(line) => format!("o scrcpy-server encerrou: {line}"),
        None => "o scrcpy-server encerrou ao iniciar".to_owned(),
    }
}

async fn connect_when_listening(serial: &str, socket: &str) -> Result<TcpStream, String> {
    let deadline = Instant::now() + CONNECT_BUDGET;
    loop {
        match adb_client::open_device_stream(serial, socket).await {
            Ok(stream) => return Ok(stream),
            Err(e) if Instant::now() >= deadline => {
                return Err(format!("o scrcpy-server nao abriu o canal de video: {e}"));
            }
            Err(_) => tokio::time::sleep(CONNECT_RETRY).await,
        }
    }
}

async fn read_video(
    mut video: BufReader<TcpStream>,
    serial: &str,
    hub: &Arc<StreamHub>,
    mut size: (u32, u32),
) -> String {
    let mut header = [0u8; 12];
    loop {
        if let Err(e) = video.read_exact(&mut header).await {
            return format!("o canal de video caiu: {e}");
        }
        let (config, keyframe, pts_us, len) = match parse_packet_header(&header) {
            Packet::Session { width, height } => {
                if width >= 2 && height >= 2 {
                    size = (width, height);
                    hub.set_geometry(size);
                }
                continue;
            }
            Packet::Media { config, keyframe, pts_us, len } => (config, keyframe, pts_us, len),
        };
        if len == 0 || len > MAX_PACKET_BYTES {
            return format!("pacote de video invalido ({len} bytes)");
        }
        let mut frame = ws_header(config, keyframe, size, pts_us);
        frame.resize(WS_HEADER_BYTES + len, 0);
        if let Err(e) = video.read_exact(&mut frame[WS_HEADER_BYTES..]).await {
            return format!("o canal de video caiu: {e}");
        }
        let frame = frame.freeze();
        let encoded: Bytes = frame.slice(WS_HEADER_BYTES..);
        if config {
            replay_buffer::record_config(serial, encoded);
            hub.publish_config(frame);
        } else {
            replay_buffer::record_frame(serial, keyframe, pts_us, encoded);
            hub.publish_frame(keyframe, frame);
        }
    }
}

async fn write_control(
    mut control: tokio::net::tcp::OwnedWriteHalf,
    hub: &Arc<StreamHub>,
    inputs: &mut mpsc::UnboundedReceiver<ControlMessage>,
) -> String {
    let mut keyframes = hub.keyframe_requests();
    loop {
        let mut batch = Vec::new();
        tokio::select! {
            received = inputs.recv_many(&mut batch, 256) => {
                if received == 0 {
                    return "a sessao foi encerrada".to_owned();
                }
            }
            changed = keyframes.changed() => {
                if changed.is_err() {
                    return "a sessao foi encerrada".to_owned();
                }
                batch.push(ControlMessage::Keyframe);
            }
        }
        let bytes: Vec<u8> = coalesce(batch).iter().flat_map(scrcpy_bytes).collect();
        if let Err(e) = control.write_all(&bytes).await {
            return format!("o canal de controle caiu: {e}");
        }
    }
}

async fn drain(mut control: tokio::net::tcp::OwnedReadHalf) -> String {
    let mut discard = [0u8; 2048];
    loop {
        match control.read(&mut discard).await {
            Ok(0) => return "o celular fechou o canal de controle".to_owned(),
            Ok(_) => {}
            Err(e) => return format!("o canal de controle caiu: {e}"),
        }
    }
}

async fn follow_server_log(server: TcpStream, log: &(dyn Fn(&str) + Send + Sync)) -> String {
    let mut lines = BufReader::new(server).lines();
    let mut problem = None;
    while let Ok(Some(line)) = lines.next_line().await {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line.contains("ERROR") {
            problem = Some(line.to_owned());
        }
        log(line);
    }
    problem.map_or_else(
        || "o scrcpy-server encerrou no celular".to_owned(),
        |line| format!("o scrcpy-server encerrou: {line}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(flags: u64, tail: u32) -> [u8; 12] {
        let mut out = [0u8; 12];
        out[..8].copy_from_slice(&flags.to_be_bytes());
        out[8..].copy_from_slice(&tail.to_be_bytes());
        out
    }

    #[test]
    fn reads_the_packet_flags_captured_from_scrcpy_41() {
        assert_eq!(
            parse_packet_header(&header(0x4000_0000_0000_0000, 32)),
            Packet::Media { config: true, keyframe: false, pts_us: 0, len: 32 }
        );
        assert_eq!(
            parse_packet_header(&header(0x2000_000b_ae52_a64c, 9000)),
            Packet::Media { config: false, keyframe: true, pts_us: 0x0000_000b_ae52_a64c, len: 9000 }
        );
        assert_eq!(
            parse_packet_header(&header(0x0000_000b_b400_1234, 40)),
            Packet::Media { config: false, keyframe: false, pts_us: 0x0000_000b_b400_1234, len: 40 }
        );
        assert_eq!(
            parse_packet_header(&header(0x8000_0000_0000_0438, 2340)),
            Packet::Session { width: 1080, height: 2340 }
        );
    }

    #[test]
    fn the_worker_header_matches_the_binary_contract() {
        let frame = ws_header(true, false, (720, 1600), 123_456);
        assert_eq!(frame.len(), WS_HEADER_BYTES);
        assert_eq!(&frame[..2], &[0x01, 0x01]);
        assert_eq!(u32::from_le_bytes(frame[2..6].try_into().unwrap()), 720);
        assert_eq!(u32::from_le_bytes(frame[6..10].try_into().unwrap()), 1600);
        assert_eq!(u64::from_le_bytes(frame[10..18].try_into().unwrap()), 123_456);
        assert_eq!(ws_header(false, true, (1, 1), 0)[1], 0x02);
    }

    #[test]
    fn bitrates_accept_the_units_the_ui_offers() {
        assert_eq!(parse_bitrate_bps("8M", 4_000_000), 8_000_000);
        assert_eq!(parse_bitrate_bps("500K", 8_000_000), 500_000);
        assert_eq!(parse_bitrate_bps("2000000", 8_000_000), 2_000_000);
        assert_eq!(parse_bitrate_bps("", 8_000_000), 8_000_000);
        assert_eq!(parse_bitrate_bps("rapido", 8_000_000), 8_000_000);
    }

    #[test]
    fn settings_changed_on_the_phone_are_restored_by_a_private_copy_of_the_server() {
        let mut options = MirrorOptions { stay_awake: true, ..MirrorOptions::default() };
        let command = server_command("R5CT123", &options, (0, 0), 0xabc, true);
        assert!(command.starts_with(&format!("cp {REMOTE_JAR} /data/local/tmp/droiddock-00000abc.jar && ")));
        assert!(command.contains("cleanup=true"));
        assert!(command.contains("stay_awake=true"));

        options.stay_awake = false;
        let command = server_command("R5CT123", &options, (0, 0), 0xabc, true);
        assert!(command.starts_with(&format!("CLASSPATH={REMOTE_JAR} app_process")));
        assert!(command.contains("cleanup=false"));
    }

    #[test]
    fn view_only_keeps_the_control_channel_that_asks_for_keyframes() {
        let options = MirrorOptions { control: false, ..MirrorOptions::default() };
        assert!(!server_command("R5CT123", &options, (0, 0), 1, true).contains("control=false"));
    }

    #[test]
    fn a_resumed_session_does_not_light_up_a_phone_nobody_is_watching() {
        let options = MirrorOptions::default();
        assert!(server_command("R5CT123", &options, (0, 0), 1, false).contains("power_on=false"));
    }

    #[test]
    fn automatic_size_follows_the_viewport_and_native_sends_no_limit() {
        let mut options = MirrorOptions { max_size: -1, ..MirrorOptions::default() };
        assert_eq!(capture_size("R5CT123", &options, (500, 1085)), 1072);
        assert_eq!(capture_size("emulator-5554", &options, (500, 1085)), 768);
        options.max_size = 0;
        assert_eq!(capture_size("R5CT123", &options, (500, 1085)), 0);
        options.max_size = 720;
        assert_eq!(capture_size("R5CT123", &options, (500, 1085)), 720);
    }

    #[test]
    fn a_server_that_dies_at_startup_explains_why() {
        let output = b"[server] INFO: Device: x\n[server] ERROR: Could not create encoder\n\tat java...\n";
        assert!(server_failure(output).contains("Could not create encoder"));
        assert_eq!(server_failure(b""), "o scrcpy-server encerrou ao iniciar");
    }
}
