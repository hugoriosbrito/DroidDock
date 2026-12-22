use serde::Deserialize;

const MAX_TEXT_BYTES: usize = 300;
const KEY_NOTIFICATIONS: [u8; 1] = [5];
const KEY_ROTATE: [u8; 1] = [11];
const KEY_BACK_OR_SCREEN_ON: [u8; 4] = [4, 0, 4, 1];
const RESET_VIDEO: [u8; 1] = [17];

#[derive(Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "camelCase")]
pub(crate) enum ControlMessage {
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
        #[serde(default = "full_pressure")]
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
    Keyframe,
}

fn full_pressure() -> f64 {
    1.0
}

impl ControlMessage {
    pub(crate) fn drives_the_phone(&self) -> bool {
        !matches!(self, Self::Resize { .. } | Self::Keyframe)
    }

    fn moving_pointer(&self) -> Option<i64> {
        match self {
            Self::Touch { action, pointer_id, .. } if action == "move" => Some(*pointer_id),
            _ => None,
        }
    }
}

pub(crate) fn coalesce(batch: Vec<ControlMessage>) -> Vec<ControlMessage> {
    let mut out: Vec<ControlMessage> = Vec::with_capacity(batch.len());
    for message in batch {
        if matches!(message, ControlMessage::Resize { .. }) {
            out.retain(|earlier| !matches!(earlier, ControlMessage::Resize { .. }));
        }
        let superseded = message.moving_pointer().and_then(|pointer| {
            out.iter()
                .rposition(|earlier| earlier.moving_pointer() == Some(pointer))
                .filter(|&at| out[at..].iter().all(|m| m.moving_pointer().is_some()))
        });
        match superseded {
            Some(at) => out[at] = message,
            None => out.push(message),
        }
    }
    out
}

pub(crate) fn scrcpy_bytes(message: &ControlMessage) -> Vec<u8> {
    match message {
        ControlMessage::Touch { action, pointer_id, x, y, width, height, buttons, pressure } => {
            let point = SurfacePoint { x: *x, y: *y, width: *width, height: *height };
            serialize_scrcpy_touch(action, *pointer_id, point, *buttons, *pressure).to_vec()
        }
        ControlMessage::Scroll { x, y, width, height, dx, dy } => {
            let point = SurfacePoint { x: *x, y: *y, width: *width, height: *height };
            serialize_scrcpy_scroll(point, *dx, *dy).to_vec()
        }
        ControlMessage::Key { action, keycode, key, meta_state } => {
            let resolved = keycode.or_else(|| key.as_deref().and_then(web_key_to_android_keycode));
            match (resolved, key.as_deref()) {
                (Some(code), _) => match action.as_str() {
                    "down" => serialize_scrcpy_keycode(true, code, 0, *meta_state).to_vec(),
                    "up" => serialize_scrcpy_keycode(false, code, 0, *meta_state).to_vec(),
                    _ => key_press(code, *meta_state),
                },
                (None, Some(text)) if action != "up" && text.chars().count() == 1 => {
                    serialize_scrcpy_text(text)
                }
                _ => Vec::new(),
            }
        }
        ControlMessage::Text { text } => serialize_scrcpy_text(text),
        ControlMessage::Command { cmd } => match cmd.as_str() {
            "back" => KEY_BACK_OR_SCREEN_ON.to_vec(),
            "notifications" => KEY_NOTIFICATIONS.to_vec(),
            "rotate" => KEY_ROTATE.to_vec(),
            other => command_to_android_keycode(other).map_or_else(Vec::new, |code| key_press(code, 0)),
        },
        ControlMessage::Keyframe => RESET_VIDEO.to_vec(),
        ControlMessage::Resize { .. } => Vec::new(),
    }
}

#[derive(Clone, Copy)]
struct SurfacePoint {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

fn key_press(code: u32, meta_state: u32) -> Vec<u8> {
    [
        serialize_scrcpy_keycode(true, code, 0, meta_state),
        serialize_scrcpy_keycode(false, code, 0, meta_state),
    ]
    .concat()
}

fn serialize_scrcpy_text(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(5 + text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let mut end = rest.len().min(MAX_TEXT_BYTES);
        while !rest.is_char_boundary(end) {
            end -= 1;
        }
        let (chunk, tail) = rest.split_at(end);
        out.push(1);
        out.extend_from_slice(&(chunk.len() as u32).to_be_bytes());
        out.extend_from_slice(chunk.as_bytes());
        rest = tail;
    }
    out
}

fn serialize_scrcpy_keycode(
    action_down: bool,
    keycode: u32,
    repeat: u32,
    meta_state: u32,
) -> [u8; 14] {
    let mut out = [0u8; 14];
    out[0] = 0;
    out[1] = if action_down { 0 } else { 1 };
    out[2..6].copy_from_slice(&keycode.to_be_bytes());
    out[6..10].copy_from_slice(&repeat.to_be_bytes());
    out[10..14].copy_from_slice(&meta_state.to_be_bytes());
    out
}

fn serialize_scrcpy_touch(
    action: &str,
    pointer_id: i64,
    point: SurfacePoint,
    buttons: u32,
    pressure: f64,
) -> [u8; 32] {
    let action_byte = match action {
        "down" => 0u8,
        "move" => 2u8,
        _ => 1u8,
    };
    let (sw, sh, sx, sy) = normalize_surface_coords(point);
    let pid: u64 = if pointer_id < 0 {
        0xffff_ffff_ffff_fffeu64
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
        1u32
    };
    let action_btn = if action_byte == 0 || action_byte == 1 {
        1u32
    } else {
        0u32
    };
    let mut out = [0u8; 32];
    out[0] = 2;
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

fn serialize_scrcpy_scroll(point: SurfacePoint, dx: f64, dy: f64) -> [u8; 21] {
    let (sw, sh, sx, sy) = normalize_surface_coords(point);
    let notches_x = if dx.abs() > 4.0 { dx / 120.0 } else { dx };
    let notches_y = if dy.abs() > 4.0 { -dy / 120.0 } else { -dy };
    let h_fixed = (notches_x * 2048.0).clamp(-32767.0, 32767.0).round() as i16;
    let v_fixed = (notches_y * 2048.0).clamp(-32767.0, 32767.0).round() as i16;

    let mut out = [0u8; 21];
    out[0] = 3;
    out[1..5].copy_from_slice(&sx.to_be_bytes());
    out[5..9].copy_from_slice(&sy.to_be_bytes());
    out[9..11].copy_from_slice(&sw.to_be_bytes());
    out[11..13].copy_from_slice(&sh.to_be_bytes());
    out[13..15].copy_from_slice(&h_fixed.to_be_bytes());
    out[15..17].copy_from_slice(&v_fixed.to_be_bytes());
    out[17..21].copy_from_slice(&0u32.to_be_bytes());
    out
}

fn normalize_surface_coords(point: SurfacePoint) -> (u16, u16, i32, i32) {
    let SurfacePoint { x, y, width, height } = point;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(action: &str, pointer_id: i64, x: f64) -> ControlMessage {
        ControlMessage::Touch {
            action: action.to_owned(),
            pointer_id,
            x,
            y: 0.0,
            width: 720.0,
            height: 1600.0,
            buttons: 1,
            pressure: 1.0,
        }
    }

    #[test]
    fn only_the_last_size_of_a_window_drag_reaches_the_emulator() {
        let resize = |side| ControlMessage::Resize { max_width: side, max_height: side };
        let batch = vec![resize(400), touch("down", 0, 1.0), resize(500), resize(600)];
        assert_eq!(coalesce(batch), vec![touch("down", 0, 1.0), resize(600)]);
    }

    #[test]
    fn serializes_scrcpy_v41_control_messages_accurately() {
        let at = |x, y| SurfacePoint { x, y, width: 720.0, height: 1600.0 };
        let touch = serialize_scrcpy_touch("down", 0, at(360.0, 800.0), 1, 1.0);
        assert_eq!(touch[0], 2);
        assert_eq!(touch[1], 0);
        assert_eq!(i32::from_be_bytes(touch[10..14].try_into().unwrap()), 360);
        assert_eq!(i32::from_be_bytes(touch[14..18].try_into().unwrap()), 800);
        assert_eq!(u16::from_be_bytes([touch[18], touch[19]]), 720);
        assert_eq!(u16::from_be_bytes([touch[20], touch[21]]), 1600);
        assert_eq!(u16::from_be_bytes([touch[22], touch[23]]), 65535);

        let key = serialize_scrcpy_keycode(true, 66, 0, 0);
        assert_eq!(key[0], 0);
        assert_eq!(key[1], 0);
        assert_eq!(u32::from_be_bytes(key[2..6].try_into().unwrap()), 66);

        let scroll = serialize_scrcpy_scroll(at(100.0, 200.0), 0.0, 120.0);
        assert_eq!(scroll[0], 3);
        assert_eq!(i16::from_be_bytes([scroll[15], scroll[16]]), -2048);
    }

    #[test]
    fn the_wire_format_of_the_page_is_understood() {
        let parse = |raw: &str| serde_json::from_str::<ControlMessage>(raw).unwrap();
        assert_eq!(parse(r#"{"type":"keyframe"}"#), ControlMessage::Keyframe);
        assert_eq!(parse(r#"{"type":"command","cmd":"home"}"#), ControlMessage::Command { cmd: "home".into() });
        assert_eq!(
            parse(r#"{"type":"touch","action":"move","pointerId":3,"x":1,"y":0,"width":720,"height":1600,"buttons":1}"#),
            touch("move", 3, 1.0)
        );
    }

    #[test]
    fn a_keyframe_request_is_the_reset_video_message() {
        assert_eq!(scrcpy_bytes(&ControlMessage::Keyframe), [17]);
    }

    #[test]
    fn long_text_is_split_without_breaking_a_character() {
        let text = "\u{e7}".repeat(200);
        let bytes = serialize_scrcpy_text(&text);
        let mut typed = String::new();
        let mut at = 0;
        while at < bytes.len() {
            assert_eq!(bytes[at], 1);
            let len = u32::from_be_bytes(bytes[at + 1..at + 5].try_into().unwrap()) as usize;
            assert!(len <= MAX_TEXT_BYTES);
            typed.push_str(std::str::from_utf8(&bytes[at + 5..at + 5 + len]).unwrap());
            at += 5 + len;
        }
        assert_eq!(typed, text);
    }

    #[test]
    fn queued_moves_collapse_to_the_newest_position_of_each_finger() {
        let batch = vec![
            touch("down", 0, 0.0),
            touch("move", 0, 1.0),
            touch("move", 1, 5.0),
            touch("move", 0, 2.0),
            touch("move", 1, 6.0),
            touch("up", 0, 2.0),
            touch("move", 1, 7.0),
        ];
        assert_eq!(
            coalesce(batch),
            [
                touch("down", 0, 0.0),
                touch("move", 0, 2.0),
                touch("move", 1, 6.0),
                touch("up", 0, 2.0),
                touch("move", 1, 7.0),
            ]
        );
    }

    #[test]
    fn viewing_only_still_allows_what_does_not_touch_the_phone() {
        assert!(!ControlMessage::Keyframe.drives_the_phone());
        assert!(!ControlMessage::Resize { max_width: 1, max_height: 1 }.drives_the_phone());
        assert!(touch("down", 0, 0.0).drives_the_phone());
    }
}
