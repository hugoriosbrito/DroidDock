use crate::json_store;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};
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
const FAILURES_BEFORE_THE_PHONE_IS_AWAY: u32 = 3;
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

    fn host(&self) -> Option<Ipv4Addr> {
        host_of(self.address.as_deref()?)
    }

    fn is_kept_by_address(&self) -> bool {
        host_of(&self.id).is_some()
    }

    fn is_kept_by_local_port(&self) -> bool {
        host_of(&self.id).is_some_and(|host| host.is_loopback())
    }

    fn is_relay_copy(&self) -> bool {
        self.is_kept_by_local_port() && self.host().is_some_and(|host| !host.is_loopback())
    }
}

fn host_of(address: &str) -> Option<Ipv4Addr> {
    address.parse::<SocketAddrV4>().ok().map(|address| *address.ip())
}

fn without_relay_copies(devices: Vec<KnownDevice>) -> Vec<KnownDevice> {
    let (mut copies, others): (Vec<_>, Vec<_>) = devices.into_iter().partition(KnownDevice::is_relay_copy);
    copies.sort_by_key(|copy| std::cmp::Reverse(copy.last_seen));
    let copied_names: HashSet<String> = copies.iter().map(|copy| copy.name.clone()).collect();
    let mut kept: Vec<KnownDevice> = others
        .into_iter()
        .filter(|device| {
            let left_by_a_relay = copied_names.contains(&device.name) || device.name == device.id;
            !(device.is_kept_by_local_port() && left_by_a_relay)
        })
        .collect();
    for copy in copies {
        if let Some(address) = copy.address.clone().filter(|_| kept.iter().all(|other| other.host() != copy.host())) {
            kept.push(KnownDevice { id: address, ..copy });
        }
    }
    kept
}

pub(crate) struct KnownDevices {
    path: PathBuf,
    devices: Vec<KnownDevice>,
}

impl KnownDevices {
    pub(crate) fn load(path: PathBuf) -> Self {
        let devices = without_relay_copies(json_store::load(&path));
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

    pub(crate) fn drop_entry_kept_by_address(&mut self, id: &str) -> io::Result<()> {
        let Some(phone) = self.get(id).filter(|phone| !phone.is_kept_by_address()) else { return Ok(()) };
        let host = phone.host();
        let before = self.devices.len();
        self.devices.retain(|other| !other.is_kept_by_address() || host_of(&other.id) != host);
        if self.devices.len() == before {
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
    Returning,
    Connecting,
    Waiting,
    Refused,
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Presence {
    Online,
    Arriving,
    Away,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LinkFailure {
    Unreachable(String),
    Refused(String),
}

struct Link {
    phase: LinkPhase,
    attempting: bool,
    arriving: bool,
    failures: u32,
    refusals: u32,
    retry_at: Instant,
    last_attempt: Option<Instant>,
    error: Option<String>,
}

impl Link {
    fn fresh(phase: LinkPhase, now: Instant) -> Self {
        Self {
            phase,
            attempting: false,
            arriving: false,
            failures: 0,
            refusals: 0,
            retry_at: now,
            last_attempt: None,
            error: None,
        }
    }

    fn restarted(self, phase: LinkPhase, retry_at: Instant) -> Self {
        Self { attempting: self.attempting, last_attempt: self.last_attempt, ..Self::fresh(phase, retry_at) }
    }

    fn can_start(&self) -> bool {
        !self.attempting && !self.arriving && !matches!(self.phase, LinkPhase::Online | LinkPhase::Paused)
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
        presence: impl Fn(&str) -> Presence,
        now: Instant,
    ) {
        let mut kept = HashMap::new();
        for device in known {
            let link =
                self.links.remove(&device.id).unwrap_or_else(|| Link::fresh(LinkPhase::Connecting, now));
            let presence = presence(&device.id);
            let next = match (presence, link.phase) {
                (Presence::Online, _) => link.restarted(LinkPhase::Online, now),
                _ if !device.auto_connect => Link { phase: LinkPhase::Paused, ..link },
                (_, LinkPhase::Online) => link.restarted(LinkPhase::Returning, now),
                (_, LinkPhase::Paused) => link.restarted(LinkPhase::Connecting, now),
                _ => link,
            };
            kept.insert(device.id.clone(), Link { arriving: presence == Presence::Arriving, ..next });
        }
        self.links = kept;
    }

    pub(crate) fn take_due(&mut self, now: Instant) -> Vec<String> {
        let mut due: Vec<String> = Vec::new();
        for (id, link) in &mut self.links {
            if link.can_start() && link.retry_at <= now {
                link.attempting = true;
                link.last_attempt = Some(now);
                due.push(id.clone());
            }
        }
        due.sort();
        due
    }

    pub(crate) fn next_attempt(&self) -> Option<Instant> {
        self.links.values().filter(|link| link.can_start()).map(|link| link.retry_at).min()
    }

    pub(crate) fn is_attempting(&self, id: &str) -> bool {
        self.links.get(id).is_some_and(|link| link.attempting)
    }

    pub(crate) fn failed(&mut self, id: &str, failure: LinkFailure, now: Instant) {
        let Some(link) = self.links.get_mut(id) else { return };
        link.attempting = false;
        if link.phase == LinkPhase::Online {
            return;
        }
        let step = BACKOFF[(link.failures as usize).min(BACKOFF.len() - 1)];
        link.failures += 1;
        link.retry_at = now + step;
        let (refused, message) = match failure {
            LinkFailure::Refused(message) => (true, message),
            LinkFailure::Unreachable(message) => (false, message),
        };
        link.refusals = if refused { link.refusals + 1 } else { 0 };
        let still_returning =
            link.phase == LinkPhase::Returning && link.failures < FAILURES_BEFORE_THE_PHONE_IS_AWAY;
        link.phase = if link.refusals >= REFUSALS_BEFORE_PAIRING_HINT {
            LinkPhase::Refused
        } else if still_returning {
            LinkPhase::Returning
        } else {
            LinkPhase::Waiting
        };
        link.error = Some(message);
    }

    pub(crate) fn attached(&mut self, id: &str, now: Instant) {
        let Some(link) = self.links.get_mut(id) else { return };
        link.attempting = false;
        if link.phase != LinkPhase::Online {
            link.failures = 0;
            link.refusals = 0;
            link.error = None;
            link.retry_at = now + SETTLE;
        }
    }

    pub(crate) fn dropped(&mut self, id: &str) {
        if let Some(link) = self.links.get_mut(id) {
            link.attempting = false;
        }
    }

    pub(crate) fn wake(&mut self, id: &str, now: Instant) {
        if let Some(link) = self.links.get_mut(id).filter(|link| link.phase != LinkPhase::Online) {
            link.phase = LinkPhase::Connecting;
            link.failures = 0;
            link.refusals = 0;
            link.error = None;
            link.retry_at = now;
        }
    }

    pub(crate) fn wake_all(&mut self, now: Instant) {
        for link in self.links.values_mut().filter(|link| link.can_start()) {
            link.failures = 0;
            link.retry_at = now;
        }
    }

    pub(crate) fn heard(&mut self, id: &str, now: Instant) {
        let Some(link) = self.links.get_mut(id) else { return };
        let quiet = link.last_attempt.is_none_or(|at| now.duration_since(at) >= ANNOUNCEMENT_QUIET);
        if link.can_start() && quiet {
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

    fn offline(_: &str) -> Presence {
        Presence::Away
    }

    fn online(_: &str) -> Presence {
        Presence::Online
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
        links.reconcile(known.iter(), online, now);
        assert_eq!(links.phase("a"), Some(LinkPhase::Online));
        assert!(links.take_due(now).is_empty());

        links.reconcile(known.iter(), offline, now);
        assert_eq!(links.phase("a"), Some(LinkPhase::Returning));
        assert_eq!(links.take_due(now), ["a"]);
        assert!(links.is_attempting("a"));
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
        links.reconcile(known.iter(), online, now);
        assert_eq!(links.phase("a"), Some(LinkPhase::Online));
        links.attached("a", now);
        assert_eq!(links.phase("a"), Some(LinkPhase::Online));
    }

    #[test]
    fn a_link_being_identified_is_left_alone() {
        let now = Instant::now();
        let known = [device("a")];
        let mut links = Links::default();
        links.reconcile(known.iter(), online, now);
        links.reconcile(known.iter(), |_| Presence::Arriving, now);
        assert_eq!(links.phase("a"), Some(LinkPhase::Returning));
        assert!(links.take_due(now).is_empty());
        assert_eq!(links.next_attempt(), None);
        links.reconcile(known.iter(), offline, now);
        assert_eq!(links.take_due(now), ["a"]);
    }

    #[test]
    fn an_attempt_left_from_before_a_return_is_never_doubled() {
        let now = Instant::now();
        let known = [device("a")];
        let mut links = Links::default();
        links.reconcile(known.iter(), offline, now);
        assert_eq!(links.take_due(now), ["a"]);
        links.reconcile(known.iter(), online, now);
        links.reconcile(known.iter(), offline, now);
        assert!(links.take_due(now).is_empty());
        links.failed("a", LinkFailure::Unreachable("fora".into()), now);
        assert_eq!(links.take_due(now + Duration::from_secs(1)), ["a"]);
    }

    #[test]
    fn asking_to_reconnect_shows_progress_until_the_attempt_answers() {
        let now = Instant::now();
        let known = [device("a")];
        let mut links = Links::default();
        links.reconcile(known.iter(), offline, now);
        links.take_due(now);
        links.failed("a", LinkFailure::Unreachable("fora".into()), now);
        assert_eq!(links.phase("a"), Some(LinkPhase::Waiting));
        links.wake("a", now);
        assert_eq!(links.phase("a"), Some(LinkPhase::Connecting));
        assert_eq!(links.take_due(now), ["a"]);
        links.failed("a", LinkFailure::Unreachable("fora".into()), now);
        assert_eq!(links.phase("a"), Some(LinkPhase::Waiting));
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

    fn seen(id: &str, name: &str, address: &str, last_seen: i64) -> KnownDevice {
        KnownDevice {
            name: name.to_owned(),
            address: Some(address.to_owned()),
            last_seen,
            ..device(id)
        }
    }

    #[test]
    fn copies_saved_under_relay_ports_collapse_into_one_phone() {
        let saved = vec![
            seen("127.0.0.1:37535", "SM-S931B", "192.168.0.9:41111", 10),
            seen("127.0.0.1:2992", "SM-S931B", "192.168.0.9:45617", 30),
            seen("127.0.0.1:29680", "SM-S931B", "192.168.0.9:45617", 20),
            seen("127.0.0.1:63323", "SM-S931B", "127.0.0.1:63323", 40),
            seen("127.0.0.1:1442", "127.0.0.1:1442", "127.0.0.1:1442", 41),
            seen("127.0.0.1:5601", "sdk_gphone64", "127.0.0.1:5601", 5),
            seen("EAIZ", "Redmi", "192.168.0.7:5555", 6),
        ];
        let once = without_relay_copies(saved);
        assert_eq!(
            once,
            [
                seen("127.0.0.1:5601", "sdk_gphone64", "127.0.0.1:5601", 5),
                seen("EAIZ", "Redmi", "192.168.0.7:5555", 6),
                seen("192.168.0.9:45617", "SM-S931B", "192.168.0.9:45617", 30),
            ]
        );
        assert_eq!(without_relay_copies(once.clone()), once);
    }

    #[test]
    fn copies_of_a_phone_already_saved_by_its_serial_just_disappear() {
        let phone = seen("R3C", "SM-S931B", "192.168.0.9:45617", 50);
        let copy = seen("127.0.0.1:2992", "SM-S931B", "192.168.0.9:41111", 30);
        assert_eq!(without_relay_copies(vec![copy, phone.clone()]), [phone]);
    }

    #[test]
    fn a_phone_that_reveals_its_serial_replaces_the_entry_kept_by_address() {
        let dir = std::env::temp_dir().join(format!("droiddock-reveal-{}", std::process::id()));
        let path = dir.join("known-devices.json");
        json_store::save(
            &path,
            &vec![
                seen("127.0.0.1:2992", "SM-S931B", "192.168.0.9:45617", 30),
                seen("192.168.0.7:5555", "TV", "192.168.0.7:5555", 5),
            ],
        )
        .unwrap();
        let mut store = KnownDevices::load(path.clone());
        assert!(store.get("192.168.0.9:45617").is_some());
        store.update("R3C", |phone| phone.address = Some("192.168.0.9:40001".into())).unwrap();
        store.drop_entry_kept_by_address("R3C").unwrap();
        let ids = |store: &KnownDevices| store.iter().map(|phone| phone.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&store), ["192.168.0.7:5555", "R3C"]);
        assert_eq!(ids(&KnownDevices::load(path)), ["192.168.0.7:5555", "R3C"]);
        std::fs::remove_dir_all(dir).unwrap();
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
