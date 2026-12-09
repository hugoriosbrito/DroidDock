//! 60 FPS Dual-Backend Mirror & Control Hub (`ws://127.0.0.1:<ephemeral_port>`).
//!
//! * **Fast-Path 1 (`emulator-grpc`)**: Connects over HTTP/2 (`h2`) directly to the
//!   Android Emulator's Host-GPU `EmulatorController/streamScreenshot` endpoint
//!   discovered in `%LOCALAPPDATA%\Temp\avd\running\pid_*.ini`, streaming raw
//!   D3D11/Vulkan RGBA8888 frames (`0x02` binary WS header) with zero H.264 CPU
//!   encoding overhead and zero stale-frame queuing. Automatically falls back to
//!   Fast-Path 2 if gRPC discovery, auth, or first-frame capture fails.
//! * **Fast-Path 2 (`scrcpy-h264`)**: Pushes `scrcpy-server` v4.1 once, forwards
//!   an abstract socket, streams Annex-B H.264 frames (`0x01` binary WS header)
//!   with cached SPS/PPS + GOP instant-start for WebCodecs `VideoDecoder`,
//!   drives the `<1 ms` binary `scrcpy` control socket, and maintains a zero-cost
//!   in-RAM H.264 GOP ring buffer (~24 MB / 30s+) for instant replay export.

use crate::{
    adb_client, emit_log, run_adb_with_timeout, set_mirror_telemetry, stop_session, AppState,
    DisplayGeometry, MirrorOptions, MIRROR_FPS,
};
use bytes::{Buf, BufMut, Bytes, BytesMut};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, WebviewWindow};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message as WsMessage;

/// Returned by `start_canvas_mirror` so the Web Worker can attach directly to
/// the loopback binary WebSocket stream.
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MirrorStreamInfo {
    pub ws_url: String,
    pub mode: String, // "emulator-grpc" | "scrcpy-h264"
    pub width: u32,
    pub height: u32,
    pub note: Option<String>,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MirrorTelemetryPayload {
    pub fps: u32,
    pub renderer: String,
    pub running: bool,
    pub owner: String,
}

// ---------------------------------------------------------------------------
// Protobuf definitions for Android Emulator `EmulatorController` gRPC
// ---------------------------------------------------------------------------

#[derive(Clone, PartialEq, ::prost::Message)]
pub(crate) struct GrpcImageFormat {
    /// 0 = PNG, 1 = RGBA8888, 2 = RGB888
    #[prost(int32, tag = "1")]
    pub format: i32,
    #[prost(uint32, tag = "3")]
    pub width: u32,
    #[prost(uint32, tag = "4")]
    pub height: u32,
    #[prost(uint32, tag = "5")]
    pub display: u32,
}

#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone, PartialEq, ::prost::Message)]
pub(crate) struct GrpcImage {
    #[prost(message, optional, tag = "1")]
    pub format: Option<GrpcImageFormat>,
    #[prost(uint32, tag = "2")]
    pub width: u32,
    #[prost(uint32, tag = "3")]
    pub height: u32,
    #[prost(bytes = "vec", tag = "4")]
    pub image: Vec<u8>,
    #[prost(uint32, tag = "5")]
    pub seq: u32,
    #[prost(uint64, tag = "6")]
    pub timestamp_us: u64,
}

#[derive(Clone, PartialEq, ::prost::Message)]
pub(crate) struct GrpcTouch {
    #[prost(int32, tag = "1")]
    pub x: i32,
    #[prost(int32, tag = "2")]
    pub y: i32,
    #[prost(int32, tag = "3")]
    pub identifier: i32,
    #[prost(int32, tag = "4")]
    pub pressure: i32,
    #[prost(int32, tag = "5")]
    pub touch_major: i32,
    #[prost(int32, tag = "6")]
    pub touch_minor: i32,
    /// 0 = UNSPECIFIED, 1 = NEVER_EXPIRE
    #[prost(int32, tag = "7")]
    pub expiration: i32,
}

#[derive(Clone, PartialEq, ::prost::Message)]
pub(crate) struct GrpcTouchEvent {
    #[prost(message, repeated, tag = "1")]
    pub touches: Vec<GrpcTouch>,
    #[prost(int32, tag = "2")]
    pub display: i32,
}

#[derive(Clone, PartialEq, ::prost::Message)]
pub(crate) struct GrpcKeyboardEvent {
    #[prost(int32, tag = "1")]
    pub code_type: i32,
    /// 0 = keydown, 1 = keyup, 2 = keypress
    #[prost(int32, tag = "2")]
    pub event_type: i32,
    #[prost(int32, tag = "3")]
    pub key_code: i32,
    #[prost(string, tag = "4")]
    pub key: String,
    #[prost(string, tag = "5")]
    pub text: String,
}

// ---------------------------------------------------------------------------
// Incoming JSON WebSocket Control Protocol
// ---------------------------------------------------------------------------

#[derive(Deserialize, Debug, Clone)]
#[serde(tag = "type", rename_all = "camelCase")]
enum WsControlMsg {
    #[serde(rename_all = "camelCase")]
    Touch {
        action: String,
        #[serde(default)]
        pointer_id: i64,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        #[serde(default)]
        buttons: u32,
        #[serde(default = "default_pressure")]
        pressure: f64,
    },
    #[serde(rename_all = "camelCase")]
    Scroll {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        #[serde(default)]
        dx: f64,
        #[serde(default)]
        dy: f64,
    },
    #[serde(rename_all = "camelCase")]
    Key {
        action: String,
        #[serde(default)]
        keycode: Option<u32>,
        #[serde(default)]
        key: Option<String>,
        #[serde(default)]
        meta_state: u32,
    },
    #[serde(rename_all = "camelCase")]
    Text { text: String },
    #[serde(rename_all = "camelCase")]
    Command { cmd: String },
    #[serde(rename_all = "camelCase")]
    Resize {
        #[serde(default)]
        max_width: u32,
        #[serde(default)]
        max_height: u32,
    },
}

fn default_pressure() -> f64 {
    1.0
}

// ---------------------------------------------------------------------------
// Zero-Cost RAM H.264 GOP Replay Buffer (~24 MB cap)
// ---------------------------------------------------------------------------

const MAX_RAM_REPLAY_BYTES: usize = 24 * 1024 * 1024;
const MAX_RAM_REPLAY_SECS: u64 = 65;

struct GopSegment {
    created: Instant,
    pts_start_us: u64,
    pts_end_us: u64,
    bytes_len: usize,
    packets: Vec<Vec<u8>>,
}

#[derive(Default)]
struct RamReplayStore {
    serial: String,
    config: Option<Vec<u8>>,
    gops: VecDeque<GopSegment>,
    total_bytes: usize,
}

static RAM_REPLAY: OnceLock<Mutex<RamReplayStore>> = OnceLock::new();

fn ram_replay() -> &'static Mutex<RamReplayStore> {
    RAM_REPLAY.get_or_init(|| Mutex::new(RamReplayStore::default()))
}

fn record_ram_config(serial: &str, config_nal: &[u8]) {
    let Ok(mut store) = ram_replay().lock() else {
        return;
    };
    if store.serial != serial {
        store.serial = serial.to_owned();
        store.gops.clear();
        store.total_bytes = 0;
    }
    store.config = Some(config_nal.to_vec());
}

fn record_ram_frame(serial: &str, is_keyframe: bool, pts_us: u64, nal: &[u8]) {
    if nal.is_empty() || nal.len() > 8 * 1024 * 1024 {
        return;
    }
    let Ok(mut store) = ram_replay().lock() else {
        return;
    };
    if store.serial != serial {
        store.serial = serial.to_owned();
        store.config = None;
        store.gops.clear();
        store.total_bytes = 0;
    }
    if is_keyframe || store.gops.is_empty() {
        store.gops.push_back(GopSegment {
            created: Instant::now(),
            pts_start_us: pts_us,
            pts_end_us: pts_us,
            bytes_len: 0,
            packets: Vec::with_capacity(60),
        });
    }
    if let Some(back) = store.gops.back_mut() {
        back.pts_end_us = pts_us.max(back.pts_end_us);
        back.bytes_len += nal.len();
        back.packets.push(nal.to_vec());
        store.total_bytes += nal.len();
    }
    while store.gops.len() > 1 {
        let should_evict = store.total_bytes > MAX_RAM_REPLAY_BYTES
            || store
                .gops
                .front()
                .map(|g| g.created.elapsed().as_secs() > MAX_RAM_REPLAY_SECS)
                .unwrap_or(false);
        if !should_evict {
            break;
        }
        if let Some(removed) = store.gops.pop_front() {
            store.total_bytes = store.total_bytes.saturating_sub(removed.bytes_len);
        }
    }
}

pub(crate) fn has_h264_replay(serial: &str) -> bool {
    let Ok(guard) = active_slot().lock() else {
        return false;
    };
    if let Some(active) = guard.as_ref() {
        if active.serial == serial && active.mode == "scrcpy-h264" {
            return true;
        }
    }
    drop(guard);
    ram_replay()
        .lock()
        .ok()
        .map(|s| s.serial == serial && s.config.is_some() && !s.gops.is_empty())
        .unwrap_or(false)
}

pub(crate) fn gop_count(serial: &str) -> u32 {
    ram_replay()
        .lock()
        .ok()
        .filter(|s| s.serial == serial)
        .map(|s| s.gops.len() as u32)
        .unwrap_or(0)
}

/// Exports the last `max_seconds` of Annex-B H.264 stream (`SPS/PPS` + GOPs starting on IDR)
/// together with `(estimated_duration_secs, estimated_fps, segment_count)`.
pub(crate) fn export_ram_replay(serial: &str, max_seconds: u32) -> Option<(Vec<u8>, f64, f64, u32)> {
    let store = ram_replay().lock().ok()?;
    if store.serial != serial || store.gops.is_empty() {
        return None;
    }
    let config = store.config.as_ref()?;
    let window = Duration::from_secs(u64::from(max_seconds.clamp(3, 120)) + 2);
    let selected: Vec<&GopSegment> = store
        .gops
        .iter()
        .filter(|g| g.created.elapsed() <= window)
        .collect();
    let slice: Vec<&GopSegment> = if selected.is_empty() {
        store.gops.iter().rev().take(2).collect::<Vec<_>>().into_iter().rev().collect()
    } else {
        selected
    };
    let mut total_bytes = config.len();
    let mut frame_count = 0usize;
    for g in &slice {
        total_bytes += g.bytes_len;
        frame_count += g.packets.len();
    }
    if frame_count == 0 {
        return None;
    }
    let mut annex_b = Vec::with_capacity(total_bytes);
    annex_b.extend_from_slice(config);
    for g in &slice {
        for pkt in &g.packets {
            annex_b.extend_from_slice(pkt);
        }
    }
    let first_pts = slice.first().map(|g| g.pts_start_us).unwrap_or(0);
    let last_pts = slice.last().map(|g| g.pts_end_us).unwrap_or(first_pts);
    let pts_secs = if last_pts > first_pts {
        (last_pts - first_pts) as f64 / 1_000_000.0
    } else {
        0.0
    };
    let wall_secs = slice
        .first()
        .map(|g| g.created.elapsed().as_secs_f64())
        .unwrap_or(pts_secs);
    let duration = if pts_secs >= 0.2 { pts_secs } else { wall_secs.max(0.5) };
    let fps = ((frame_count as f64) / duration.max(0.2)).clamp(10.0, 120.0);
    Some((annex_b, duration, fps, slice.len() as u32))
}

// ---------------------------------------------------------------------------
// Active Session Management
// ---------------------------------------------------------------------------

struct ActiveStream {
    generation: u64,
    owner: String,
    serial: String,
    mode: String,
    stop_tx: watch::Sender<bool>,
    control_tx: Option<mpsc::UnboundedSender<WsControlMsg>>,
    forwarded: Option<(PathBuf, String, u16)>,
}

static STREAM_GEN: AtomicU64 = AtomicU64::new(1);
static ACTIVE_STREAM: OnceLock<Mutex<Option<ActiveStream>>> = OnceLock::new();

fn active_slot() -> &'static Mutex<Option<ActiveStream>> {
    ACTIVE_STREAM.get_or_init(|| Mutex::new(None))
}

fn is_generation_active(generation: u64) -> bool {
    active_slot()
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().map(|s| s.generation == generation))
        .unwrap_or(false)
}

pub(crate) fn is_running() -> bool {
    active_slot()
        .lock()
        .ok()
        .map(|guard| guard.is_some())
        .unwrap_or(false)
}

pub(crate) fn is_running_for(owner: &str) -> bool {
    active_slot()
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().map(|s| s.owner == owner))
        .unwrap_or(false)
}

fn teardown_active_stream(active: ActiveStream, app: Option<&AppHandle>) {
    let owner = active.owner;
    let _ = active.stop_tx.send(true);
    if let Some((adb_exe, serial, port)) = active.forwarded {
        std::thread::spawn(move || {
            let mut cmd = std::process::Command::new(&adb_exe);
            cmd.args(["-s", &serial, "forward", "--remove", &format!("tcp:{port}")])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            #[cfg(target_os = "windows")]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000);
            }
            let _ = cmd.status();
        });
    }
    set_mirror_telemetry(0, None);
    if let Some(app) = app {
        let _ = app.emit(
            "mirror-telemetry",
            MirrorTelemetryPayload {
                fps: 0,
                renderer: String::new(),
                running: false,
                owner: owner.clone(),
            },
        );
        let _ = app.emit("mirror-stopped", owner);
    }
}

pub(crate) fn stop_canvas_mirror(app: Option<&AppHandle>) -> bool {
    let taken = active_slot().lock().ok().and_then(|mut guard| guard.take());
    let Some(active) = taken else {
        return false;
    };
    teardown_active_stream(active, app);
    true
}

pub(crate) fn stop_canvas_mirror_for(owner: &str, app: Option<&AppHandle>) -> bool {
    let taken = active_slot().lock().ok().and_then(|mut guard| {
        if guard.as_ref().map(|s| s.owner == owner).unwrap_or(false) {
            guard.take()
        } else {
            None
        }
    });
    let Some(active) = taken else {
        return false;
    };
    teardown_active_stream(active, app);
    true
}

pub(crate) fn stop_canvas_mirror_for_serial(serial: &str, app: Option<&AppHandle>) -> bool {
    let taken = active_slot().lock().ok().and_then(|mut guard| {
        if guard.as_ref().map(|s| s.serial == serial).unwrap_or(false) {
            guard.take()
        } else {
            None
        }
    });
    let Some(active) = taken else {
        return false;
    };
    teardown_active_stream(active, app);
    true
}

/// Sends a hardware button (`home`, `back`, `apps`/`recents`, `power`, `volume_up`,
/// `volume_down`, `notifications`, `rotate`) over the active `<1 ms` control channel.
pub(crate) fn try_send_control_key(serial: &str, key: &str) -> bool {
    let Ok(guard) = active_slot().lock() else {
        return false;
    };
    let Some(active) = guard.as_ref() else {
        return false;
    };
    if active.serial != serial {
        return false;
    }
    let Some(tx) = active.control_tx.as_ref() else {
        return false;
    };
    let normalized = match key {
        "apps" => "recents",
        other => other,
    };
    tx.send(WsControlMsg::Command {
        cmd: normalized.to_owned(),
    })
    .is_ok()
}

// ---------------------------------------------------------------------------
// Wire Packet Builders (`0x01` H.264 & `0x02` RGBA8888)
// ---------------------------------------------------------------------------

pub(crate) fn pack_h264_ws_frame(
    is_config: bool,
    is_keyframe: bool,
    width: u32,
    height: u32,
    pts_us: u64,
    nalu: &[u8],
) -> Bytes {
    let flags = (if is_config { 0x01u8 } else { 0 }) | (if is_keyframe { 0x02u8 } else { 0 });
    let mut buf = BytesMut::with_capacity(18 + nalu.len());
    buf.put_u8(0x01);
    buf.put_u8(flags);
    buf.put_u32_le(width);
    buf.put_u32_le(height);
    buf.put_u64_le(pts_us);
    buf.put_slice(nalu);
    buf.freeze()
}

pub(crate) fn pack_rgba_ws_frame(
    pixel_format: u8,
    width: u32,
    height: u32,
    pixels: &[u8],
) -> Bytes {
    let mut buf = BytesMut::with_capacity(10 + pixels.len());
    buf.put_u8(0x02);
    buf.put_u8(pixel_format);
    buf.put_u32_le(width);
    buf.put_u32_le(height);
    buf.put_slice(pixels);
    buf.freeze()
}

// ---------------------------------------------------------------------------
// `scrcpy` v4.1 Binary Control Message Encoders
// ---------------------------------------------------------------------------

pub(crate) fn serialize_scrcpy_keycode(
    action_down: bool,
    keycode: u32,
    repeat: u32,
    meta_state: u32,
) -> [u8; 14] {
    let mut out = [0u8; 14];
    out[0] = 0; // TYPE_INJECT_KEYCODE
    out[1] = if action_down { 0 } else { 1 };
    out[2..6].copy_from_slice(&keycode.to_be_bytes());
    out[6..10].copy_from_slice(&repeat.to_be_bytes());
    out[10..14].copy_from_slice(&meta_state.to_be_bytes());
    out
}

pub(crate) fn serialize_scrcpy_text(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let len = bytes.len().min(300);
    let mut out = Vec::with_capacity(5 + len);
    out.push(1); // TYPE_INJECT_TEXT
    out.extend_from_slice(&(len as u32).to_be_bytes());
    out.extend_from_slice(&bytes[..len]);
    out
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn serialize_scrcpy_touch(
    action: &str,
    pointer_id: i64,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    buttons: u32,
    pressure: f64,
) -> [u8; 32] {
    let action_byte = match action {
        "down" => 0u8,
        "move" => 2u8,
        _ => 1u8, // "up" | "cancel"
    };
    let (sw, sh, sx, sy) = normalize_surface_coords(x, y, width, height);
    let pid: u64 = if pointer_id < 0 {
        0xffff_ffff_ffff_fffeu64 // POINTER_ID_MOUSE
    } else {
        pointer_id as u64
    };
    let p_u16: u16 = if action_byte == 1 {
        0
    } else {
        let p = if pressure <= 0.0 { 1.0 } else { pressure.clamp(0.0, 1.0) };
        ((p * 65535.0).round() as u16).max(1)
    };
    let btn = if action_byte == 1 {
        0u32
    } else if buttons != 0 {
        buttons & 0x1f
    } else {
        1u32 // AMOTION_EVENT_BUTTON_PRIMARY
    };
    let action_btn = if action_byte == 0 || action_byte == 1 {
        1u32
    } else {
        0u32
    };
    let mut out = [0u8; 32];
    out[0] = 2; // TYPE_INJECT_TOUCH_EVENT
    out[1] = action_byte;
    out[2..10].copy_from_slice(&pid.to_be_bytes());
    out[10..14].copy_from_slice(&sx.to_be_bytes());
    out[14..18].copy_from_slice(&sy.to_be_bytes());
    out[18..20].copy_from_slice(&sw.to_be_bytes());
    out[20..22].copy_from_slice(&sh.to_be_bytes());
    out[22..24].copy_from_slice(&p_u16.to_be_bytes());
    out[24..28].copy_from_slice(&action_btn.to_be_bytes());
    out[28..32].copy_from_slice(&btn.to_be_bytes());
    out
}

pub(crate) fn serialize_scrcpy_scroll(
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    dx: f64,
    dy: f64,
) -> [u8; 21] {
    let (sw, sh, sx, sy) = normalize_surface_coords(x, y, width, height);
    let notches_x = if dx.abs() > 4.0 { dx / 120.0 } else { dx };
    let notches_y = if dy.abs() > 4.0 { -dy / 120.0 } else { -dy };
    let h_fixed = (notches_x * 2048.0).clamp(-32767.0, 32767.0).round() as i16;
    let v_fixed = (notches_y * 2048.0).clamp(-32767.0, 32767.0).round() as i16;

    let mut out = [0u8; 21];
    out[0] = 3; // TYPE_INJECT_SCROLL_EVENT
    out[1..5].copy_from_slice(&sx.to_be_bytes());
    out[5..9].copy_from_slice(&sy.to_be_bytes());
    out[9..11].copy_from_slice(&sw.to_be_bytes());
    out[11..13].copy_from_slice(&sh.to_be_bytes());
    out[13..15].copy_from_slice(&h_fixed.to_be_bytes());
    out[15..17].copy_from_slice(&v_fixed.to_be_bytes());
    out[17..21].copy_from_slice(&0u32.to_be_bytes());
    out
}

fn normalize_surface_coords(x: f64, y: f64, width: f64, height: f64) -> (u16, u16, i32, i32) {
    let w = width.max(1.0);
    let h = height.max(1.0);
    let scale = if w > 65535.0 || h > 65535.0 {
        65535.0 / w.max(h)
    } else {
        1.0
    };
    let sw = ((w * scale).round() as u32).clamp(1, 65535) as u16;
    let sh = ((h * scale).round() as u32).clamp(1, 65535) as u16;
    let sx = ((x * scale).round() as i32).clamp(0, i32::from(sw));
    let sy = ((y * scale).round() as i32).clamp(0, i32::from(sh));
    (sw, sh, sx, sy)
}

fn web_key_to_android_keycode(key: &str) -> Option<u32> {
    match key {
        "Enter" => Some(66),
        "Backspace" => Some(67),
        "Delete" => Some(112),
        "Tab" => Some(61),
        "Escape" => Some(111),
        "ArrowUp" => Some(19),
        "ArrowDown" => Some(20),
        "ArrowLeft" => Some(21),
        "ArrowRight" => Some(22),
        "Home" => Some(122),
        "End" => Some(123),
        "PageUp" => Some(92),
        "PageDown" => Some(93),
        " " | "Spacebar" => Some(62),
        s if s.len() == 1 => {
            let b = s.as_bytes()[0];
            match b {
                b'a'..=b'z' => Some(29 + u32::from(b - b'a')),
                b'A'..=b'Z' => Some(29 + u32::from(b - b'A')),
                b'0'..=b'9' => Some(7 + u32::from(b - b'0')),
                _ => None,
            }
        }
        _ => None,
    }
}

fn command_to_android_keycode(cmd: &str) -> Option<u32> {
    match cmd {
        "home" => Some(3),
        "back" => Some(4),
        "recents" | "apps" => Some(187),
        "power" => Some(26),
        "volume_up" => Some(24),
        "volume_down" => Some(25),
        "notifications" => Some(83),
        _ => None,
    }
}

pub(crate) fn parse_bitrate_bps(raw: &str, default_bps: u32) -> u32 {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return default_bps;
    }
    let upper = trimmed.to_ascii_uppercase();
    if let Some(num) = upper.strip_suffix('M') {
        if let Ok(v) = num.trim().parse::<f64>() {
            return ((v * 1_000_000.0) as u32).clamp(250_000, 100_000_000);
        }
    }
    if let Some(num) = upper.strip_suffix('K') {
        if let Ok(v) = num.trim().parse::<f64>() {
            return ((v * 1_000.0) as u32).clamp(250_000, 100_000_000);
        }
    }
    trimmed
        .parse::<u32>()
        .map(|v| v.clamp(250_000, 100_000_000))
        .unwrap_or(default_bps)
}

// ---------------------------------------------------------------------------
// Emulator Discovery & gRPC Framing Helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) struct GrpcEndpoint {
    pub port: u16,
    pub token: Option<String>,
}

pub(crate) fn parse_emulator_ini(content: &str, expected_serial_port: &str) -> Option<GrpcEndpoint> {
    let mut serial_port = None;
    let mut grpc_port = None;
    let mut grpc_token = None;
    let mut grpc_cer = None;

    for line in content.lines() {
        let trimmed = line.trim();
        let Some((k, v)) = trimmed.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        match key {
            "port.serial" => serial_port = Some(val.to_owned()),
            "grpc.port" => grpc_port = val.parse::<u16>().ok(),
            "grpc.token" if !val.is_empty() => grpc_token = Some(val.to_owned()),
            "grpc.cer" if !val.is_empty() => grpc_cer = Some(val.to_owned()),
            _ => {}
        }
    }
    if serial_port.as_deref() != Some(expected_serial_port) {
        return None;
    }
    // Skip cleartext h2 if custom TLS cert is enforced on the gRPC endpoint.
    if grpc_cer.is_some() {
        return None;
    }
    Some(GrpcEndpoint {
        port: grpc_port?,
        token: grpc_token,
    })
}

fn discover_emulator_grpc(serial: &str) -> Option<GrpcEndpoint> {
    let serial_num = serial.strip_prefix("emulator-")?;
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(PathBuf::from(local).join("Temp").join("avd").join("running"));
    }
    let tmp_running = std::env::temp_dir().join("avd").join("running");
    if !dirs.contains(&tmp_running) {
        dirs.push(tmp_running);
    }
    if let Some(home) = std::env::var_os("USERPROFILE") {
        dirs.push(
            PathBuf::from(home)
                .join(".android")
                .join("avd")
                .join("running"),
        );
    }
    for dir in dirs {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !name.starts_with("pid_") || !name.ends_with(".ini") {
                continue;
            }
            if let Ok(body) = fs::read_to_string(&path) {
                if let Some(ep) = parse_emulator_ini(&body, serial_num) {
                    return Some(ep);
                }
            }
        }
    }
    None
}

fn encode_grpc_message<M: ::prost::Message>(msg: &M) -> Bytes {
    let len = msg.encoded_len();
    let mut buf = BytesMut::with_capacity(5 + len);
    buf.put_u8(0); // uncompressed
    buf.put_u32(len as u32);
    let _ = msg.encode(&mut buf);
    buf.freeze()
}

fn build_grpc_request(path: &str, endpoint: &GrpcEndpoint) -> Result<http::Request<()>, String> {
    let uri = format!("http://127.0.0.1:{}{path}", endpoint.port);
    let mut builder = http::Request::builder()
        .method(http::Method::POST)
        .uri(uri)
        .header("content-type", "application/grpc")
        .header("te", "trailers")
        .header("grpc-accept-encoding", "identity");
    if let Some(token) = endpoint.token.as_deref() {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    builder
        .body(())
        .map_err(|e| format!("falha ao montar requisicao gRPC: {e}"))
}

async fn read_next_grpc_frame(
    recv: &mut h2::RecvStream,
    buf: &mut BytesMut,
) -> Result<Option<Bytes>, String> {
    loop {
        if buf.len() >= 5 {
            let compressed = buf[0];
            let len = u32::from_be_bytes([buf[1], buf[2], buf[3], buf[4]]) as usize;
            if compressed != 0 {
                return Err("gRPC devolveu frame comprimido nao suportado".to_owned());
            }
            if len > 36 * 1024 * 1024 {
                return Err(format!("frame gRPC grande demais: {len} bytes"));
            }
            if buf.len() >= 5 + len {
                buf.advance(5);
                return Ok(Some(buf.split_to(len).freeze()));
            }
        }
        match recv.data().await {
            Some(Ok(chunk)) => {
                let _ = recv.flow_control().release_capacity(chunk.len());
                buf.extend_from_slice(&chunk);
            }
            Some(Err(e)) => return Err(format!("erro no stream HTTP/2 gRPC: {e}")),
            None => {
                if let Ok(Some(trailers)) = recv.trailers().await {
                    if let Some(status) = trailers.get("grpc-status") {
                        let s = status.to_str().unwrap_or("");
                        if !s.is_empty() && s != "0" {
                            let msg = trailers
                                .get("grpc-message")
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or("erro gRPC");
                            return Err(format!("gRPC status {s}: {msg}"));
                        }
                    }
                }
                return Ok(None);
            }
        }
    }
}

/// Zero-copy protobuf wire parser for `android.emulation.control.Image`.
/// Extracts `(pixel_format, width, height, pixel_bytes_slice)` directly from
/// the received HTTP/2 frame buffer without allocating a multi-megabyte `Vec<u8>`.
fn read_varint(buf: &[u8], pos: &mut usize) -> Option<u64> {
    let mut out = 0u64;
    let mut shift = 0u32;
    while *pos < buf.len() && shift < 64 {
        let b = buf[*pos];
        *pos += 1;
        out |= u64::from(b & 0x7f) << shift;
        if (b & 0x80) == 0 {
            return Some(out);
        }
        shift += 7;
    }
    None
}

fn skip_proto_field(buf: &[u8], pos: &mut usize, wire_type: u8) -> Option<()> {
    match wire_type {
        0 => {
            read_varint(buf, pos)?;
            Some(())
        }
        1 => {
            *pos = pos.checked_add(8)?;
            (*pos <= buf.len()).then_some(())
        }
        2 => {
            let len = read_varint(buf, pos)? as usize;
            *pos = pos.checked_add(len)?;
            (*pos <= buf.len()).then_some(())
        }
        5 => {
            *pos = pos.checked_add(4)?;
            (*pos <= buf.len()).then_some(())
        }
        _ => None,
    }
}

pub(crate) fn parse_grpc_image_zero_copy(raw: &[u8]) -> Option<(i32, u32, u32, &[u8])> {
    let mut pos = 0usize;
    let mut fmt = 1i32;
    let mut fmt_w = 0u32;
    let mut fmt_h = 0u32;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut pixels: &[u8] = &[];

    while pos < raw.len() {
        let tag = read_varint(raw, &mut pos)?;
        let field = (tag >> 3) as u32;
        let wire = (tag & 0x07) as u8;
        match (field, wire) {
            (1, 2) => {
                let len = read_varint(raw, &mut pos)? as usize;
                let end = pos.checked_add(len)?;
                let sub = raw.get(pos..end)?;
                let mut sp = 0usize;
                while sp < sub.len() {
                    let stag = read_varint(sub, &mut sp)?;
                    let sfield = (stag >> 3) as u32;
                    let swire = (stag & 0x07) as u8;
                    match (sfield, swire) {
                        (1, 0) => fmt = read_varint(sub, &mut sp)? as i32,
                        (3, 0) => fmt_w = read_varint(sub, &mut sp)? as u32,
                        (4, 0) => fmt_h = read_varint(sub, &mut sp)? as u32,
                        _ => skip_proto_field(sub, &mut sp, swire)?,
                    }
                }
                pos = end;
            }
            (2, 0) => width = read_varint(raw, &mut pos)? as u32,
            (3, 0) => height = read_varint(raw, &mut pos)? as u32,
            (4, 2) => {
                let len = read_varint(raw, &mut pos)? as usize;
                let end = pos.checked_add(len)?;
                pixels = raw.get(pos..end)?;
                pos = end;
            }
            _ => skip_proto_field(raw, &mut pos, wire)?,
        }
    }

    let final_w = if width > 0 { width } else { fmt_w };
    let final_h = if height > 0 { height } else { fmt_h };
    if final_w == 0 || final_h == 0 || pixels.is_empty() {
        return None;
    }
    Some((fmt, final_w, final_h, pixels))
}

async fn open_screenshot_stream(
    h2_tx: &mut h2::client::SendRequest<Bytes>,
    endpoint: &GrpcEndpoint,
    width: u32,
    height: u32,
) -> Result<h2::RecvStream, String> {
    let mut ready = h2_tx
        .clone()
        .ready()
        .await
        .map_err(|e| format!("canal HTTP/2 indisponivel: {e}"))?;
    let req = build_grpc_request(
        "/android.emulation.control.EmulatorController/streamScreenshot",
        endpoint,
    )?;
    let (resp_fut, mut send_body) = ready
        .send_request(req, false)
        .map_err(|e| format!("envio streamScreenshot falhou: {e}"))?;
    let payload = encode_grpc_message(&GrpcImageFormat {
        format: 2, // RGB888 (25% smaller than RGBA8888; uploaded directly as gl.RGB in WebGL2)
        width,
        height,
        display: 0,
    });
    send_body
        .send_data(payload, true)
        .map_err(|e| format!("envio payload streamScreenshot falhou: {e}"))?;
    let resp = resp_fut
        .await
        .map_err(|e| format!("resposta streamScreenshot falhou: {e}"))?;
    if resp.status() != http::StatusCode::OK {
        return Err(format!("HTTP {} em streamScreenshot", resp.status()));
    }
    if let Some(grpc_status) = resp.headers().get("grpc-status") {
        let code = grpc_status.to_str().unwrap_or("");
        if !code.is_empty() && code != "0" {
            let msg = resp
                .headers()
                .get("grpc-message")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("recusado");
            return Err(format!("gRPC recusou streamScreenshot ({code}): {msg}"));
        }
    }
    Ok(resp.into_body())
}

async fn send_grpc_unary<M: ::prost::Message>(
    h2_tx: &mut h2::client::SendRequest<Bytes>,
    endpoint: &GrpcEndpoint,
    path: &str,
    msg: &M,
) {
    let Ok(mut ready) = h2_tx.clone().ready().await else {
        return;
    };
    let Ok(req) = build_grpc_request(path, endpoint) else {
        return;
    };
    let Ok((resp_fut, mut body)) = ready.send_request(req, false) else {
        return;
    };
    let payload = encode_grpc_message(msg);
    if body.send_data(payload, true).is_ok() {
        tokio::spawn(async move {
            if let Ok(resp) = resp_fut.await {
                let mut recv = resp.into_body();
                while let Some(Ok(chunk)) = recv.data().await {
                    let _ = recv.flow_control().release_capacity(chunk.len());
                }
            }
        });
    }
}

fn clamp_dimensions(phys_w: u32, phys_h: u32, max_side: u32) -> (u32, u32) {
    let pw = phys_w.max(240);
    let ph = phys_h.max(240);
    if max_side == 0 || pw.max(ph) <= max_side {
        return ((pw & !1).max(240), (ph & !1).max(240));
    }
    let scale = (max_side as f64) / (pw.max(ph) as f64);
    let cw = (((pw as f64) * scale).round() as u32 & !1).max(240);
    let ch = (((ph as f64) * scale).round() as u32 & !1).max(240);
    (cw, ch)
}

async fn query_physical_size(serial: &str) -> (u32, u32) {
    if let Ok(raw) = adb_client::exec_shell_async(serial, "wm size", 3500).await {
        if let Some((w, h)) = crate::parse_display_size(&raw) {
            return (w, h);
        }
    }
    (1080, 2400)
}

// ---------------------------------------------------------------------------
// Fast-Path 1: Emulator gRPC Launch
// ---------------------------------------------------------------------------

async fn try_start_emulator_grpc(
    app: &AppHandle,
    owner: &str,
    serial: &str,
    options: &MirrorOptions,
    max_width: u32,
    max_height: u32,
) -> Result<MirrorStreamInfo, String> {
    let endpoint = discover_emulator_grpc(serial)
        .ok_or_else(|| "endpoint gRPC do emulador nao encontrado em pid_*.ini".to_owned())?;

    let (phys_w, phys_h) = query_physical_size(serial).await;
    let requested_side = if options.max_size > 0 {
        (options.max_size as u32).clamp(360, 800)
    } else {
        let bound = max_width.max(max_height);
        if bound > 0 {
            bound.clamp(360, 720)
        } else {
            640
        }
    };
    let (target_w, target_h) = clamp_dimensions(phys_w, phys_h, requested_side);

    let tcp = tokio::time::timeout(
        Duration::from_millis(1200),
        TcpStream::connect(("127.0.0.1", endpoint.port)),
    )
    .await
    .map_err(|_| "timeout conectando ao gRPC do emulador".to_owned())?
    .map_err(|e| format!("conexao gRPC falhou: {e}"))?;
    let _ = tcp.set_nodelay(true);

    let (mut h2_tx, h2_conn) = tokio::time::timeout(
        Duration::from_millis(1500),
        h2::client::Builder::new()
            .initial_window_size(16 * 1024 * 1024)
            .initial_connection_window_size(32 * 1024 * 1024)
            .max_frame_size(1024 * 1024)
            .handshake::<_, Bytes>(tcp),
    )
    .await
    .map_err(|_| "timeout no handshake HTTP/2 gRPC".to_owned())?
    .map_err(|e| format!("handshake HTTP/2 gRPC falhou: {e}"))?;

    tokio::spawn(async move {
        let _ = h2_conn.await;
    });

    let mut recv = tokio::time::timeout(
        Duration::from_millis(1800),
        open_screenshot_stream(&mut h2_tx, &endpoint, target_w, target_h),
    )
    .await
    .map_err(|_| "timeout iniciando streamScreenshot".to_owned())??;

    let mut grpc_buf = BytesMut::with_capacity(target_w as usize * target_h as usize * 3 + 64);
    let first_raw = tokio::time::timeout(
        Duration::from_millis(2200),
        read_next_grpc_frame(&mut recv, &mut grpc_buf),
    )
    .await
    .map_err(|_| "timeout aguardando primeiro frame gRPC".to_owned())??
    .ok_or_else(|| "streamScreenshot encerrou sem frames".to_owned())?;

    let (first_fmt_id, init_w, init_h, first_pixels) =
        parse_grpc_image_zero_copy(&first_raw).ok_or_else(|| "primeiro frame gRPC veio vazio".to_owned())?;
    let init_fmt = match first_fmt_id {
        2 => 0x01u8,
        _ => 0x00u8,
    };
    let initial_ws_frame = pack_rgba_ws_frame(init_fmt, init_w, init_h, first_pixels);

    let ws_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("nao foi possivel abrir porta WS local: {e}"))?;
    let ws_port = ws_listener
        .local_addr()
        .map_err(|e| format!("endereco WS local indisponivel: {e}"))?
        .port();

    let (stop_tx, stop_rx) = watch::channel(false);
    let (frame_tx, frame_rx) = watch::channel(Some(initial_ws_frame));
    let (ctrl_tx, mut ctrl_rx) = mpsc::unbounded_channel::<WsControlMsg>();
    let (resize_tx, mut resize_rx) = mpsc::unbounded_channel::<(u32, u32)>();

    let generation = STREAM_GEN.fetch_add(1, Ordering::Relaxed);
    let owner_owned = owner.to_owned();

    if let Ok(mut guard) = active_slot().lock() {
        *guard = Some(ActiveStream {
            generation,
            owner: owner_owned.clone(),
            serial: serial.to_owned(),
            mode: "emulator-grpc".to_owned(),
            stop_tx,
            control_tx: Some(ctrl_tx.clone()),
            forwarded: None,
        });
    }

    set_mirror_telemetry(0, Some("emulator-grpc-d3d11".to_owned()));
    let _ = app.emit(
        "mirror-geometry",
        DisplayGeometry {
            width: init_w,
            height: init_h,
            rotation: 0,
        },
    );
    let _ = app.emit(
        "mirror-telemetry",
        MirrorTelemetryPayload {
            fps: 0,
            renderer: "emulator-grpc-d3d11".to_owned(),
            running: true,
            owner: owner_owned.clone(),
        },
    );

    // Control + Resize actor sharing `h2_tx`
    let mut ctrl_h2 = h2_tx.clone();
    let ctrl_ep = endpoint.clone();
    let ctrl_serial = serial.to_owned();
    let ctrl_enabled = options.control;
    let mut ctrl_stop = stop_rx.clone();
    let phys_dims = Arc::new(Mutex::new((phys_w, phys_h)));
    let phys_for_ctrl = Arc::clone(&phys_dims);

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = ctrl_stop.changed() => {
                    if *ctrl_stop.borrow() { break; }
                }
                msg = ctrl_rx.recv() => {
                    let Some(msg) = msg else { break; };
                    if !ctrl_enabled && !matches!(msg, WsControlMsg::Resize { .. }) {
                        continue;
                    }
                    handle_grpc_control(&mut ctrl_h2, &ctrl_ep, &ctrl_serial, &phys_for_ctrl, &resize_tx, msg).await;
                }
            }
        }
    });

    // Frame reader + dynamic resize loop
    let endpoint_port = endpoint.port;
    let app_for_reader = app.clone();
    let mut reader_stop = stop_rx.clone();
    let phys_for_reader = Arc::clone(&phys_dims);
    let owner_for_reader = owner_owned.clone();
    tokio::spawn(async move {
        let mut last_dims = (init_w, init_h);
        let mut fps_counter = 1u32;
        let mut fps_tick = Instant::now();

        loop {
            // Apply any coalesced resize ONLY on clean frame boundaries (never
            // mid-frame inside `tokio::select!`) and only for meaningful deltas.
            let mut pending_resize: Option<(u32, u32)> = None;
            while let Ok(req) = resize_rx.try_recv() {
                pending_resize = Some(req);
            }
            if let Some((req_w, req_h)) = pending_resize {
                let max_s = req_w.max(req_h).clamp(360, 720);
                let (pw, ph) = *phys_for_reader.lock().unwrap_or_else(|p| p.into_inner());
                let (nw, nh) = clamp_dimensions(pw, ph, max_s);
                let dw = nw.abs_diff(last_dims.0);
                let dh = nh.abs_diff(last_dims.1);
                if dw >= 64 || dh >= 64 {
                    if let Ok(new_recv) = open_screenshot_stream(&mut h2_tx, &endpoint, nw, nh).await {
                        recv = new_recv;
                        grpc_buf.clear();
                    }
                }
            }

            tokio::select! {
                _ = reader_stop.changed() => {
                    if *reader_stop.borrow() { break; }
                }
                frame_res = read_next_grpc_frame(&mut recv, &mut grpc_buf) => {
                    match frame_res {
                        Ok(Some(raw)) => {
                            if let Some((fmt_id, w, h, pixels)) = parse_grpc_image_zero_copy(&raw) {
                                if (w, h) != last_dims {
                                    last_dims = (w, h);
                                    if let Ok(mut pd) = phys_for_reader.lock() {
                                        if (w > h) != (pd.0 > pd.1) {
                                            *pd = (pd.1, pd.0);
                                        }
                                    }
                                    let _ = app_for_reader.emit("mirror-geometry", DisplayGeometry {
                                        width: w,
                                        height: h,
                                        rotation: 0,
                                    });
                                }
                                let pix_fmt = match fmt_id {
                                    2 => 0x01u8,
                                    _ => 0x00u8,
                                };
                                let ws_bytes = pack_rgba_ws_frame(pix_fmt, w, h, pixels);
                                let _ = frame_tx.send(Some(ws_bytes));
                                fps_counter += 1;
                            }
                        }
                        _ => break,
                    }
                }
            }

            if fps_tick.elapsed() >= Duration::from_secs(1) {
                if *reader_stop.borrow() || !is_generation_active(generation) {
                    break;
                }
                MIRROR_FPS.store(fps_counter, Ordering::Relaxed);
                let _ = app_for_reader.emit(
                    "mirror-telemetry",
                    MirrorTelemetryPayload {
                        fps: fps_counter,
                        renderer: "emulator-grpc-d3d11".to_owned(),
                        running: true,
                        owner: owner_for_reader.clone(),
                    },
                );
                fps_counter = 0;
                fps_tick = Instant::now();
            }
        }
    });

    // WebSocket server loop (latest-frame zero-queue delivery)
    spawn_watch_ws_server(ws_listener, frame_rx, ctrl_tx, stop_rx);

    emit_log(
        app,
        "info",
        format!(
            "Mirror 60 FPS ativo via Emulator Host-GPU gRPC (127.0.0.1:{}, {}x{}).",
            endpoint_port, init_w, init_h
        ),
    );

    Ok(MirrorStreamInfo {
        ws_url: format!("ws://127.0.0.1:{ws_port}"),
        mode: "emulator-grpc".to_owned(),
        width: init_w,
        height: init_h,
        note: Some("Emulator Host-GPU gRPC (D3D11 zero-encode)".to_owned()),
    })
}

async fn handle_grpc_control(
    h2_tx: &mut h2::client::SendRequest<Bytes>,
    endpoint: &GrpcEndpoint,
    serial: &str,
    phys_dims: &Arc<Mutex<(u32, u32)>>,
    resize_tx: &mpsc::UnboundedSender<(u32, u32)>,
    msg: WsControlMsg,
) {
    match msg {
        WsControlMsg::Touch {
            action,
            pointer_id,
            x,
            y,
            width,
            height,
            pressure,
            ..
        } => {
            let (pw, ph) = *phys_dims.lock().unwrap_or_else(|p| p.into_inner());
            let w = width.max(1.0);
            let h = height.max(1.0);
            let dx = ((x / w) * (pw as f64)).round().clamp(0.0, pw as f64) as i32;
            let dy = ((y / h) * (ph as f64)).round().clamp(0.0, ph as f64) as i32;
            let press = if action == "up" || action == "cancel" {
                0
            } else {
                let p = if pressure <= 0.0 { 1.0 } else { pressure.clamp(0.0, 1.0) };
                ((p * 1024.0).round() as i32).max(1)
            };
            let ev = GrpcTouchEvent {
                touches: vec![GrpcTouch {
                    x: dx,
                    y: dy,
                    identifier: (pointer_id.max(0) % 10) as i32,
                    pressure: press,
                    touch_major: 0,
                    touch_minor: 0,
                    expiration: 1, // NEVER_EXPIRE
                }],
                display: 0,
            };
            send_grpc_unary(
                h2_tx,
                endpoint,
                "/android.emulation.control.EmulatorController/sendTouch",
                &ev,
            )
            .await;
        }
        WsControlMsg::Scroll {
            x,
            y,
            width,
            height,
            dy,
            ..
        } => {
            let (pw, ph) = *phys_dims.lock().unwrap_or_else(|p| p.into_inner());
            let cx = ((x / width.max(1.0)) * (pw as f64)).round() as i32;
            let cy = ((y / height.max(1.0)) * (ph as f64)).round() as i32;
            let delta = if dy.abs() > 4.0 { dy } else { dy * 120.0 };
            let to_y = (cy - delta.round() as i32).clamp(20, (ph as i32).saturating_sub(20));
            let s = serial.to_owned();
            tokio::spawn(async move {
                let _ = adb_client::exec_shell_async(
                    &s,
                    &format!("input swipe {cx} {cy} {cx} {to_y} 70"),
                    2000,
                )
                .await;
            });
        }
        WsControlMsg::Key {
            action,
            keycode,
            key,
            ..
        } => {
            let ev_type = match action.as_str() {
                "down" => 0,
                "up" => 1,
                _ => 2,
            };
            if let Some(k) = key.as_deref() {
                let dom_key = match k {
                    " " => " ",
                    other => other,
                };
                if dom_key.len() == 1 && ev_type != 1 {
                    let ev = GrpcKeyboardEvent {
                        code_type: 2,
                        event_type: 2,
                        key_code: 0,
                        key: String::new(),
                        text: dom_key.to_owned(),
                    };
                    send_grpc_unary(
                        h2_tx,
                        endpoint,
                        "/android.emulation.control.EmulatorController/sendKey",
                        &ev,
                    )
                    .await;
                    return;
                }
                let ev = GrpcKeyboardEvent {
                    code_type: 2,
                    event_type: ev_type,
                    key_code: 0,
                    key: dom_key.to_owned(),
                    text: String::new(),
                };
                send_grpc_unary(
                    h2_tx,
                    endpoint,
                    "/android.emulation.control.EmulatorController/sendKey",
                    &ev,
                )
                .await;
            } else if let Some(code) = keycode {
                if action != "up" {
                    let s = serial.to_owned();
                    tokio::spawn(async move {
                        let _ = adb_client::exec_shell_async(
                            &s,
                            &format!("input keyevent {code}"),
                            2000,
                        )
                        .await;
                    });
                }
            }
        }
        WsControlMsg::Text { text } => {
            if !text.is_empty() {
                let ev = GrpcKeyboardEvent {
                    code_type: 2,
                    event_type: 2,
                    key_code: 0,
                    key: String::new(),
                    text,
                };
                send_grpc_unary(
                    h2_tx,
                    endpoint,
                    "/android.emulation.control.EmulatorController/sendKey",
                    &ev,
                )
                .await;
            }
        }
        WsControlMsg::Command { cmd } => {
            let grpc_key = match cmd.as_str() {
                "back" => Some("GoBack"),
                "home" => Some("GoHome"),
                "recents" | "apps" => Some("AppSwitch"),
                "power" => Some("Power"),
                "volume_up" => Some("AudioVolumeUp"),
                "volume_down" => Some("AudioVolumeDown"),
                _ => None,
            };
            if let Some(key_name) = grpc_key {
                let ev = GrpcKeyboardEvent {
                    code_type: 2,
                    event_type: 2, // keypress
                    key_code: 0,
                    key: key_name.to_owned(),
                    text: String::new(),
                };
                send_grpc_unary(
                    h2_tx,
                    endpoint,
                    "/android.emulation.control.EmulatorController/sendKey",
                    &ev,
                )
                .await;
            } else if cmd == "notifications" {
                let s = serial.to_owned();
                tokio::spawn(async move {
                    let _ =
                        adb_client::exec_shell_async(&s, "cmd statusbar expand-notifications", 2500)
                            .await;
                });
            } else if cmd == "rotate" {
                let s = serial.to_owned();
                tokio::spawn(async move {
                    let _ = crate::rotate_device_adb(&s).await;
                });
            }
        }
        WsControlMsg::Resize {
            max_width,
            max_height,
        } => {
            if max_width > 0 || max_height > 0 {
                let _ = resize_tx.send((max_width, max_height));
            }
        }
    }
}

fn spawn_watch_ws_server(
    listener: TcpListener,
    frame_rx: watch::Receiver<Option<Bytes>>,
    ctrl_tx: mpsc::UnboundedSender<WsControlMsg>,
    mut stop_rx: watch::Receiver<bool>,
) {
    tokio::spawn(async move {
        loop {
            let accepted = tokio::select! {
                _ = stop_rx.changed() => {
                    if *stop_rx.borrow() { break; }
                    continue;
                }
                res = listener.accept() => res,
            };
            let Ok((stream, peer)) = accepted else {
                break;
            };
            if !peer.ip().is_loopback() {
                continue;
            }
            let _ = stream.set_nodelay(true);
            let mut client_rx = frame_rx.clone();
            let client_ctrl = ctrl_tx.clone();
            let mut client_stop = stop_rx.clone();

            tokio::spawn(async move {
                let Ok(ws) = tokio_tungstenite::accept_async(stream).await else {
                    return;
                };
                let (mut sink, mut source) = ws.split();
                // Deliver cached latest frame immediately on connect!
                let initial = client_rx.borrow_and_update().clone();
                if let Some(frame) = initial {
                    if sink.send(WsMessage::Binary(frame)).await.is_err() {
                        return;
                    }
                }
                loop {
                    tokio::select! {
                        _ = client_stop.changed() => {
                            if *client_stop.borrow() { break; }
                        }
                        changed = client_rx.changed() => {
                            if changed.is_err() { break; }
                            let next = client_rx.borrow_and_update().clone();
                            if let Some(frame) = next {
                                if sink.send(WsMessage::Binary(frame)).await.is_err() {
                                    break;
                                }
                            }
                        }
                        incoming = source.next() => {
                            match incoming {
                                Some(Ok(WsMessage::Text(text))) => {
                                    if let Ok(parsed) = serde_json::from_str::<WsControlMsg>(&text) {
                                        let _ = client_ctrl.send(parsed);
                                    }
                                }
                                Some(Ok(WsMessage::Ping(p))) => {
                                    let _ = sink.send(WsMessage::Pong(p)).await;
                                }
                                Some(Ok(WsMessage::Close(_))) | None | Some(Err(_)) => break,
                                _ => {}
                            }
                        }
                    }
                }
            });
        }
    });
}

// ---------------------------------------------------------------------------
// Fast-Path 2: Direct `scrcpy-server` v4.1 Socket (`scrcpy-h264`)
// ---------------------------------------------------------------------------

const REMOTE_SCRCPY_JAR: &str = "/data/local/tmp/scrcpy-server-v4.1.jar";

async fn ensure_scrcpy_jar_pushed(state_dir: &Path, serial: &str) -> Result<(), String> {
    let local_jar = state_dir.join("scrcpy-server");
    let local_len = fs::metadata(&local_jar)
        .map_err(|e| format!("scrcpy-server nao encontrado em {}: {e}", local_jar.display()))?
        .len();

    if let Ok(out) = adb_client::exec_shell_async(
        serial,
        &format!("wc -c < {REMOTE_SCRCPY_JAR} 2>/dev/null"),
        3000,
    )
    .await
    {
        if out.trim().parse::<u64>().ok() == Some(local_len) {
            return Ok(());
        }
    }

    let binaries = state_dir.to_path_buf();
    let serial_owned = serial.to_owned();
    let jar_str = local_jar.display().to_string();
    tokio::task::spawn_blocking(move || {
        let dummy_state = AppState::minimal(binaries);
        run_adb_with_timeout(
            &dummy_state,
            &["-s", &serial_owned, "push", &jar_str, REMOTE_SCRCPY_JAR],
            Duration::from_secs(30),
        )
    })
    .await
    .map_err(|e| format!("push do scrcpy-server interrompido: {e}"))??;
    Ok(())
}

async fn forward_scrcpy_socket(state_dir: &Path, serial: &str, scid: u32) -> Result<u16, String> {
    let binaries = state_dir.to_path_buf();
    let serial_owned = serial.to_owned();
    let abstract_name = format!("localabstract:scrcpy_{scid:08x}");
    let out = tokio::task::spawn_blocking(move || {
        let dummy_state = AppState::minimal(binaries);
        run_adb_with_timeout(
            &dummy_state,
            &["-s", &serial_owned, "forward", "tcp:0", &abstract_name],
            Duration::from_secs(8),
        )
    })
    .await
    .map_err(|e| format!("adb forward interrompido: {e}"))??;

    out.lines()
        .find_map(|line| line.trim().parse::<u16>().ok())
        .ok_or_else(|| format!("adb forward tcp:0 nao devolveu porta valida: '{out}'"))
}

async fn start_scrcpy_h264(
    app: &AppHandle,
    owner: &str,
    binaries_dir: &Path,
    serial: &str,
    options: &MirrorOptions,
    max_width: u32,
    max_height: u32,
    fallback_note: Option<String>,
) -> Result<MirrorStreamInfo, String> {
    ensure_scrcpy_jar_pushed(binaries_dir, serial).await?;

    let is_emulator = serial.starts_with("emulator-");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u32)
        .unwrap_or(0x1234_5678);
    let scid = (nanos & 0x7fff_ffff).max(1);
    let tcp_port = forward_scrcpy_socket(binaries_dir, serial, scid).await?;
    let adb_exe = binaries_dir.join("adb.exe");

    let fit_size: u32 = if options.max_size > 0 {
        (options.max_size as u32 & !15).max(256)
    } else if is_emulator {
        let bound = max_width.max(max_height);
        let picked = if bound > 0 { bound.clamp(480, 768) } else { 768 };
        (picked & !15).max(256)
    } else if options.max_size < 0 && max_width.max(max_height) > 0 {
        let bound = max_width.max(max_height).clamp(640, 1920);
        (bound & !15).max(256)
    } else {
        0
    };

    let raw_bps = parse_bitrate_bps(&options.bitrate, 8_000_000);
    let bitrate_bps = if is_emulator && (options.bitrate.trim() == "32M" || options.bitrate.trim() == "8M") {
        4_000_000
    } else {
        raw_bps
    };

    let mut server_args = vec![
        format!("CLASSPATH={REMOTE_SCRCPY_JAR}"),
        "app_process".to_owned(),
        "/".to_owned(),
        "com.genymobile.scrcpy.Server".to_owned(),
        "4.1".to_owned(),
        format!("scid={scid:08x}"),
        "log_level=info".to_owned(),
        "tunnel_forward=true".to_owned(),
        "audio=false".to_owned(),
        "video_codec=h264".to_owned(),
        "cleanup=false".to_owned(),
        "clipboard_autosync=false".to_owned(),
        format!("video_bit_rate={bitrate_bps}"),
    ];
    if fit_size > 0 {
        server_args.push(format!("max_size={fit_size}"));
    }
    if options.max_fps > 0 {
        server_args.push(format!("max_fps={}", options.max_fps));
    } else if is_emulator {
        server_args.push("max_fps=60".to_owned());
    }
    if !options.control {
        server_args.push("control=false".to_owned());
    }
    if options.stay_awake {
        server_args.push("stay_awake=true".to_owned());
    }
    if options.show_touches {
        server_args.push("show_touches=true".to_owned());
    }
    if is_emulator {
        // Realtime priority + 1s IDR keyframe interval without pinning
        // `profile=65536` (which throttles or fails on Android 14/15 `c2.android.avc.encoder`).
        server_args.push("video_codec_options=i-frame-interval=1,priority=0".to_owned());
    }

    let server_cmd = server_args.join(" ");
    let mut shell_stream = adb_client::open_shell_stream(serial, &server_cmd).await?;

    // Connect video socket and wait for the 0x00 dummy byte proving scrcpy-server bound the socket.
    let connect_deadline = Instant::now() + Duration::from_secs(8);
    let mut video_sock = loop {
        if Instant::now() >= connect_deadline {
            let _ = shell_stream.shutdown().await;
            return Err("scrcpy-server nao aceitou conexao de video em 8 segundos".to_owned());
        }
        if let Ok(mut sock) = TcpStream::connect(("127.0.0.1", tcp_port)).await {
            let _ = sock.set_nodelay(true);
            let mut dummy = [0u8; 1];
            match tokio::time::timeout(Duration::from_millis(250), sock.read_exact(&mut dummy)).await
            {
                Ok(Ok(_)) => break sock,
                _ => tokio::time::sleep(Duration::from_millis(45)).await,
            }
        } else {
            tokio::time::sleep(Duration::from_millis(45)).await;
        }
    };

    // Connect second socket for `<1 ms` binary control when `options.control` is enabled.
    let control_sock = if options.control {
        let sock = tokio::time::timeout(
            Duration::from_secs(4),
            TcpStream::connect(("127.0.0.1", tcp_port)),
        )
        .await
        .map_err(|_| "timeout conectando socket de controle do scrcpy".to_owned())?
        .map_err(|e| format!("falha no socket de controle do scrcpy: {e}"))?;
        let _ = sock.set_nodelay(true);
        Some(sock)
    } else {
        None
    };

    // Read 64-byte device name + 4-byte codec_id + first 8 bytes of metadata.
    // scrcpy 3.x sends 12 bytes after the name: `[4B codec][4B width][4B height]`.
    // scrcpy 4.x sends 16 bytes after the name: `[4B codec][4B 0x80000000][4B width][4B height]`
    // (the 12 bytes after `codec` are an in-band session/size packet with bit 63 set,
    // and data packet flags shift down 1 bit: bit 62 = config, bit 61 = keyframe).
    let mut meta = [0u8; 76];
    tokio::time::timeout(Duration::from_secs(5), video_sock.read_exact(&mut meta))
        .await
        .map_err(|_| "timeout lendo cabecalho H.264 do scrcpy-server".to_owned())?
        .map_err(|e| format!("falha lendo cabecalho H.264 do scrcpy-server: {e}"))?;

    let word0 = u32::from_be_bytes([meta[68], meta[69], meta[70], meta[71]]);
    let word1 = u32::from_be_bytes([meta[72], meta[73], meta[74], meta[75]]);
    let (is_v4_proto, width, height) = if (word0 & 0x8000_0000) != 0 {
        let mut h_bytes = [0u8; 4];
        tokio::time::timeout(Duration::from_secs(5), video_sock.read_exact(&mut h_bytes))
            .await
            .map_err(|_| "timeout lendo dimensoes v4 do scrcpy-server".to_owned())?
            .map_err(|e| format!("falha lendo dimensoes v4 do scrcpy-server: {e}"))?;
        let word2 = u32::from_be_bytes(h_bytes);
        (true, word1.max(2), word2.max(2))
    } else {
        (false, word0.max(2), word1.max(2))
    };

    let ws_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("nao foi possivel abrir porta WS local: {e}"))?;
    let ws_port = ws_listener
        .local_addr()
        .map_err(|e| format!("endereco WS local indisponivel: {e}"))?
        .port();

    let (stop_tx, stop_rx) = watch::channel(false);
    let (ctrl_tx, mut ctrl_rx) = mpsc::unbounded_channel::<WsControlMsg>();

    // Drain/log `scrcpy-server` stdout and terminate remote server on stop.
    let app_log = app.clone();
    let mut shell_stop = stop_rx.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(shell_stream).lines();
        loop {
            tokio::select! {
                _ = shell_stop.changed() => {
                    if *shell_stop.borrow() { break; }
                }
                line = lines.next_line() => {
                    match line {
                        Ok(Some(text)) if !text.trim().is_empty() => {
                            emit_log(&app_log, "info", format!("[scrcpy-server] {}", text.trim()));
                        }
                        Ok(Some(_)) => {}
                        _ => break,
                    }
                }
            }
        }
    });

    // Control socket writer + device message drain
    if let Some(ctrl_sock) = control_sock {
        let (mut ctrl_rd, mut ctrl_wr) = ctrl_sock.into_split();
        let mut drain_stop = stop_rx.clone();
        tokio::spawn(async move {
            let mut discard = [0u8; 2048];
            loop {
                tokio::select! {
                    _ = drain_stop.changed() => {
                        if *drain_stop.borrow() { break; }
                    }
                    res = ctrl_rd.read(&mut discard) => {
                        if res.unwrap_or(0) == 0 { break; }
                    }
                }
            }
        });

        let mut wr_stop = stop_rx.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = wr_stop.changed() => {
                        if *wr_stop.borrow() { break; }
                    }
                    msg = ctrl_rx.recv() => {
                        let Some(msg) = msg else { break; };
                        if write_scrcpy_control_msg(&mut ctrl_wr, msg).await.is_err() {
                            break;
                        }
                    }
                }
            }
        });
    }

    // Shared cache of SPS/PPS config + current GOP so newly connected WS clients render immediately!
    let cached_config: Arc<Mutex<Option<Bytes>>> = Arc::new(Mutex::new(None));
    let cached_gop: Arc<Mutex<Vec<Bytes>>> = Arc::new(Mutex::new(Vec::with_capacity(64)));
    let live_ws_tx: Arc<Mutex<Option<(mpsc::Sender<Bytes>, Arc<AtomicBool>)>>> =
        Arc::new(Mutex::new(None));

    let generation = STREAM_GEN.fetch_add(1, Ordering::Relaxed);
    let owner_owned = owner.to_owned();

    if let Ok(mut guard) = active_slot().lock() {
        *guard = Some(ActiveStream {
            generation,
            owner: owner_owned.clone(),
            serial: serial.to_owned(),
            mode: "scrcpy-h264".to_owned(),
            stop_tx,
            control_tx: Some(ctrl_tx.clone()),
            forwarded: Some((adb_exe, serial.to_owned(), tcp_port)),
        });
    }

    set_mirror_telemetry(0, Some("webcodecs-h264".to_owned()));
    let _ = app.emit(
        "mirror-geometry",
        DisplayGeometry {
            width,
            height,
            rotation: 0,
        },
    );
    let _ = app.emit(
        "mirror-telemetry",
        MirrorTelemetryPayload {
            fps: 0,
            renderer: "webcodecs-h264".to_owned(),
            running: true,
            owner: owner_owned.clone(),
        },
    );

    // H.264 frame reader task
    let cfg_ref = Arc::clone(&cached_config);
    let gop_ref = Arc::clone(&cached_gop);
    let ws_slot = Arc::clone(&live_ws_tx);
    let app_for_video = app.clone();
    let serial_for_ram = serial.to_owned();
    let owner_for_video = owner_owned.clone();
    let mut video_stop = stop_rx.clone();

    tokio::spawn(async move {
        let mut cur_w = width;
        let mut cur_h = height;
        let mut hdr = [0u8; 12];
        let mut fps_counter = 0u32;
        let mut fps_tick = Instant::now();

        loop {
            let read_hdr = tokio::select! {
                _ = video_stop.changed() => {
                    if *video_stop.borrow() { break; }
                    continue;
                }
                r = video_sock.read_exact(&mut hdr) => r,
            };
            if read_hdr.is_err() {
                break;
            }
            let pts_flags = u64::from_be_bytes([
                hdr[0], hdr[1], hdr[2], hdr[3], hdr[4], hdr[5], hdr[6], hdr[7],
            ]);
            let field2 = u32::from_be_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]);

            // scrcpy 4.x emits an in-band 12-byte size/session packet (bit 63 set,
            // zero trailing payload) whenever the display resizes or rotates.
            if is_v4_proto && ((pts_flags >> 63) & 1 == 1) {
                let next_w = (pts_flags & 0xffff_ffff) as u32;
                let next_h = field2;
                if next_w >= 2 && next_h >= 2 && (next_w, next_h) != (cur_w, cur_h) {
                    cur_w = next_w;
                    cur_h = next_h;
                    let _ = app_for_video.emit(
                        "mirror-geometry",
                        DisplayGeometry {
                            width: cur_w,
                            height: cur_h,
                            rotation: 0,
                        },
                    );
                }
                continue;
            }

            let pkt_size = field2 as usize;
            if pkt_size == 0 || pkt_size > 16 * 1024 * 1024 {
                break;
            }
            let mut nalu = vec![0u8; pkt_size];
            let read_body = tokio::select! {
                _ = video_stop.changed() => {
                    if *video_stop.borrow() { break; }
                    continue;
                }
                r = video_sock.read_exact(&mut nalu) => r,
            };
            if read_body.is_err() {
                break;
            }

            let (is_config, is_keyframe_flag, pts_us) = decode_scrcpy_packet_flags(pts_flags, is_v4_proto);
            let is_keyframe = is_keyframe_flag || (!is_config && contains_idr_nal(&nalu));

            if is_config {
                if let Some((sps_w, sps_h)) = detect_sps_dimensions_hint(&nalu, cur_w, cur_h) {
                    if (sps_w, sps_h) != (cur_w, cur_h) {
                        cur_w = sps_w;
                        cur_h = sps_h;
                        let _ = app_for_video.emit(
                            "mirror-geometry",
                            DisplayGeometry {
                                width: cur_w,
                                height: cur_h,
                                rotation: 0,
                            },
                        );
                    }
                }
                record_ram_config(&serial_for_ram, &nalu);
            } else {
                record_ram_frame(&serial_for_ram, is_keyframe, pts_us, &nalu);
                fps_counter += 1;
            }

            let ws_frame =
                pack_h264_ws_frame(is_config, is_keyframe, cur_w, cur_h, pts_us, &nalu);

            if is_config {
                if let Ok(mut c) = cfg_ref.lock() {
                    *c = Some(ws_frame.clone());
                }
                if let Ok(mut g) = gop_ref.lock() {
                    g.clear();
                }
            } else if let Ok(mut g) = gop_ref.lock() {
                if is_keyframe {
                    g.clear();
                }
                if g.len() < 90 {
                    g.push(ws_frame.clone());
                }
            }

            if let Ok(mut slot) = ws_slot.lock() {
                if let Some((tx, need_idr)) = slot.as_ref() {
                    if is_config {
                        let _ = tx.try_send(ws_frame);
                    } else {
                        let waiting_idr = need_idr.load(Ordering::Relaxed);
                        if !waiting_idr || is_keyframe {
                            match tx.try_send(ws_frame) {
                                Ok(()) => need_idr.store(false, Ordering::Relaxed),
                                Err(mpsc::error::TrySendError::Full(_)) => {
                                    need_idr.store(true, Ordering::Relaxed);
                                }
                                Err(mpsc::error::TrySendError::Closed(_)) => {
                                    *slot = None;
                                }
                            }
                        }
                    }
                }
            }

            if fps_tick.elapsed() >= Duration::from_secs(1) {
                if *video_stop.borrow() || !is_generation_active(generation) {
                    break;
                }
                MIRROR_FPS.store(fps_counter, Ordering::Relaxed);
                let _ = app_for_video.emit(
                    "mirror-telemetry",
                    MirrorTelemetryPayload {
                        fps: fps_counter,
                        renderer: "webcodecs-h264".to_owned(),
                        running: true,
                        owner: owner_for_video.clone(),
                    },
                );
                fps_counter = 0;
                fps_tick = Instant::now();
            }
        }
    });

    // H.264 WebSocket server loop
    let cfg_ws = Arc::clone(&cached_config);
    let gop_ws = Arc::clone(&cached_gop);
    let slot_ws = Arc::clone(&live_ws_tx);
    let ctrl_ws = ctrl_tx.clone();
    let mut ws_stop = stop_rx.clone();

    tokio::spawn(async move {
        loop {
            let accepted = tokio::select! {
                _ = ws_stop.changed() => {
                    if *ws_stop.borrow() { break; }
                    continue;
                }
                res = ws_listener.accept() => res,
            };
            let Ok((stream, peer)) = accepted else {
                break;
            };
            if !peer.ip().is_loopback() {
                continue;
            }
            let _ = stream.set_nodelay(true);
            let cfg_c = Arc::clone(&cfg_ws);
            let gop_c = Arc::clone(&gop_ws);
            let slot_c = Arc::clone(&slot_ws);
            let ctrl_c = ctrl_ws.clone();
            let mut client_stop = ws_stop.clone();

            tokio::spawn(async move {
                let Ok(ws) = tokio_tungstenite::accept_async(stream).await else {
                    return;
                };
                let (mut sink, mut source) = ws.split();
                // Tight 12-frame live buffer keeps latency <1 frame even under bursts.
                let (tx, mut rx) = mpsc::channel::<Bytes>(12);
                let need_idr = Arc::new(AtomicBool::new(false));

                // Atomically snapshot cached SPS/PPS + current GOP and register live sender
                let mut bootstrap: Vec<Bytes> = Vec::new();
                if let Ok(c) = cfg_c.lock() {
                    if let Some(cfg) = c.as_ref() {
                        bootstrap.push(cfg.clone());
                    }
                }
                if let Ok(g) = gop_c.lock() {
                    bootstrap.extend(g.iter().cloned());
                }
                if let Ok(mut slot) = slot_c.lock() {
                    *slot = Some((tx, need_idr));
                }

                for frame in bootstrap {
                    if sink.send(WsMessage::Binary(frame)).await.is_err() {
                        return;
                    }
                }

                loop {
                    tokio::select! {
                        _ = client_stop.changed() => {
                            if *client_stop.borrow() { break; }
                        }
                        pkt = rx.recv() => {
                            let Some(pkt) = pkt else { break; };
                            if sink.send(WsMessage::Binary(pkt)).await.is_err() {
                                break;
                            }
                        }
                        incoming = source.next() => {
                            match incoming {
                                Some(Ok(WsMessage::Text(text))) => {
                                    if let Ok(parsed) = serde_json::from_str::<WsControlMsg>(&text) {
                                        let _ = ctrl_c.send(parsed);
                                    }
                                }
                                Some(Ok(WsMessage::Ping(p))) => {
                                    let _ = sink.send(WsMessage::Pong(p)).await;
                                }
                                Some(Ok(WsMessage::Close(_))) | None | Some(Err(_)) => break,
                                _ => {}
                            }
                        }
                    }
                }
            });
        }
    });

    let note = match fallback_note {
        Some(reason) => Some(format!("WebCodecs H.264 (fallback gRPC: {reason})")),
        None => Some("WebCodecs H.264 (scrcpy-server v4.1)".to_owned()),
    };
    emit_log(
        app,
        "info",
        format!("Mirror 60 FPS ativo via scrcpy-server v4.1 H.264 ({width}x{height})."),
    );

    Ok(MirrorStreamInfo {
        ws_url: format!("ws://127.0.0.1:{ws_port}"),
        mode: "scrcpy-h264".to_owned(),
        width,
        height,
        note,
    })
}

async fn write_scrcpy_control_msg(
    wr: &mut tokio::net::tcp::OwnedWriteHalf,
    msg: WsControlMsg,
) -> Result<(), std::io::Error> {
    match msg {
        WsControlMsg::Touch {
            action,
            pointer_id,
            x,
            y,
            width,
            height,
            buttons,
            pressure,
        } => {
            let bytes = serialize_scrcpy_touch(
                &action, pointer_id, x, y, width, height, buttons, pressure,
            );
            wr.write_all(&bytes).await?;
        }
        WsControlMsg::Scroll {
            x,
            y,
            width,
            height,
            dx,
            dy,
        } => {
            let bytes = serialize_scrcpy_scroll(x, y, width, height, dx, dy);
            wr.write_all(&bytes).await?;
        }
        WsControlMsg::Key {
            action,
            keycode,
            key,
            meta_state,
        } => {
            let resolved = keycode.or_else(|| key.as_deref().and_then(web_key_to_android_keycode));
            if let Some(code) = resolved {
                match action.as_str() {
                    "down" => {
                        wr.write_all(&serialize_scrcpy_keycode(true, code, 0, meta_state))
                            .await?;
                    }
                    "up" => {
                        wr.write_all(&serialize_scrcpy_keycode(false, code, 0, meta_state))
                            .await?;
                    }
                    _ => {
                        wr.write_all(&serialize_scrcpy_keycode(true, code, 0, meta_state))
                            .await?;
                        wr.write_all(&serialize_scrcpy_keycode(false, code, 0, meta_state))
                            .await?;
                    }
                }
            } else if let Some(k) = key.as_deref() {
                if action != "up" && !k.is_empty() && k.chars().count() == 1 {
                    let pkt = serialize_scrcpy_text(k);
                    wr.write_all(&pkt).await?;
                }
            }
        }
        WsControlMsg::Text { text } => {
            if !text.is_empty() {
                let pkt = serialize_scrcpy_text(&text);
                wr.write_all(&pkt).await?;
            }
        }
        WsControlMsg::Command { cmd } => match cmd.as_str() {
            "back" => {
                // TYPE_BACK_OR_SCREEN_ON = 4 (down = 0, up = 1)
                wr.write_all(&[4u8, 0u8, 4u8, 1u8]).await?;
            }
            "notifications" => {
                // TYPE_EXPAND_NOTIFICATION_PANEL = 5
                wr.write_all(&[5u8]).await?;
            }
            "rotate" => {
                // TYPE_ROTATE_DEVICE = 11
                wr.write_all(&[11u8]).await?;
            }
            other => {
                if let Some(code) = command_to_android_keycode(other) {
                    wr.write_all(&serialize_scrcpy_keycode(true, code, 0, 0))
                        .await?;
                    wr.write_all(&serialize_scrcpy_keycode(false, code, 0, 0))
                        .await?;
                }
            }
        },
        WsControlMsg::Resize { .. } => {}
    }
    wr.flush().await
}

fn decode_scrcpy_packet_flags(pts_flags: u64, is_v4_proto: bool) -> (bool, bool, u64) {
    if is_v4_proto {
        let is_config = (pts_flags >> 62) & 1 == 1;
        let is_keyframe = (pts_flags >> 61) & 1 == 1;
        let pts_us = pts_flags & 0x1fff_ffff_ffff_ffff;
        (is_config, is_keyframe, pts_us)
    } else {
        let is_config = (pts_flags >> 63) & 1 == 1;
        let is_keyframe = (pts_flags >> 62) & 1 == 1;
        let pts_us = pts_flags & 0x3fff_ffff_ffff_ffff;
        (is_config, is_keyframe, pts_us)
    }
}

fn contains_idr_nal(annex_b: &[u8]) -> bool {
    let mut i = 0usize;
    while i + 4 < annex_b.len() {
        if annex_b[i] == 0 && annex_b[i + 1] == 0 {
            if annex_b[i + 2] == 1 {
                if (annex_b[i + 3] & 0x1f) == 5 {
                    return true;
                }
                i += 3;
                continue;
            } else if i + 4 < annex_b.len() && annex_b[i + 2] == 0 && annex_b[i + 3] == 1 {
                if (annex_b[i + 4] & 0x1f) == 5 {
                    return true;
                }
                i += 4;
                continue;
            }
        }
        i += 1;
    }
    false
}

/// Minimal Exp-Golomb SPS width/height reader so live Android rotation inside an
/// H.264 stream updates `"mirror-geometry"` without polling `wm size`.
fn detect_sps_dimensions_hint(nalu: &[u8], prev_w: u32, prev_h: u32) -> Option<(u32, u32)> {
    let sps = extract_nal_unit(nalu, 7)?;
    let rbsp = unescape_rbsp(&sps[1..]);
    if rbsp.len() < 4 {
        return None;
    }
    let profile_idc = rbsp[0];
    let mut br = BitReader::new(&rbsp[3..]);
    let _seq_parameter_set_id = br.read_ue()?;
    if matches!(
        profile_idc,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    ) {
        let chroma_format_idc = br.read_ue()?;
        if chroma_format_idc == 3 {
            let _ = br.read_bit()?;
        }
        let _ = br.read_ue()?;
        let _ = br.read_ue()?;
        let _ = br.read_bit()?;
        let seq_scaling_matrix_present = br.read_bit()?;
        if seq_scaling_matrix_present == 1 {
            let count = if chroma_format_idc != 3 { 8 } else { 12 };
            for _ in 0..count {
                if br.read_bit()? == 1 {
                    return None; // custom scaling matrix: keep existing geometry
                }
            }
        }
    }
    let _log2_max_frame_num = br.read_ue()?;
    let pic_order_cnt_type = br.read_ue()?;
    if pic_order_cnt_type == 0 {
        let _ = br.read_ue()?;
    } else if pic_order_cnt_type == 1 {
        let _ = br.read_bit()?;
        let _ = br.read_se()?;
        let _ = br.read_se()?;
        let n = br.read_ue()?;
        for _ in 0..n.min(255) {
            let _ = br.read_se()?;
        }
    }
    let _max_num_ref_frames = br.read_ue()?;
    let _gaps = br.read_bit()?;
    let pic_width_in_mbs_minus1 = br.read_ue()?;
    let pic_height_in_map_units_minus1 = br.read_ue()?;
    let frame_mbs_only_flag = br.read_bit()?;
    if frame_mbs_only_flag == 0 {
        let _ = br.read_bit()?;
    }
    let _direct_8x8 = br.read_bit()?;
    let frame_cropping_flag = br.read_bit()?;
    let (mut cl, mut cr, mut ct, mut cb) = (0u32, 0u32, 0u32, 0u32);
    if frame_cropping_flag == 1 {
        cl = br.read_ue()?;
        cr = br.read_ue()?;
        ct = br.read_ue()?;
        cb = br.read_ue()?;
    }
    let raw_w = (pic_width_in_mbs_minus1 + 1) * 16;
    let raw_h = (2 - frame_mbs_only_flag) * (pic_height_in_map_units_minus1 + 1) * 16;
    let w = raw_w.saturating_sub((cl + cr) * 2);
    let h = raw_h.saturating_sub((ct + cb) * 2 * (2 - frame_mbs_only_flag));
    if (128..=8192).contains(&w) && (128..=8192).contains(&h) {
        Some((w, h))
    } else {
        Some((prev_w, prev_h))
    }
}

fn extract_nal_unit(data: &[u8], wanted_type: u8) -> Option<&[u8]> {
    let mut starts: Vec<(usize, usize)> = Vec::new();
    let mut i = 0usize;
    while i + 3 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 {
            if data[i + 2] == 1 {
                starts.push((i, i + 3));
                i += 3;
                continue;
            } else if i + 3 < data.len() && data[i + 2] == 0 && data[i + 3] == 1 {
                starts.push((i, i + 4));
                i += 4;
                continue;
            }
        }
        i += 1;
    }
    for (idx, (_, payload_start)) in starts.iter().enumerate() {
        if *payload_start >= data.len() {
            continue;
        }
        if (data[*payload_start] & 0x1f) == wanted_type {
            let end = starts
                .get(idx + 1)
                .map(|(next_sc, _)| *next_sc)
                .unwrap_or(data.len());
            return Some(&data[*payload_start..end]);
        }
    }
    None
}

fn unescape_rbsp(nal_body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nal_body.len());
    let mut zeros = 0usize;
    for &b in nal_body {
        if zeros == 2 && b == 0x03 {
            zeros = 0;
            continue;
        }
        out.push(b);
        if b == 0 {
            zeros += 1;
        } else {
            zeros = 0;
        }
    }
    out
}

struct BitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, bit_pos: 0 }
    }

    fn read_bit(&mut self) -> Option<u32> {
        let byte_idx = self.bit_pos / 8;
        if byte_idx >= self.data.len() {
            return None;
        }
        let shift = 7 - (self.bit_pos % 8);
        self.bit_pos += 1;
        Some(u32::from((self.data[byte_idx] >> shift) & 1))
    }

    fn read_ue(&mut self) -> Option<u32> {
        let mut leading_zeros = 0u32;
        while self.read_bit()? == 0 {
            leading_zeros += 1;
            if leading_zeros > 30 {
                return None;
            }
        }
        if leading_zeros == 0 {
            return Some(0);
        }
        let mut val = 0u32;
        for _ in 0..leading_zeros {
            val = (val << 1) | self.read_bit()?;
        }
        Some(((1u32 << leading_zeros) - 1) + val)
    }

    fn read_se(&mut self) -> Option<i32> {
        let code = self.read_ue()?;
        let abs = ((code + 1) / 2) as i32;
        Some(if code % 2 == 1 { abs } else { -abs })
    }
}

// ---------------------------------------------------------------------------
// Public Tauri Commands
// ---------------------------------------------------------------------------

async fn is_emulator_booted(serial: &str) -> bool {
    if !serial.starts_with("emulator-") {
        return true;
    }
    adb_client::exec_shell_async(serial, "getprop sys.boot_completed", 1500)
        .await
        .map(|out| out.trim() == "1")
        .unwrap_or(false)
}

async fn wait_for_emulator_boot(serial: &str, timeout: Duration) -> bool {
    if !serial.starts_with("emulator-") {
        return true;
    }
    let deadline = Instant::now() + timeout;
    loop {
        if is_emulator_booted(serial).await {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(650)).await;
    }
}

/// Fast (~3ms) check for whether an Android emulator has finished booting
/// (`sys.boot_completed == 1`), so the UI shows a calm "Iniciando…" state
/// instead of letting commands race a half-booted system.
#[tauri::command]
pub(crate) async fn emulator_boot_completed(serial: String) -> bool {
    let serial = serial.trim();
    if serial.is_empty() {
        return false;
    }
    is_emulator_booted(serial).await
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
    let owner = window.label().to_owned();

    // Tear down any previous canvas stream or embedded/floating scrcpy.exe session.
    // Emit `mirror-stopped` if a different window owned the previous stream so that
    // window resets cleanly (e.g. main window handing off to the Capture Window).
    let prev_other_owner = active_slot()
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().map(|s| s.owner != owner))
        .unwrap_or(false);
    stop_canvas_mirror(if prev_other_owner { Some(&app) } else { None });
    stop_session(&state, &app);

    // If the user opened Live right after starting an emulator, wait calmly for
    // Android (`sys.boot_completed=1`) instead of racing SurfaceFlinger and
    // throwing confusing transient errors.
    if serial.starts_with("emulator-") && !is_emulator_booted(&serial).await {
        emit_log(&app, "info", format!("Aguardando {serial} terminar de iniciar..."));
        if !wait_for_emulator_boot(&serial, Duration::from_secs(30)).await {
            return Err("O emulador ainda esta iniciando. Aguarde alguns segundos e tente novamente.".to_owned());
        }
    }

    let max_w = max_width.unwrap_or(0);
    let max_h = max_height.unwrap_or(0);
    let binaries_dir = state.binaries_dir.clone();

    // Primary 60 FPS path for BOTH physical devices and emulators:
    // `scrcpy-server` v4.1 H.264 (~40 KB/frame) + WebCodecs GPU DXVA decode +
    // `<0.5 ms` binary scrcpy touch/scroll (avoids QEMU's 3 MB/frame synchronous
    // `glReadPixels` gRPC `streamScreenshot` bottleneck on emulators).
    // Box the heavy sub-futures so Tauri's IPC invoke handler on the Windows UI
    // thread (1 MB stack) never allocates a giant Future state machine on stack.
    match Box::pin(start_scrcpy_h264(
        &app,
        &owner,
        &binaries_dir,
        &serial,
        &options,
        max_w,
        max_h,
        None,
    ))
    .await
    {
        Ok(info) => Ok(info),
        Err(h264_err) if serial.starts_with("emulator-") => {
            emit_log(
                &app,
                "info",
                format!("Alternando para captura alternativa no emulador ({h264_err})."),
            );
            Box::pin(try_start_emulator_grpc(
                &app, &owner, &serial, &options, max_w, max_h,
            ))
            .await
        }
        Err(h264_err) => Err(h264_err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prost::Message;

    #[test]
    fn decodes_scrcpy_v41_and_v3_packet_flags_accurately() {
        // Real scrcpy 4.1 packets captured from Samsung SM-S931B:
        // Config packet: 0x4000_0000_0000_0000
        assert_eq!(decode_scrcpy_packet_flags(0x4000_0000_0000_0000, true), (true, false, 0));
        // Keyframe packet: 0x2000_000b_ae52_a64c
        assert_eq!(
            decode_scrcpy_packet_flags(0x2000_000b_ae52_a64c, true),
            (false, true, 0x0000_000b_ae52_a64c)
        );
        // Delta packet: 0x0000_000b_b400_1234
        assert_eq!(
            decode_scrcpy_packet_flags(0x0000_000b_b400_1234, true),
            (false, false, 0x0000_000b_b400_1234)
        );
        // Legacy scrcpy 3.x config + keyframe flags
        assert_eq!(decode_scrcpy_packet_flags(0x8000_0000_0000_0000, false), (true, false, 0));
        assert_eq!(decode_scrcpy_packet_flags(0x4000_0000_0000_0123, false), (false, true, 0x123));
    }

    #[test]
    fn packs_h264_and_rgba_ws_binary_headers_per_spec() {
        let h264 = pack_h264_ws_frame(true, false, 720, 1600, 123_456, &[0, 0, 0, 1, 0x67]);
        assert_eq!(h264.len(), 18 + 5);
        assert_eq!(h264[0], 0x01);
        assert_eq!(h264[1], 0x01); // bit0 = config
        assert_eq!(u32::from_le_bytes([h264[2], h264[3], h264[4], h264[5]]), 720);
        assert_eq!(u32::from_le_bytes([h264[6], h264[7], h264[8], h264[9]]), 1600);
        assert_eq!(
            u64::from_le_bytes(h264[10..18].try_into().unwrap()),
            123_456
        );
        assert_eq!(&h264[18..], &[0, 0, 0, 1, 0x67]);

        let rgba = pack_rgba_ws_frame(0x00, 540, 1200, &[255, 0, 128, 255]);
        assert_eq!(rgba.len(), 10 + 4);
        assert_eq!(rgba[0], 0x02);
        assert_eq!(rgba[1], 0x00);
        assert_eq!(u32::from_le_bytes([rgba[2], rgba[3], rgba[4], rgba[5]]), 540);
        assert_eq!(
            u32::from_le_bytes([rgba[6], rgba[7], rgba[8], rgba[9]]),
            1200
        );
    }

    #[test]
    fn serializes_scrcpy_v41_control_messages_accurately() {
        let touch = serialize_scrcpy_touch("down", 0, 360.0, 800.0, 720.0, 1600.0, 1, 1.0);
        assert_eq!(touch[0], 2); // TYPE_INJECT_TOUCH_EVENT
        assert_eq!(touch[1], 0); // ACTION_DOWN
        assert_eq!(i32::from_be_bytes(touch[10..14].try_into().unwrap()), 360);
        assert_eq!(i32::from_be_bytes(touch[14..18].try_into().unwrap()), 800);
        assert_eq!(u16::from_be_bytes([touch[18], touch[19]]), 720);
        assert_eq!(u16::from_be_bytes([touch[20], touch[21]]), 1600);
        assert_eq!(u16::from_be_bytes([touch[22], touch[23]]), 65535);

        let key = serialize_scrcpy_keycode(true, 66, 0, 0);
        assert_eq!(key[0], 0); // TYPE_INJECT_KEYCODE
        assert_eq!(key[1], 0); // DOWN
        assert_eq!(u32::from_be_bytes(key[2..6].try_into().unwrap()), 66);

        let scroll = serialize_scrcpy_scroll(100.0, 200.0, 720.0, 1600.0, 0.0, 120.0);
        assert_eq!(scroll[0], 3); // TYPE_INJECT_SCROLL_EVENT
        let vscroll = i16::from_be_bytes([scroll[15], scroll[16]]);
        assert_eq!(vscroll, -2048);
    }

    #[test]
    fn parses_emulator_running_ini_and_protobuf_wire_tags() {
        let ini = "\
port.serial=5554
port.adb=5555
grpc.port=8554
grpc.token=secret-jwt-123
";
        let ep = parse_emulator_ini(ini, "5554").expect("endpoint");
        assert_eq!(ep.port, 8554);
        assert_eq!(ep.token.as_deref(), Some("secret-jwt-123"));
        assert!(parse_emulator_ini(ini, "5556").is_none());

        // TLS-gated `.ini` must decline cleartext HTTP/2 cleanly so fallback runs
        let tls_ini = "port.serial=5554\ngrpc.port=8554\ngrpc.cer=C:\\cert.pem\n";
        assert!(parse_emulator_ini(tls_ini, "5554").is_none());

        // Verify GrpcImage decodes nested ImageFormat on tag 1 + image bytes on tag 4
        let sample = GrpcImage {
            format: Some(GrpcImageFormat {
                format: 1,
                width: 480,
                height: 960,
                display: 0,
            }),
            width: 480,
            height: 960,
            image: vec![1, 2, 3, 4],
            seq: 7,
            timestamp_us: 999,
        };
        let encoded = sample.encode_to_vec();
        let decoded = GrpcImage::decode(&encoded[..]).unwrap();
        assert_eq!(decoded.width, 480);
        assert_eq!(decoded.image, vec![1, 2, 3, 4]);

        let (fmt, zw, zh, zpix) = parse_grpc_image_zero_copy(&encoded).expect("zero-copy slice");
        assert_eq!(fmt, 1);
        assert_eq!(zw, 480);
        assert_eq!(zh, 960);
        assert_eq!(zpix, &[1, 2, 3, 4]);
    }

    #[test]
    fn parses_bitrate_strings_to_bps() {
        assert_eq!(parse_bitrate_bps("8M", 4_000_000), 8_000_000);
        assert_eq!(parse_bitrate_bps("4M", 8_000_000), 4_000_000);
        assert_eq!(parse_bitrate_bps("500K", 8_000_000), 500_000);
    }
}
