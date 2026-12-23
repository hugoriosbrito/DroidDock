use crate::adb_client::{self, DeviceTable};
use crate::connection::Roster;
use crate::known_devices::{KnownDevice, KnownDevices, LinkFailure, LinkPhase, Links, Presence};
use crate::{mdns_wifi, wifi_relay, Device};
use chrono::Local;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::net::SocketAddrV4;
use std::time::Instant;

pub(crate) const IDENTITY_PROBE: &str = "echo id=$(getprop ro.serialno); echo market=$(getprop ro.product.marketname); \
     echo model=$(getprop ro.product.model); echo qemu=$(getprop ro.kernel.qemu) $(getprop ro.boot.qemu)";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Identity {
    pub id: String,
    pub name: String,
}

pub(crate) fn parse_identity(address: &str, raw: &str) -> Option<Identity> {
    let line = |name: &str| {
        raw.lines().find_map(|line| line.trim().strip_prefix(name)?.strip_prefix('=')).map(str::trim)
    };
    let field = |name: &str| line(name).filter(|value| !value.is_empty());
    let answered = line("id").is_some();
    let is_emulator = address.starts_with("emulator-")
        || field("qemu").is_some_and(|flags| flags.split_whitespace().any(|flag| flag == "1"));
    let is_unique = |id: &&str| {
        !id.eq_ignore_ascii_case("unknown") && !id.to_ascii_uppercase().starts_with("EMULATOR")
    };
    let id = field("id").filter(is_unique).filter(|_| !is_emulator);
    answered.then(|| Identity {
        id: id.unwrap_or(address).to_owned(),
        name: field("market").or_else(|| field("model")).unwrap_or(address).to_owned(),
    })
}

pub(crate) fn network_address(serial: &str) -> String {
    wifi_relay::target_of(serial).map_or_else(|| serial.to_owned(), |target| target.to_string())
}

pub(crate) fn is_the_saved_phone(saved: &KnownDevice, address: &str, answered: &Identity) -> bool {
    answered.id == saved.id || saved.id == address
}

fn owner_of_link<'a>(
    device: &Device,
    mut known: impl Iterator<Item = &'a KnownDevice>,
) -> Option<&'a KnownDevice> {
    if device.state == "unauthorized" || device.transport != "Wi-Fi" {
        return None;
    }
    let address = network_address(&device.serial);
    let instance = device.serial.split_once("._adb").map(|(instance, _)| instance);
    known.find(|saved| {
        saved.address.as_deref() == Some(address.as_str())
            || instance.is_some_and(|instance| saved.announces_as(instance))
    })
}

fn lan_address(serial: &str, identity: &Identity) -> Option<String> {
    if let Some(target) = wifi_relay::target_of(serial) {
        return Some(target.to_string());
    }
    let reachable_by_others = |address: SocketAddrV4| !address.ip().is_loopback() || identity.id == serial;
    if let Ok(address) = serial.parse::<SocketAddrV4>() {
        return reachable_by_others(address).then(|| serial.to_owned());
    }
    heard_service(identity).map(|service| service.address)
}

fn announced_instance(serial: &str, identity: &Identity) -> Option<String> {
    serial
        .split_once("._adb")
        .map(|(instance, _)| instance.to_owned())
        .or_else(|| heard_service(identity).map(|service| service.instance))
}

fn heard_service(identity: &Identity) -> Option<mdns_wifi::DiscoveredMdns> {
    let phone = KnownDevice { id: identity.id.clone(), ..KnownDevice::default() };
    mdns_wifi::heard_connect_services().into_iter().find(|service| phone.announces_as(&service.instance))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct KnownDeviceView {
    id: String,
    name: String,
    address: Option<String>,
    auto_connect: bool,
    last_seen: i64,
    phase: LinkPhase,
    serials: Vec<String>,
    error: Option<String>,
}

pub(crate) enum Request {
    Trust { serial: String },
    Pause { serial: String },
    Connect { id: String },
    Forget { id: String },
    RetryAll,
}

pub(crate) struct Attempt {
    pub phone: KnownDevice,
    pub table: DeviceTable,
    pub silent: HashSet<String>,
    pub saved: HashSet<String>,
}

pub(crate) struct Step {
    pub roster: Roster,
    pub known: Vec<KnownDeviceView>,
    pub attempts: Vec<Attempt>,
    pub unwanted: Vec<String>,
    pub notes: Vec<(&'static str, String)>,
}

pub(crate) struct Phones {
    known: KnownDevices,
    links: Links,
    identities: HashMap<String, Option<Identity>>,
    silent: HashSet<String>,
    trusted: HashSet<String>,
    dismissed: HashSet<String>,
    unwanted: Vec<String>,
    notes: Vec<(&'static str, String)>,
    table: DeviceTable,
}

impl Phones {
    pub(crate) fn new(known: KnownDevices) -> Self {
        Self {
            known,
            links: Links::default(),
            identities: HashMap::new(),
            silent: HashSet::new(),
            trusted: HashSet::new(),
            dismissed: HashSet::new(),
            unwanted: Vec::new(),
            notes: Vec::new(),
            table: DeviceTable::default(),
        }
    }

    pub(crate) fn next_attempt(&self) -> Option<Instant> {
        self.links.next_attempt().filter(|_| self.table.tracking)
    }

    pub(crate) fn adopt_table(&mut self, table: DeviceTable) -> Vec<String> {
        let departed: Vec<Identity> = self
            .identities
            .iter()
            .filter(|(serial, _)| !table.is_online(serial))
            .filter_map(|(_, identity)| identity.clone())
            .collect();
        for identity in &departed {
            self.touch(identity);
        }
        self.identities.retain(|serial, _| table.is_online(serial));
        self.silent.retain(|serial| table.is_online(serial));
        self.trusted.retain(|serial| table.is_online(serial));
        let mut unidentified = Vec::new();
        for device in table.devices.iter().filter(|device| device.state == "device") {
            if !self.identities.contains_key(&device.serial) {
                self.identities.insert(device.serial.clone(), None);
                unidentified.push(device.serial.clone());
            }
        }
        self.table = table;
        unidentified
    }

    pub(crate) fn identified(&mut self, serial: &str, answered: Option<Identity>) {
        let Some(slot) = self.identities.get_mut(serial) else { return };
        match answered {
            Some(identity) => {
                *slot = Some(identity.clone());
                self.learn(serial, &identity);
            }
            None => {
                self.silent.insert(serial.to_owned());
            }
        }
    }

    pub(crate) fn attempted(&mut self, id: &str, result: Result<String, LinkFailure>, now: Instant) {
        let dismissed = self.dismissed.remove(id);
        match result {
            Ok(serial) if dismissed => {
                self.links.dropped(id);
                self.unwanted.push(serial);
            }
            Ok(serial) => {
                let name = self.known.get(id).map_or(id, |device| device.name.as_str());
                self.notes.push(("info", format!("{name} reconectado por Wi-Fi ({serial}).")));
                self.links.attached(id, now);
            }
            Err(failure) => self.links.failed(id, failure, now),
        }
    }

    pub(crate) fn handle(&mut self, request: Request, now: Instant) {
        match request {
            Request::Trust { serial } => {
                self.trusted.insert(serial.clone());
                if let Some(Some(identity)) = self.identities.get(&serial).cloned() {
                    self.dismissed.remove(&identity.id);
                    self.learn(&serial, &identity);
                }
            }
            Request::Pause { serial } => {
                if let Some(id) = self.saved_behind(&serial) {
                    self.dismiss(&id);
                    self.remember(&id, |device| device.auto_connect = false);
                }
            }
            Request::Connect { id } => {
                if self.known.get(&id).is_some() {
                    self.dismissed.remove(&id);
                    self.remember(&id, |device| device.auto_connect = true);
                    self.links.wake(&id, now);
                }
            }
            Request::Forget { id } => {
                self.dismiss(&id);
                if let Err(e) = self.known.forget(&id) {
                    self.notes.push(("error", format!("Nao foi possivel esquecer o aparelho: {e}")));
                }
            }
            Request::RetryAll => self.links.wake_all(now),
        }
    }

    pub(crate) fn network_changed(&mut self, now: Instant) {
        self.links.wake_all(now);
    }

    pub(crate) fn heard(&mut self, services: &[mdns_wifi::DiscoveredMdns], now: Instant) {
        for service in services {
            if let Some(device) = self.known.iter().find(|device| device.announces_as(&service.instance)) {
                self.links.heard(&device.id, now);
            }
        }
    }

    fn saved_behind(&self, serial: &str) -> Option<String> {
        if let Some(Some(identity)) = self.identities.get(serial) {
            return self.known.get(&identity.id).map(|saved| saved.id.clone());
        }
        let address = network_address(serial);
        self.known.iter().find(|saved| saved.address.as_deref() == Some(&address)).map(|saved| saved.id.clone())
    }

    fn dismiss(&mut self, id: &str) {
        if self.links.is_attempting(id) {
            self.dismissed.insert(id.to_owned());
        }
    }

    fn learn(&mut self, serial: &str, identity: &Identity) {
        if adb_client::transport_of(serial) != "Wi-Fi" {
            self.touch(identity);
            return;
        }
        if self.dismissed.contains(&identity.id) {
            return;
        }
        let address = lan_address(serial, identity);
        let instance = announced_instance(serial, identity);
        let asked_for = self.trusted.remove(serial);
        let name = identity.name.clone();
        self.remember(&identity.id, |device| {
            device.name = name;
            device.last_seen = Local::now().timestamp();
            device.auto_connect |= asked_for;
            device.address = address.or(device.address.take());
            device.instance = instance.or(device.instance.take());
        });
        if let Err(e) = self.known.drop_entry_kept_by_address(&identity.id) {
            self.notes.push(("error", format!("Nao foi possivel atualizar os aparelhos conhecidos: {e}")));
        }
    }

    fn touch(&mut self, identity: &Identity) {
        if self.known.get(&identity.id).is_some() {
            self.remember(&identity.id, |device| device.last_seen = Local::now().timestamp());
        }
    }

    fn remember(&mut self, id: &str, change: impl FnOnce(&mut KnownDevice)) {
        if let Err(e) = self.known.update(id, change) {
            self.notes.push(("error", format!("Nao foi possivel salvar o aparelho conhecido: {e}")));
        }
    }

    fn describe(&self, device: &Device) -> Device {
        let identity = self.identities.get(&device.serial).and_then(Option::as_ref).map(|found| found.id.clone());
        let owner = match identity {
            Some(_) => None,
            None => owner_of_link(device, self.known.iter()).map(|saved| saved.id.clone()),
        };
        let speaks_for_itself = identity.is_none() && owner.is_none() && self.silent.contains(&device.serial);
        Device {
            identity: identity.or_else(|| speaks_for_itself.then(|| device.serial.clone())),
            owner,
            ..device.clone()
        }
    }

    fn presence(&self, roster: &Roster, id: &str) -> Presence {
        if !roster.online_serials(id).is_empty() {
            return Presence::Online;
        }
        let being_identified = roster.devices.iter().any(|device| {
            device.state == "device"
                && device.owner.as_deref() == Some(id)
                && !self.silent.contains(&device.serial)
        });
        if being_identified { Presence::Arriving } else { Presence::Away }
    }

    pub(crate) fn settle(&mut self, now: Instant) -> Step {
        let roster = Roster {
            tracking: self.table.tracking,
            devices: self.table.devices.iter().map(|device| self.describe(device)).collect(),
        };
        let presence: HashMap<String, Presence> =
            self.known.iter().map(|saved| (saved.id.clone(), self.presence(&roster, &saved.id))).collect();
        self.links.reconcile(self.known.iter(), |id| presence.get(id).copied().unwrap_or(Presence::Away), now);
        let due = if self.table.tracking { self.links.take_due(now) } else { Vec::new() };
        let saved: HashSet<String> =
            self.known.iter().filter(|saved| saved.auto_connect).map(|saved| saved.id.clone()).collect();
        let attempts = due
            .iter()
            .filter_map(|id| self.known.get(id))
            .map(|phone| Attempt {
                phone: phone.clone(),
                table: self.table.clone(),
                silent: self.silent.clone(),
                saved: saved.clone(),
            })
            .collect();
        let known = self
            .known
            .iter()
            .map(|device| KnownDeviceView {
                id: device.id.clone(),
                name: device.name.clone(),
                address: device.address.clone(),
                auto_connect: device.auto_connect,
                last_seen: device.last_seen,
                phase: self.links.phase(&device.id).unwrap_or(LinkPhase::Waiting),
                serials: roster.online_serials(&device.id),
                error: self.links.error(&device.id).map(str::to_owned),
            })
            .collect();
        Step {
            roster,
            known,
            attempts,
            unwanted: std::mem::take(&mut self.unwanted),
            notes: std::mem::take(&mut self.notes),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Duration;

    const GALAXY_S25: &str = "id=R3CXB0ABCDE\nmarket=\nmodel=SM-S931B\nqemu=0\n";
    const XIAOMI: &str = "id=R9XT70FGHIJ\nmarket=Redmi Note\nmodel=22101316G\nqemu=\n";

    fn device(serial: &str, state: &str) -> Device {
        Device {
            serial: serial.to_owned(),
            state: state.to_owned(),
            model: "Phone".to_owned(),
            transport: adb_client::transport_of(serial).to_owned(),
            identity: None,
            owner: None,
        }
    }

    fn table(devices: &[(&str, &str)]) -> DeviceTable {
        DeviceTable {
            tracking: true,
            devices: devices.iter().map(|(serial, state)| device(serial, state)).collect(),
        }
    }

    struct Scene {
        phones: Phones,
        store: PathBuf,
        now: Instant,
    }

    impl Scene {
        fn new(name: &str) -> Self {
            let store = std::env::temp_dir()
                .join(format!("droiddock-{name}-{}", std::process::id()))
                .join("known-devices.json");
            let _ = std::fs::remove_dir_all(store.parent().unwrap());
            Self { phones: Phones::new(KnownDevices::load(store.clone())), store, now: Instant::now() }
        }

        fn later(&mut self, millis: u64) {
            self.now += Duration::from_millis(millis);
        }

        fn sees(&mut self, devices: &[(&str, &str)]) -> Vec<String> {
            self.phones.adopt_table(table(devices))
        }

        fn answers(&mut self, serial: &str, raw: &str) {
            self.phones.identified(serial, parse_identity(&network_address(serial), raw));
        }

        fn settle(&mut self) -> Step {
            self.phones.settle(self.now)
        }

        fn saved_on_disk(&self) -> Vec<String> {
            KnownDevices::load(self.store.clone()).iter().map(|saved| saved.id.clone()).collect()
        }
    }

    impl Drop for Scene {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(self.store.parent().unwrap());
        }
    }

    fn phases(step: &Step) -> Vec<(&str, LinkPhase)> {
        step.known.iter().map(|view| (view.id.as_str(), view.phase)).collect()
    }

    fn relay_to(address: &str) -> String {
        wifi_relay::ensure(address.parse().unwrap()).unwrap().0
    }

    #[test]
    fn the_same_phone_has_one_identity_on_the_cable_and_on_the_network() {
        let cable = parse_identity("R3CXB0ABCDE", GALAXY_S25).unwrap();
        let network = parse_identity("192.168.0.9:41234", GALAXY_S25).unwrap();
        assert_eq!(cable, network);
        assert_eq!((cable.id.as_str(), cable.name.as_str()), ("R3CXB0ABCDE", "SM-S931B"));
        assert_eq!(parse_identity("192.168.0.7:5555", XIAOMI).unwrap().name, "Redmi Note");
    }

    #[test]
    fn a_phone_that_reports_qemu_zero_is_not_an_emulator() {
        for flags in ["", "0", "0 0", " 0"] {
            let raw = format!("id=R3CXB0ABCDE\nmarket=\nmodel=SM-S931B\nqemu={flags}\n");
            for port in ["127.0.0.1:37535", "127.0.0.1:2992", "192.168.0.9:45617"] {
                assert_eq!(parse_identity(port, &raw).unwrap().id, "R3CXB0ABCDE", "qemu={flags}");
            }
        }
    }

    #[test]
    fn emulators_and_phones_without_a_serial_are_identified_by_their_address() {
        for flags in ["1", "1 1", "0 1"] {
            let emulator = format!("id=R3CXB0ABCDE\nmarket=\nmodel=sdk_gphone64\nqemu={flags}\n");
            assert_eq!(parse_identity("127.0.0.1:5601", &emulator).unwrap().id, "127.0.0.1:5601");
        }
        let emulator = "id=EMULATOR36X1X9X0\nmarket=\nmodel=sdk_gphone64\nqemu=1\n";
        assert_eq!(parse_identity("emulator-5554", emulator).unwrap().id, "emulator-5554");
        let tv = parse_identity("192.168.0.9:5555", "id=unknown\nmodel=TV\n").unwrap();
        assert_eq!((tv.id.as_str(), tv.name.as_str()), ("192.168.0.9:5555", "TV"));
    }

    #[test]
    fn a_phone_that_did_not_answer_has_no_identity() {
        assert_eq!(parse_identity("127.0.0.1:37535", ""), None);
        assert_eq!(parse_identity("127.0.0.1:37535", "error: device offline"), None);
    }

    #[test]
    fn a_relayed_phone_is_addressed_by_its_place_on_the_network() {
        let relayed = relay_to("198.51.100.23:45617");
        assert_eq!(network_address(&relayed), "198.51.100.23:45617");
        assert!(wifi_relay::stop(&relayed));
        assert_eq!(network_address("192.168.0.9:41234"), "192.168.0.9:41234");
    }

    #[test]
    fn a_loopback_address_is_only_remembered_for_an_emulator() {
        let phone = Identity { id: "R3C".into(), name: "Phone".into() };
        let emulator = Identity { id: "127.0.0.1:5601".into(), name: "sdk".into() };
        assert_eq!(lan_address("127.0.0.1:7629", &phone), None);
        assert_eq!(lan_address("127.0.0.1:5601", &emulator).as_deref(), Some("127.0.0.1:5601"));
        assert_eq!(lan_address("192.168.0.9:41234", &phone).as_deref(), Some("192.168.0.9:41234"));
    }

    #[test]
    fn a_phone_known_only_by_its_address_accepts_whoever_answers_there() {
        let answered = parse_identity("192.168.0.9:45617", GALAXY_S25).unwrap();
        let saved = |id: &str| KnownDevice { id: id.into(), ..KnownDevice::default() };
        assert!(is_the_saved_phone(&saved("R3CXB0ABCDE"), "192.168.0.9:45617", &answered));
        assert!(is_the_saved_phone(&saved("192.168.0.9:45617"), "192.168.0.9:45617", &answered));
        assert!(!is_the_saved_phone(&saved("OTHER"), "192.168.0.9:45617", &answered));
    }

    #[test]
    fn a_link_that_is_not_identified_yet_belongs_to_the_saved_phone_at_its_address() {
        let saved = [KnownDevice {
            id: "R3C".into(),
            address: Some("192.168.0.9:45617".into()),
            ..KnownDevice::default()
        }];
        let owner = |serial: &str, state: &str| {
            owner_of_link(&device(serial, state), saved.iter()).map(|saved| saved.id.as_str())
        };
        assert_eq!(owner("192.168.0.9:45617", "offline"), Some("R3C"));
        assert_eq!(owner("192.168.0.9:45617", "device"), Some("R3C"));
        assert_eq!(owner("adb-R3C-Yk3v9Q._adb-tls-connect._tcp", "offline"), Some("R3C"));
        assert_eq!(owner("192.168.0.9:45617", "unauthorized"), None);
        assert_eq!(owner("192.168.0.77:5555", "offline"), None);
        assert_eq!(owner("R3C", "offline"), None);
    }

    #[test]
    fn a_phone_that_drops_and_returns_hundreds_of_times_stays_one_saved_phone() {
        let mut scene = Scene::new("flapping");
        let mut ports = HashSet::new();
        for round in 0..300u16 {
            let address = format!("198.51.100.40:{}", 40000 + round / 10);
            let serial = relay_to(&address);
            ports.insert(serial.clone());

            assert_eq!(scene.sees(&[(&serial, "device")]), std::slice::from_ref(&serial));
            let arriving = scene.settle();
            assert!(arriving.attempts.is_empty(), "round {round} attacked a link that was arriving");
            scene.answers(&serial, GALAXY_S25);
            let online = scene.settle();
            assert_eq!(phases(&online), [("R3CXB0ABCDE", LinkPhase::Online)], "round {round}");
            assert_eq!(online.known[0].address.as_deref(), Some(address.as_str()));

            scene.later(700);
            scene.sees(&[(&serial, "offline")]);
            let dropped = scene.settle();
            assert_eq!(phases(&dropped), [("R3CXB0ABCDE", LinkPhase::Returning)], "round {round}");
            assert_eq!(dropped.attempts.len(), 1, "round {round}");
            assert_eq!(dropped.roster.devices[0].owner.as_deref(), Some("R3CXB0ABCDE"));

            wifi_relay::stop(&serial);
            scene.sees(&[]);
            assert!(scene.settle().attempts.is_empty(), "one attempt at a time");
            scene.phones.attempted("R3CXB0ABCDE", Ok("next".into()), scene.now);
            scene.settle();
        }
        assert!(ports.len() > 100, "the relay must have changed ports, saw {}", ports.len());
        assert_eq!(scene.saved_on_disk(), ["R3CXB0ABCDE"]);
    }

    #[test]
    fn a_phone_without_a_serial_stays_one_saved_phone_across_relay_ports() {
        let mut scene = Scene::new("no-serial");
        for _ in 0..20 {
            let serial = relay_to("198.51.100.41:5555");
            scene.sees(&[(&serial, "device")]);
            scene.answers(&serial, "id=unknown\nmarket=\nmodel=TV\nqemu=\n");
            scene.settle();
            wifi_relay::stop(&serial);
            scene.sees(&[]);
            scene.settle();
        }
        assert_eq!(scene.saved_on_disk(), ["198.51.100.41:5555"]);
    }

    #[test]
    fn a_phone_that_never_answers_is_shown_but_never_saved() {
        let mut scene = Scene::new("silent");
        for _ in 0..20 {
            let serial = relay_to("198.51.100.42:5555");
            scene.sees(&[(&serial, "device")]);
            scene.phones.handle(Request::Trust { serial: serial.clone() }, scene.now);
            scene.answers(&serial, "");
            let step = scene.settle();
            assert!(step.known.is_empty());
            assert_eq!(step.roster.devices[0].identity.as_deref(), Some(serial.as_str()));
            wifi_relay::stop(&serial);
        }
        assert!(scene.saved_on_disk().is_empty());
    }

    #[test]
    fn the_visible_phase_holds_still_while_attempts_repeat() {
        let mut scene = Scene::new("steady");
        scene.sees(&[("192.168.0.9:41234", "device")]);
        scene.answers("192.168.0.9:41234", GALAXY_S25);
        scene.settle();
        scene.sees(&[]);
        let mut shown = vec![phases(&scene.settle())[0].1];
        for _ in 0..40 {
            scene.phones.attempted("R3CXB0ABCDE", Err(LinkFailure::Unreachable("fora".into())), scene.now);
            shown.push(phases(&scene.settle())[0].1);
            scene.later(31_000);
            let step = scene.settle();
            assert_eq!(step.attempts.len(), 1);
            shown.push(phases(&step)[0].1);
        }
        shown.dedup();
        assert_eq!(shown, [LinkPhase::Returning, LinkPhase::Waiting]);
    }

    #[test]
    fn a_silent_link_of_a_saved_phone_is_retried_instead_of_listed() {
        let mut scene = Scene::new("stuck");
        scene.sees(&[("192.168.0.9:41234", "device")]);
        scene.answers("192.168.0.9:41234", GALAXY_S25);
        scene.settle();
        scene.sees(&[]);
        scene.settle();
        scene.phones.attempted("R3CXB0ABCDE", Ok("192.168.0.9:41234".into()), scene.now);
        scene.sees(&[("192.168.0.9:41234", "device")]);
        scene.answers("192.168.0.9:41234", "");
        scene.later(11_000);
        let step = scene.settle();
        assert_eq!(step.roster.devices[0].identity, None);
        assert_eq!(step.roster.devices[0].owner.as_deref(), Some("R3CXB0ABCDE"));
        assert_eq!(step.attempts.len(), 1);
        assert!(step.attempts[0].silent.contains("192.168.0.9:41234"));
    }

    #[test]
    fn a_phone_dismissed_during_an_attempt_does_not_come_back() {
        for forget in [true, false] {
            let mut scene = Scene::new(if forget { "forgotten" } else { "paused" });
            scene.sees(&[("192.168.0.9:41234", "device")]);
            scene.answers("192.168.0.9:41234", GALAXY_S25);
            scene.settle();
            scene.sees(&[("192.168.0.9:41234", "offline")]);
            assert_eq!(scene.settle().attempts.len(), 1);
            let request = if forget {
                Request::Forget { id: "R3CXB0ABCDE".into() }
            } else {
                Request::Pause { serial: "192.168.0.9:41234".into() }
            };
            scene.phones.handle(request, scene.now);
            scene.settle();
            scene.sees(&[("192.168.0.9:41234", "device")]);
            scene.answers("192.168.0.9:41234", GALAXY_S25);
            scene.phones.attempted("R3CXB0ABCDE", Ok("192.168.0.9:41234".into()), scene.now);
            assert_eq!(scene.settle().unwanted, ["192.168.0.9:41234"]);
            scene.sees(&[]);
            let after = scene.settle();
            assert!(after.attempts.is_empty());
            if forget {
                assert!(after.known.is_empty());
                assert!(scene.saved_on_disk().is_empty());
            } else {
                assert_eq!(phases(&after), [("R3CXB0ABCDE", LinkPhase::Paused)]);
            }
        }
    }

    #[test]
    fn two_phones_drop_and_return_without_touching_each_other() {
        let mut scene = Scene::new("two");
        let (galaxy, redmi) = ("192.168.0.9:41234", "192.168.0.7:5555");
        scene.sees(&[(galaxy, "device"), (redmi, "device")]);
        scene.answers(galaxy, GALAXY_S25);
        scene.answers(redmi, XIAOMI);
        scene.settle();
        for _ in 0..50 {
            scene.sees(&[(galaxy, "offline"), (redmi, "device")]);
            let step = scene.settle();
            assert_eq!(
                phases(&step),
                [("R3CXB0ABCDE", LinkPhase::Returning), ("R9XT70FGHIJ", LinkPhase::Online)]
            );
            assert_eq!(step.attempts.len(), 1);
            assert!(step.attempts[0].saved.contains("R9XT70FGHIJ"));
            scene.phones.attempted("R3CXB0ABCDE", Ok(galaxy.into()), scene.now);
            scene.sees(&[(galaxy, "device"), (redmi, "device")]);
            scene.answers(galaxy, GALAXY_S25);
            scene.settle();
        }
        assert_eq!(scene.saved_on_disk(), ["R3CXB0ABCDE", "R9XT70FGHIJ"]);
    }
}
