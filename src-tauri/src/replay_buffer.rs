use bytes::Bytes;
use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const MAX_BYTES: usize = 24 * 1024 * 1024;
const MAX_AGE: Duration = Duration::from_secs(65);
const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;

struct Group {
    created: Instant,
    config: Bytes,
    pts_start_us: u64,
    pts_end_us: u64,
    bytes: usize,
    frames: Vec<Bytes>,
}

#[derive(Default)]
struct DeviceBuffer {
    config: Option<Bytes>,
    groups: VecDeque<Group>,
    bytes: usize,
}

impl DeviceBuffer {
    fn push(&mut self, is_keyframe: bool, pts_us: u64, frame: Bytes) {
        if frame.is_empty() || frame.len() > MAX_FRAME_BYTES {
            return;
        }
        if is_keyframe {
            let Some(config) = self.config.clone() else { return };
            self.groups.push_back(Group {
                created: Instant::now(),
                config,
                pts_start_us: pts_us,
                pts_end_us: pts_us,
                bytes: 0,
                frames: Vec::with_capacity(60),
            });
        }
        let Some(group) = self.groups.back_mut() else { return };
        group.pts_end_us = group.pts_end_us.max(pts_us);
        group.bytes += frame.len();
        self.bytes += frame.len();
        group.frames.push(frame);
        while self.groups.len() > 1
            && (self.bytes > MAX_BYTES
                || self.groups.front().is_some_and(|g| g.created.elapsed() > MAX_AGE))
        {
            if let Some(evicted) = self.groups.pop_front() {
                self.bytes -= evicted.bytes;
            }
        }
    }
}

pub(crate) struct ReplayExport {
    pub annex_b: Vec<u8>,
    pub seconds: f64,
    pub fps: f64,
    pub segments: u32,
}

fn buffers() -> &'static Mutex<HashMap<String, DeviceBuffer>> {
    static BUFFERS: OnceLock<Mutex<HashMap<String, DeviceBuffer>>> = OnceLock::new();
    BUFFERS.get_or_init(Mutex::default)
}

fn with_buffers<T>(run: impl FnOnce(&mut HashMap<String, DeviceBuffer>) -> T) -> T {
    let mut guard = buffers().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    run(&mut guard)
}

pub(crate) fn record_config(serial: &str, config: Bytes) {
    with_buffers(|map| {
        map.entry(serial.to_owned()).or_default().config = Some(config);
    });
}

pub(crate) fn record_frame(serial: &str, is_keyframe: bool, pts_us: u64, frame: Bytes) {
    with_buffers(|map| {
        if let Some(buffer) = map.get_mut(serial) {
            buffer.push(is_keyframe, pts_us, frame);
        }
    });
}

pub(crate) fn rename(from: &str, to: &str) {
    if from == to {
        return;
    }
    with_buffers(|map| {
        if let Some(buffer) = map.remove(from) {
            map.insert(to.to_owned(), buffer);
        }
    });
}

pub(crate) fn has_footage(serial: &str) -> bool {
    with_buffers(|map| map.get(serial).is_some_and(|buffer| !buffer.groups.is_empty()))
}

pub(crate) fn segment_count(serial: &str) -> u32 {
    with_buffers(|map| map.get(serial).map_or(0, |buffer| buffer.groups.len() as u32))
}

pub(crate) fn export(serial: &str, max_seconds: u32) -> Option<ReplayExport> {
    let window = Duration::from_secs(u64::from(max_seconds.clamp(3, 120)) + 2);
    with_buffers(|map| {
        let groups = &map.get(serial)?.groups;
        let recent = groups.iter().filter(|g| g.created.elapsed() <= window).count();
        let wanted = if recent == 0 { groups.len().min(2) } else { recent };
        let selected: Vec<&Group> = groups.iter().skip(groups.len() - wanted).collect();
        let (first, last) = (selected.first()?, selected.last()?);

        let mut annex_b = Vec::with_capacity(selected.iter().map(|g| g.bytes + g.config.len()).sum());
        let mut frames = 0usize;
        for group in &selected {
            annex_b.extend_from_slice(&group.config);
            for frame in &group.frames {
                annex_b.extend_from_slice(frame);
            }
            frames += group.frames.len();
        }
        let encoded = last.pts_end_us.saturating_sub(first.pts_start_us) as f64 / 1_000_000.0;
        let seconds = if encoded >= 0.2 {
            encoded
        } else {
            first.created.elapsed().as_secs_f64().max(0.5)
        };
        Some(ReplayExport {
            annex_b,
            seconds,
            fps: (frames as f64 / seconds).clamp(10.0, 120.0),
            segments: selected.len() as u32,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(value: &'static [u8]) -> Bytes {
        Bytes::from_static(value)
    }

    #[test]
    fn two_devices_never_share_footage() {
        record_config("replay-a", bytes(b"CA"));
        record_frame("replay-a", true, 0, bytes(b"a0"));
        record_config("replay-b", bytes(b"CB"));
        record_frame("replay-b", true, 0, bytes(b"b0"));
        record_frame("replay-a", false, 1_000_000, bytes(b"a1"));

        assert_eq!(export("replay-a", 30).unwrap().annex_b, b"CAa0a1");
        assert_eq!(export("replay-b", 30).unwrap().annex_b, b"CBb0");
    }

    #[test]
    fn each_segment_carries_the_parameters_it_was_encoded_with() {
        record_config("replay-rotate", bytes(b"P"));
        record_frame("replay-rotate", true, 0, bytes(b"p"));
        record_config("replay-rotate", bytes(b"L"));
        record_frame("replay-rotate", true, 500_000, bytes(b"l"));

        let clip = export("replay-rotate", 30).unwrap();
        assert_eq!(clip.annex_b, b"PpLl");
        assert_eq!(clip.segments, 2);
    }

    #[test]
    fn frames_before_the_first_keyframe_are_not_recorded() {
        record_config("replay-late", bytes(b"C"));
        record_frame("replay-late", false, 0, bytes(b"x"));
        assert!(!has_footage("replay-late"));
        record_frame("replay-late", true, 1, bytes(b"k"));
        assert!(has_footage("replay-late"));
        assert_eq!(segment_count("replay-late"), 1);
    }

    #[test]
    fn footage_survives_a_change_of_address() {
        record_config("replay-old", bytes(b"C"));
        record_frame("replay-old", true, 0, bytes(b"1"));
        rename("replay-old", "replay-new");
        record_config("replay-new", bytes(b"C"));
        record_frame("replay-new", true, 900_000, bytes(b"2"));

        assert!(!has_footage("replay-old"));
        assert_eq!(export("replay-new", 30).unwrap().annex_b, b"C1C2");
    }
}
