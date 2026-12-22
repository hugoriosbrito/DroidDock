use crate::json_store;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const BACKOFF: [Duration; 6] = [
    Duration::from_secs(1),
    Duration::from_secs(3),
    Duration::from_secs(6),
    Duration::from_secs(12),
    Duration::from_secs(20),
    Duration::from_secs(30),
];
const REFUSALS_BEFORE_PAIRING_HINT: u32 = 3;
const SETTLE: Duration = Duration::from_secs(10);
const ANNOUNCEMENT_QUIET: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct KnownDevice {
    pub id: String,
    pub name: String,
    pub address: Option<String>,
    pub instance: Option<String>,
    pub auto_connect: bool,
    pub last_seen: i64,
}

impl KnownDevice {
    pub(crate) fn announces_as(&self, instance: &str) -> bool {
        if self.instance.as_deref().is_some_and(|known| known.eq_ignore_ascii_case(instance)) {
            return true;
        }
        let Some(rest) = instance.strip_prefix("adb-") else { return false };
        rest.eq_ignore_ascii_case(&self.id)
            || rest.rsplit_once('-').is_some_and(|(id, _)| id.eq_ignore_ascii_case(&self.id))
    }
}

pub(crate) struct KnownDevices {
    path: PathBuf,
    devices: Vec<KnownDevice>,
}

impl KnownDevices {
    pub(crate) fn load(path: PathBuf) -> Self {
        let devices = json_store::load(&path);
        Self { path, devices }
    }

    fn save(&self) -> io::Result<()> {
        json_store::save(&self.path, &self.devices)
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &KnownDevice> {
        self.devices.iter()
    }

    pub(crate) fn get(&self, id: &str) -> Option<&KnownDevice> {
        self.devices.iter().find(|device| device.id == id)
    }

    pub(crate) fn update(&mut self, id: &str, change: impl FnOnce(&mut KnownDevice)) -> io::Result<()> {
        let at = match self.devices.iter().position(|device| device.id == id) {
            Some(at) => at,
            None => {
                self.devices.push(KnownDevice {
                    id: id.to_owned(),
                    auto_connect: true,
                    ..KnownDevice::default()
                });
                self.devices.len() - 1
            }
        };
        let before = self.devices[at].clone();
        change(&mut self.devices[at]);
        if self.devices[at] == before {
            return Ok(());
        }
        self.save()
    }

    pub(crate) fn forget(&mut self, id: &str) -> io::Result<bool> {
        let before = self.devices.len();
        self.devices.retain(|device| device.id != id);
        if self.devices.len() == before {
            return Ok(false);
        }
        self.save().map(|()| true)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum LinkPhase {
    Online,
    Connecting,
    Waiting,
    Refused,
    Paused,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LinkFailure {
    Unreachable(String),
    Refused(String),
}

struct Link {
    phase: LinkPhase,
    failures: u32,
    refusals: u32,
    retry_at: Instant,
    last_attempt: Option<Instant>,
    error: Option<String>,
}

impl Link {
    fn waiting(now: Instant) -> Self {
        Self {
            phase: LinkPhase::Waiting,
            failures: 0,
            refusals: 0,
            retry_at: now,
            last_attempt: None,
            error: None,
        }
    }

    fn is_idle(&self) -> bool {
        matches!(self.phase, LinkPhase::Waiting | LinkPhase::Refused)
    }
}

#[derive(Default)]
pub(crate) struct Links {
    links: HashMap<String, Link>,
}

impl Links {
    pub(crate) fn reconcile<'a>(
        &mut self,
        known: impl Iterator<Item = &'a KnownDevice>,
        is_online: impl Fn(&str) -> bool,
        now: Instant,
    ) {
        let mut kept = HashMap::new();
        for device in known {
            let link = self.links.remove(&device.id).unwrap_or_else(|| Link::waiting(now));
            let next = match (is_online(&device.id), link.phase) {
                (true, _) => Link { phase: LinkPhase::Online, ..Link::waiting(now) },
                (false, LinkPhase::Connecting) => link,
                (false, _) if !device.auto_connect => Link { phase: LinkPhase::Paused, ..link },
                (false, LinkPhase::Online | LinkPhase::Paused) => Link::waiting(now),
                (false, _) => link,
            };
            kept.insert(device.id.clone(), next);
        }
        self.links = kept;
    }

    pub(crate) fn take_due(&mut self, now: Instant) -> Vec<String> {
        let mut due: Vec<String> = Vec::new();
        for (id, link) in &mut self.links {
            if link.is_idle() && link.retry_at <= now {
                link.phase = LinkPhase::Connecting;
                link.last_attempt = Some(now);
                due.push(id.clone());
            }
        }
        due.sort();
        due
    }

    pub(crate) fn next_attempt(&self) -> Option<Instant> {
        self.links.values().filter(|link| link.is_idle()).map(|link| link.retry_at).min()
    }

    pub(crate) fn failed(&mut self, id: &str, failure: LinkFailure, now: Instant) {
        let Some(link) = self.links.get_mut(id) else { return };
        let step = BACKOFF[(link.failures as usize).min(BACKOFF.len() - 1)];
        link.failures += 1;
        link.retry_at = now + step;
        let (refused, message) = match failure {
            LinkFailure::Refused(message) => (true, message),
            LinkFailure::Unreachable(message) => (false, message),
        };
        link.refusals = if refused { link.refusals + 1 } else { 0 };
        link.phase = if link.refusals >= REFUSALS_BEFORE_PAIRING_HINT {
            LinkPhase::Refused
        } else {
            LinkPhase::Waiting
        };
        link.error = Some(message);
    }

    pub(crate) fn attached(&mut self, id: &str, now: Instant) {
        if let Some(link) = self.links.get_mut(id).filter(|link| link.phase != LinkPhase::Online) {
            *link = Link { last_attempt: link.last_attempt, ..Link::waiting(now + SETTLE) };
        }
    }

    pub(crate) fn wake(&mut self, id: &str, now: Instant) {
        if let Some(link) = self.links.get_mut(id) {
            if link.phase != LinkPhase::Connecting && link.phase != LinkPhase::Online {
                *link = Link { last_attempt: link.last_attempt, ..Link::waiting(now) };
            }
        }
    }

    pub(crate) fn wake_all(&mut self, now: Instant) {
        for link in self.links.values_mut().filter(|link| link.is_idle()) {
            link.failures = 0;
            link.retry_at = now;
        }
    }

    pub(crate) fn heard(&mut self, id: &str, now: Instant) {
        let Some(link) = self.links.get_mut(id) else { return };
        let quiet = link.last_attempt.is_none_or(|at| now.duration_since(at) >= ANNOUNCEMENT_QUIET);
        if link.is_idle() && quiet {
            link.failures = 0;
            link.retry_at = now;
        }
    }

    pub(crate) fn phase(&self, id: &str) -> Option<LinkPhase> {
        self.links.get(id).map(|link| link.phase)
    }

    pub(crate) fn error(&self, id: &str) -> Option<&str> {
        self.links.get(id).and_then(|link| link.error.as_deref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(id: &str) -> KnownDevice {
        KnownDevice { id: id.to_owned(), auto_connect: true, ..KnownDevice::default() }
    }

    fn offline(_: &str) -> bool {
        false
    }

    #[test]
    fn a_phone_is_recognised_by_the_name_it_announces() {
        let phone = device("R5CT-1234");
        assert!(phone.announces_as("adb-R5CT-1234-Yk3v9Q"));
        assert!(phone.announces_as("adb-r5ct-1234"));
        assert!(!phone.announces_as("adb-R5CT-9999-Yk3v9Q"));
        assert!(!phone.announces_as("studio-abcdefghij"));

        let renamed = KnownDevice { instance: Some("adb-custom-1".into()), ..device("OTHER") };
        assert!(renamed.announces_as("adb-custom-1"));
    }

    #[test]
    fn a_phone_that_drops_is_retried_at_once_and_then_with_growing_pauses() {
        let now = Instant::now();
        let known = [device("a")];
        let mut links = Links::default();
        links.reconcile(known.iter(), |_| true, now);
        assert_eq!(links.phase("a"), Some(LinkPhase::Online));
        assert!(links.take_due(now).is_empty());

        links.reconcile(known.iter(), offline, now);
        assert_eq!(links.take_due(now), ["a"]);
        assert_eq!(links.phase("a"), Some(LinkPhase::Connecting));
        assert!(links.take_due(now).is_empty(), "one attempt at a time");

        let mut pauses = Vec::new();
        for _ in 0..8 {
            links.failed("a", LinkFailure::Unreachable("sem rede".into()), now);
            pauses.push(links.next_attempt().unwrap() - now);
            assert_eq!(links.take_due(now + Duration::from_secs(60)), ["a"]);
        }
        assert!(pauses.windows(2).all(|pair| pair[0] <= pair[1]));
        assert_eq!(*pauses.last().unwrap(), Duration::from_secs(30));
    }

    #[test]
    fn an_announcement_skips_the_pause_but_never_loops_on_its_own_echo() {
        let now = Instant::now();
        let known = [device("a")];
        let mut links = Links::default();
        links.reconcile(known.iter(), offline, now);
        links.take_due(now);
        for _ in 0..4 {
            links.failed("a", LinkFailure::Unreachable("fora".into()), now);
        }
        links.heard("a", now + Duration::from_millis(400));
        assert!(links.take_due(now + Duration::from_millis(400)).is_empty());
        links.heard("a", now + Duration::from_secs(5));
        assert_eq!(links.take_due(now + Duration::from_secs(5)), ["a"]);
    }

    #[test]
    fn a_network_change_retries_every_waiting_phone_now() {
        let now = Instant::now();
        let known = [device("a"), device("b")];
        let mut links = Links::default();
        links.reconcile(known.iter(), offline, now);
        links.take_due(now);
        links.failed("a", LinkFailure::Unreachable("fora".into()), now);
        links.failed("b", LinkFailure::Unreachable("fora".into()), now);
        assert!(links.take_due(now).is_empty());
        links.wake_all(now);
        assert_eq!(links.take_due(now), ["a", "b"]);
    }

    #[test]
    fn a_phone_the_user_disconnected_stays_disconnected_until_asked() {
        let now = Instant::now();
        let mut paused = device("a");
        paused.auto_connect = false;
        let mut links = Links::default();
        links.reconcile([paused.clone()].iter(), offline, now);
        assert_eq!(links.phase("a"), Some(LinkPhase::Paused));
        assert!(links.take_due(now).is_empty());
        links.wake_all(now);
        assert!(links.take_due(now).is_empty());

        paused.auto_connect = true;
        links.reconcile([paused].iter(), offline, now);
        assert_eq!(links.take_due(now), ["a"]);
    }

    #[test]
    fn a_phone_that_answers_but_refuses_asks_for_pairing() {
        let now = Instant::now();
        let known = [device("a")];
        let mut links = Links::default();
        links.reconcile(known.iter(), offline, now);
        for expected in [LinkPhase::Waiting, LinkPhase::Waiting, LinkPhase::Refused] {
            links.take_due(now + Duration::from_secs(600));
            links.failed("a", LinkFailure::Refused("recusado".into()), now);
            assert_eq!(links.phase("a"), Some(expected));
        }
        assert_eq!(links.error("a"), Some("recusado"));
        links.take_due(now + Duration::from_secs(600));
        links.failed("a", LinkFailure::Unreachable("fora".into()), now);
        assert_eq!(links.phase("a"), Some(LinkPhase::Waiting));
    }

    #[test]
    fn an_attempt_that_attached_waits_for_the_device_table_before_trying_again() {
        let now = Instant::now();
        let known = [device("a")];
        let mut links = Links::default();
        links.reconcile(known.iter(), offline, now);
        links.take_due(now);
        links.attached("a", now);
        links.reconcile(known.iter(), offline, now);
        assert!(links.take_due(now + Duration::from_secs(2)).is_empty());
        links.reconcile(known.iter(), |_| true, now);
        assert_eq!(links.phase("a"), Some(LinkPhase::Online));
        links.attached("a", now);
        assert_eq!(links.phase("a"), Some(LinkPhase::Online));
    }

    #[test]
    fn a_forgotten_phone_is_not_retried_when_its_attempt_ends() {
        let now = Instant::now();
        let mut links = Links::default();
        links.reconcile([device("a")].iter(), offline, now);
        links.take_due(now);
        links.reconcile([].iter(), offline, now);
        links.failed("a", LinkFailure::Unreachable("fora".into()), now);
        assert_eq!(links.next_attempt(), None);
    }

    #[test]
    fn known_devices_survive_a_restart_and_can_be_forgotten() {
        let dir = std::env::temp_dir().join(format!("droiddock-known-{}", std::process::id()));
        let path = dir.join("known-devices.json");
        let mut store = KnownDevices::load(path.clone());
        assert_eq!(store.iter().count(), 0);
        store
            .update("a", |device| {
                device.name = "Galaxy".into();
                device.address = Some("192.168.0.9:41234".into());
            })
            .unwrap();
        store.update("a", |device| device.auto_connect = false).unwrap();

        let mut reloaded = KnownDevices::load(path.clone());
        let phone = reloaded.get("a").unwrap();
        assert_eq!(phone.name, "Galaxy");
        assert_eq!(phone.address.as_deref(), Some("192.168.0.9:41234"));
        assert!(!phone.auto_connect);

        assert!(reloaded.forget("a").unwrap());
        assert_eq!(KnownDevices::load(path).iter().count(), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
