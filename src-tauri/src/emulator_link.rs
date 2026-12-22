use crate::mirror_input::{coalesce, ControlMessage};
use crate::stream_hub::StreamHub;
use crate::{adb_client, MirrorOptions};
use bytes::{Buf, BufMut, Bytes, BytesMut};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::sync::mpsc;

const RESIZE_STEP: u32 = 64;

#[derive(Clone, PartialEq, ::prost::Message)]
struct GrpcImageFormat {
    #[prost(int32, tag = "1")]
    pub format: i32,
    #[prost(uint32, tag = "3")]
    pub width: u32,
    #[prost(uint32, tag = "4")]
    pub height: u32,
    #[prost(uint32, tag = "5")]
    pub display: u32,
}

#[derive(Clone, PartialEq, ::prost::Message)]
struct GrpcTouch {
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
    #[prost(int32, tag = "7")]
    pub expiration: i32,
}

#[derive(Clone, PartialEq, ::prost::Message)]
struct GrpcTouchEvent {
    #[prost(message, repeated, tag = "1")]
    pub touches: Vec<GrpcTouch>,
    #[prost(int32, tag = "2")]
    pub display: i32,
}

#[derive(Clone, PartialEq, ::prost::Message)]
struct GrpcKeyboardEvent {
    #[prost(int32, tag = "1")]
    pub code_type: i32,
    #[prost(int32, tag = "2")]
    pub event_type: i32,
    #[prost(int32, tag = "3")]
    pub key_code: i32,
    #[prost(string, tag = "4")]
    pub key: String,
    #[prost(string, tag = "5")]
    pub text: String,
}

#[derive(Clone, Debug)]
struct GrpcEndpoint {
    pub port: u16,
    pub token: Option<String>,
}

fn parse_emulator_ini(content: &str, expected_serial_port: &str) -> Option<GrpcEndpoint> {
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
    buf.put_u8(0);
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

fn parse_grpc_image_zero_copy(raw: &[u8]) -> Option<(i32, u32, u32, &[u8])> {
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
        format: 2,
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

fn pack_raw_frame(format: i32, width: u32, height: u32, pixels: &[u8]) -> Bytes {
    let mut frame = BytesMut::with_capacity(10 + pixels.len());
    frame.put_u8(0x02);
    frame.put_u8(u8::from(format == 2));
    frame.put_u32_le(width);
    frame.put_u32_le(height);
    frame.put_slice(pixels);
    frame.freeze()
}

fn requested_side(options: &MirrorOptions, viewport: (u32, u32)) -> u32 {
    if options.max_size > 0 {
        return (options.max_size as u32).clamp(360, 800);
    }
    match viewport.0.max(viewport.1) {
        0 => 640,
        bound => bound.clamp(360, 720),
    }
}

pub(crate) struct EmulatorLink {
    h2: h2::client::SendRequest<Bytes>,
    connection: tokio::task::JoinHandle<()>,
    endpoint: GrpcEndpoint,
    frames: h2::RecvStream,
    buffer: BytesMut,
    first: Bytes,
    panel: (u32, u32),
    size: (u32, u32),
}

impl Drop for EmulatorLink {
    fn drop(&mut self) {
        self.connection.abort();
    }
}

impl EmulatorLink {
    pub(crate) async fn open(
        serial: &str,
        options: &MirrorOptions,
        viewport: (u32, u32),
    ) -> Result<Self, String> {
        let endpoint = discover_emulator_grpc(serial)
            .ok_or_else(|| "o emulador nao publicou um endpoint gRPC".to_owned())?;
        let panel = query_physical_size(serial).await;
        let (width, height) = clamp_dimensions(panel.0, panel.1, requested_side(options, viewport));
        let budget = Duration::from_secs(5);
        tokio::time::timeout(budget, Self::negotiate(endpoint, panel, width, height))
            .await
            .map_err(|_| "o emulador nao enviou o primeiro quadro a tempo".to_owned())?
    }

    async fn negotiate(
        endpoint: GrpcEndpoint,
        panel: (u32, u32),
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        let tcp = TcpStream::connect(("127.0.0.1", endpoint.port))
            .await
            .map_err(|e| format!("conexao gRPC falhou: {e}"))?;
        let _ = tcp.set_nodelay(true);
        let (mut h2, connection) = h2::client::Builder::new()
            .initial_window_size(16 * 1024 * 1024)
            .initial_connection_window_size(32 * 1024 * 1024)
            .max_frame_size(1024 * 1024)
            .handshake::<_, Bytes>(tcp)
            .await
            .map_err(|e| format!("handshake HTTP/2 gRPC falhou: {e}"))?;
        let connection = tokio::spawn(async move {
            let _ = connection.await;
        });
        let mut frames = open_screenshot_stream(&mut h2, &endpoint, width, height).await?;
        let mut buffer = BytesMut::with_capacity(width as usize * height as usize * 3 + 64);
        let first = read_next_grpc_frame(&mut frames, &mut buffer)
            .await?
            .ok_or_else(|| "o emulador encerrou a captura sem quadros".to_owned())?;
        let size = parse_grpc_image_zero_copy(&first)
            .map(|(_, width, height, _)| (width, height))
            .ok_or_else(|| "o primeiro quadro do emulador veio vazio".to_owned())?;
        Ok(Self { h2, connection, endpoint, frames, buffer, first, panel, size })
    }

    pub(crate) fn size(&self) -> (u32, u32) {
        self.size
    }

    pub(crate) async fn run(
        mut self,
        serial: &str,
        hub: &Arc<StreamHub>,
        inputs: &mut mpsc::UnboundedReceiver<ControlMessage>,
    ) -> String {
        let first = std::mem::take(&mut self.first);
        self.publish(hub, &first);
        loop {
            let mut batch = Vec::new();
            tokio::select! {
                frame = read_next_grpc_frame(&mut self.frames, &mut self.buffer) => match frame {
                    Ok(Some(raw)) => self.publish(hub, &raw),
                    Ok(None) => return "o emulador encerrou a captura".to_owned(),
                    Err(e) => return e,
                },
                received = inputs.recv_many(&mut batch, 256) => {
                    if received == 0 {
                        return "a sessao foi encerrada".to_owned();
                    }
                    for message in coalesce(batch) {
                        if let ControlMessage::Resize { max_width, max_height } = message {
                            self.resize(max_width.max(max_height)).await;
                        } else {
                            handle_grpc_control(&mut self.h2, &self.endpoint, serial, self.panel, message).await;
                        }
                    }
                }
            }
        }
    }

    fn publish(&mut self, hub: &Arc<StreamHub>, raw: &[u8]) {
        let Some((format, width, height, pixels)) = parse_grpc_image_zero_copy(raw) else {
            return;
        };
        if (width, height) != self.size {
            self.size = (width, height);
            if (width > height) != (self.panel.0 > self.panel.1) {
                self.panel = (self.panel.1, self.panel.0);
            }
        }
        hub.set_geometry(self.size);
        hub.publish_raw(pack_raw_frame(format, width, height, pixels));
    }

    async fn resize(&mut self, side: u32) {
        if side == 0 {
            return;
        }
        let (width, height) = clamp_dimensions(self.panel.0, self.panel.1, side.clamp(360, 720));
        if width.abs_diff(self.size.0) < RESIZE_STEP && height.abs_diff(self.size.1) < RESIZE_STEP {
            return;
        }
        if let Ok(frames) = open_screenshot_stream(&mut self.h2, &self.endpoint, width, height).await {
            self.frames = frames;
            self.buffer.clear();
        }
    }
}

async fn handle_grpc_control(
    h2_tx: &mut h2::client::SendRequest<Bytes>,
    endpoint: &GrpcEndpoint,
    serial: &str,
    panel: (u32, u32),
    msg: ControlMessage,
) {
    match msg {
        ControlMessage::Touch {
            action,
            pointer_id,
            x,
            y,
            width,
            height,
            pressure,
            ..
        } => {
            let (pw, ph) = panel;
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
                    expiration: 1,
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
        ControlMessage::Scroll {
            x,
            y,
            width,
            height,
            dy,
            ..
        } => {
            let (pw, ph) = panel;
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
        ControlMessage::Key {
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
                let dom_key = k;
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
        ControlMessage::Text { text } => {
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
        ControlMessage::Command { cmd } => {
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
                    event_type: 2,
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
        ControlMessage::Resize { .. } | ControlMessage::Keyframe => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prost::Message;

    #[derive(Clone, PartialEq, ::prost::Message)]
    struct GrpcImage {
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

    #[test]
    fn the_raw_header_matches_the_binary_contract() {
        let frame = pack_raw_frame(1, 540, 1200, &[255, 0, 128, 255]);
        assert_eq!(frame.len(), 14);
        assert_eq!(&frame[..2], &[0x02, 0x00]);
        assert_eq!(u32::from_le_bytes(frame[2..6].try_into().unwrap()), 540);
        assert_eq!(u32::from_le_bytes(frame[6..10].try_into().unwrap()), 1200);
        assert_eq!(pack_raw_frame(2, 1, 1, &[1, 2, 3])[1], 0x01);
    }

    #[test]
    fn parses_emulator_running_ini() {
        let ini = "port.serial=5554\nport.adb=5555\ngrpc.port=8554\ngrpc.token=secret-jwt-123\n";
        let endpoint = parse_emulator_ini(ini, "5554").expect("endpoint");
        assert_eq!(endpoint.port, 8554);
        assert_eq!(endpoint.token.as_deref(), Some("secret-jwt-123"));
        assert!(parse_emulator_ini(ini, "5556").is_none());

        let tls = "port.serial=5554\ngrpc.port=8554\ngrpc.cer=C:\\cert.pem\n";
        assert!(parse_emulator_ini(tls, "5554").is_none());
    }

    #[test]
    fn reads_a_grpc_image_without_copying_the_pixels() {
        let sample = GrpcImage {
            format: Some(GrpcImageFormat { format: 1, width: 480, height: 960, display: 0 }),
            width: 480,
            height: 960,
            image: vec![1, 2, 3, 4],
            seq: 7,
            timestamp_us: 999,
        };
        let encoded = sample.encode_to_vec();
        let (format, width, height, pixels) = parse_grpc_image_zero_copy(&encoded).expect("image");
        assert_eq!((format, width, height), (1, 480, 960));
        assert_eq!(pixels, &[1, 2, 3, 4]);
    }

    #[test]
    fn the_requested_side_respects_the_emulator_limits() {
        let mut options = MirrorOptions { max_size: -1, ..MirrorOptions::default() };
        assert_eq!(requested_side(&options, (0, 0)), 640);
        assert_eq!(requested_side(&options, (900, 2000)), 720);
        options.max_size = 1920;
        assert_eq!(requested_side(&options, (900, 2000)), 800);
    }
}
