use crate::adb_client::{self, DeviceTable};
use crate::known_devices::{KnownDevice, KnownDevices, LinkFailure, LinkPhase, Links};
use crate::{emit_log, mdns_wifi, wifi_relay, Device};
use chrono::Local;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::net::SocketAddrV4;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinSet;

const IDENTITY_PROBE: &str = "echo id=$(getprop ro.serialno); echo market=$(getprop ro.product.marketname); \
     echo model=$(getprop ro.product.model); echo qemu=$(getprop ro.kernel.qemu)$(getprop ro.boot.qemu)";
const IDENTITY_TIMEOUT_MS: u64 = 4000;
const IDENTITY_ATTEMPTS: u32 = 3;
const ANSWER_BUDGET: Duration = Duration::from_millis(1500);
const CONNECT_BUDGET: Duration = Duration::from_secs(12);
const DISCONNECT_BUDGET: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Roster {
    pub tracking: bool,
    pub devices: Vec<Device>,
}

impl Roster {
    fn online(&self) -> impl Iterator<Item = &Device> {
        self.devices.iter().filter(|device| device.state == "device")
    }

    fn online_serials(&self, identity: &str) -> Vec<String> {
        self.online()
            .filter(|device| device.identity.as_deref() == Some(identity))
            .map(|device| device.serial.clone())
            .collect()
    }

    pub(crate) fn reachable(&self) -> Vec<(String, String)> {
        self.online()
            .map(|device| {
                (device.serial.clone(), device.identity.clone().unwrap_or_else(|| device.serial.clone()))
            })
            .collect()
    }

    pub(crate) fn identity_of(&self, serial: &str) -> Option<String> {
        self.online().find(|device| device.serial == serial)?.identity.clone()
    }

    pub(crate) fn route_to(&self, identity: &str, preferred: &str) -> Option<String> {
        self.online()
            .filter(|device| device.identity.as_deref() == Some(identity))
            .min_by_key(|device| {
                (device.serial != preferred, device.transport != "USB", device.serial.clone())
            })
            .map(|device| device.serial.clone())
    }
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

fn roster_sender() -> &'static watch::Sender<Roster> {
    static ROSTER: OnceLock<watch::Sender<Roster>> = OnceLock::new();
    ROSTER.get_or_init(|| watch::channel(Roster::default()).0)
}

fn known_sender() -> &'static watch::Sender<Vec<KnownDeviceView>> {
    static KNOWN: OnceLock<watch::Sender<Vec<KnownDeviceView>>> = OnceLock::new();
    KNOWN.get_or_init(|| watch::channel(Vec::new()).0)
}

pub(crate) fn roster() -> Roster {
    roster_sender().borrow().clone()
}

pub(crate) fn watch_roster() -> watch::Receiver<Roster> {
    roster_sender().subscribe()
}

enum Request {
    Trust { serial: String },
    Pause { serial: String },
    Connect { id: String },
    Forget { id: String },
    RetryAll,
}

type Mailbox = mpsc::UnboundedSender<(Request, oneshot::Sender<()>)>;
static MAILBOX: OnceLock<Mailbox> = OnceLock::new();

async fn ask(request: Request) {
    let (done, applied) = oneshot::channel();
    if let Some(mailbox) = MAILBOX.get() {
        if mailbox.send((request, done)).is_ok() {
            let _ = applied.await;
        }
    }
}

pub(crate) fn start(app: AppHandle, store: PathBuf) {
    let (mailbox, requests) = mpsc::unbounded_channel();
    if MAILBOX.set(mailbox).is_err() {
        return;
    }
    let supervisor = Supervisor {
        app,
        known: KnownDevices::load(store),
        links: Links::default(),
        identities: HashMap::new(),
        trusted: HashSet::new(),
        jobs: JoinSet::new(),
        table: DeviceTable::default(),
    };
    tauri::async_runtime::spawn(supervisor.run(requests));
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Identity {
    id: String,
    name: String,
}

enum Outcome {
    Identified { serial: String, identity: Identity },
    Attempted { id: String, result: Result<String, LinkFailure> },
}

struct Supervisor {
    app: AppHandle,
    known: KnownDevices,
    links: Links,
    identities: HashMap<String, Option<Identity>>,
    trusted: HashSet<String>,
    jobs: JoinSet<Outcome>,
    table: DeviceTable,
}

impl Supervisor {
    async fn run(mut self, mut requests: mpsc::UnboundedReceiver<(Request, oneshot::Sender<()>)>) {
        let mut table = adb_client::watch_devices();
        let mut heard = mdns_wifi::watch_announcements();
        let mut network = mdns_wifi::watch_network();
        table.mark_changed();
        loop {
            let next = self.links.next_attempt().filter(|_| self.table.tracking);
            let mut applied = None;
            tokio::select! {
                Ok(()) = table.changed() => {
                    let current = table.borrow_and_update().clone();
                    self.adopt_table(current);
                }
                Some((request, done)) = requests.recv() => {
                    self.handle(request);
                    applied = Some(done);
                }
                Some(Ok(outcome)) = self.jobs.join_next() => self.conclude(outcome),
                Ok(()) = heard.changed() => {
                    heard.borrow_and_update();
                    self.hear();
                }
                Ok(()) = network.changed() => {
                    network.borrow_and_update();
                    self.links.wake_all(Instant::now());
                }
                () = sleep_until(next), if next.is_some() => {}
                else => return,
            }
            self.settle();
            if let Some(done) = applied {
                let _ = done.send(());
            }
        }
    }

    fn adopt_table(&mut self, table: DeviceTable) {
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
        self.trusted.retain(|serial| table.is_online(serial));
        for device in table.devices.iter().filter(|device| device.state == "device") {
            if !self.identities.contains_key(&device.serial) {
                self.identities.insert(device.serial.clone(), None);
                self.jobs.spawn(identify(device.serial.clone()));
            }
        }
        self.table = table;
    }

    fn conclude(&mut self, outcome: Outcome) {
        match outcome {
            Outcome::Identified { serial, identity } => {
                if let Some(slot) = self.identities.get_mut(&serial) {
                    *slot = Some(identity.clone());
                    self.learn(&serial, &identity);
                }
            }
            Outcome::Attempted { id, result: Ok(serial) } => {
                let name = self.known.get(&id).map_or(id.clone(), |device| device.name.clone());
                emit_log(&self.app, "info", format!("{name} reconectado por Wi-Fi ({serial})."));
                self.links.attached(&id, Instant::now());
            }
            Outcome::Attempted { id, result: Err(failure) } => {
                self.links.failed(&id, failure, Instant::now());
            }
        }
    }

    fn handle(&mut self, request: Request) {
        match request {
            Request::Trust { serial } => {
                self.trusted.insert(serial.clone());
                if let Some(Some(identity)) = self.identities.get(&serial).cloned() {
                    self.learn(&serial, &identity);
                }
            }
            Request::Pause { serial } => {
                if let Some(Some(identity)) = self.identities.get(&serial).cloned() {
                    if self.known.get(&identity.id).is_some() {
                        self.remember(&identity.id, |device| device.auto_connect = false);
                    }
                }
            }
            Request::Connect { id } => {
                if self.known.get(&id).is_some() {
                    self.remember(&id, |device| device.auto_connect = true);
                    self.links.wake(&id, Instant::now());
                }
            }
            Request::Forget { id } => {
                if let Err(e) = self.known.forget(&id) {
                    emit_log(&self.app, "error", format!("Nao foi possivel esquecer o aparelho: {e}"));
                }
            }
            Request::RetryAll => self.links.wake_all(Instant::now()),
        }
    }

    fn hear(&mut self) {
        let now = Instant::now();
        for service in mdns_wifi::heard_connect_services() {
            let announced = self.known.iter().find(|device| device.announces_as(&service.instance));
            if let Some(device) = announced {
                self.links.heard(&device.id, now);
            }
        }
    }

    fn learn(&mut self, serial: &str, identity: &Identity) {
        if adb_client::transport_of(serial) != "Wi-Fi" {
            self.touch(identity);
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
    }

    fn touch(&mut self, identity: &Identity) {
        if self.known.get(&identity.id).is_some() {
            self.remember(&identity.id, |device| device.last_seen = Local::now().timestamp());
        }
    }

    fn remember(&mut self, id: &str, change: impl FnOnce(&mut KnownDevice)) {
        if let Err(e) = self.known.update(id, change) {
            emit_log(&self.app, "error", format!("Nao foi possivel salvar o aparelho conhecido: {e}"));
        }
    }

    fn settle(&mut self) {
        let roster = Roster {
            tracking: self.table.tracking,
            devices: self
                .table
                .devices
                .iter()
                .map(|device| Device {
                    identity: self
                        .identities
                        .get(&device.serial)
                        .and_then(Option::as_ref)
                        .map(|identity| identity.id.clone()),
                    ..device.clone()
                })
                .collect(),
        };
        let now = Instant::now();
        self.links.reconcile(self.known.iter(), |id| !roster.online_serials(id).is_empty(), now);
        if self.table.tracking {
            for id in self.links.take_due(now) {
                if let Some(device) = self.known.get(&id) {
                    self.jobs.spawn(attempt(device.clone(), self.table.clone()));
                }
            }
        }
        self.publish(roster);
    }

    fn publish(&self, roster: Roster) {
        let known: Vec<KnownDeviceView> = self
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
        if replace(roster_sender(), roster) {
            let _ = self.app.emit("devices-changed", &roster_sender().borrow().devices);
        }
        if replace(known_sender(), known) {
            let _ = self.app.emit("known-devices-changed", &*known_sender().borrow());
        }
    }
}

fn replace<T: PartialEq>(sender: &watch::Sender<T>, next: T) -> bool {
    sender.send_if_modified(|current| {
        let changed = *current != next;
        if changed {
            *current = next;
        }
        changed
    })
}

async fn sleep_until(at: Option<Instant>) {
    if let Some(at) = at {
        tokio::time::sleep_until(at.into()).await;
    }
}

async fn identify(serial: String) -> Outcome {
    for _ in 0..IDENTITY_ATTEMPTS {
        if let Ok(raw) = adb_client::exec_shell_async(&serial, IDENTITY_PROBE, IDENTITY_TIMEOUT_MS).await {
            let identity = parse_identity(&serial, &raw);
            return Outcome::Identified { serial, identity };
        }
    }
    let identity = parse_identity(&serial, "");
    Outcome::Identified { serial, identity }
}

fn parse_identity(serial: &str, raw: &str) -> Identity {
    let field = |name: &str| {
        raw.lines()
            .find_map(|line| line.trim().strip_prefix(name)?.strip_prefix('='))
            .map(str::trim)
            .filter(|value| !value.is_empty())
    };
    let shared_by_every_emulator = |id: &&str| {
        !id.eq_ignore_ascii_case("unknown") && !id.to_ascii_uppercase().starts_with("EMULATOR")
    };
    let id = field("id")
        .filter(shared_by_every_emulator)
        .filter(|_| field("qemu").is_none() && !serial.starts_with("emulator-"));
    Identity {
        id: id.unwrap_or(serial).to_owned(),
        name: field("market").or_else(|| field("model")).unwrap_or(serial).to_owned(),
    }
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

async fn attempt(device: KnownDevice, table: DeviceTable) -> Outcome {
    let id = device.id.clone();
    let result = tokio::task::spawn_blocking(move || reach(&device, &table))
        .await
        .unwrap_or_else(|e| Err(LinkFailure::Unreachable(e.to_string())));
    Outcome::Attempted { id, result }
}

fn announced_addresses(device: &KnownDevice, services: Vec<mdns_wifi::DiscoveredMdns>) -> Vec<String> {
    services
        .into_iter()
        .filter(|service| device.announces_as(&service.instance))
        .map(|service| service.address)
        .collect()
}

fn reach(device: &KnownDevice, table: &DeviceTable) -> Result<String, LinkFailure> {
    let mut addresses = announced_addresses(device, mdns_wifi::heard_connect_services());
    if addresses.is_empty() {
        addresses = announced_addresses(device, mdns_wifi::discover_connect_services());
    }
    addresses.extend(device.address.clone());

    let mut tried = HashSet::new();
    let mut failure = LinkFailure::Unreachable("o aparelho nao respondeu na rede".to_owned());
    for address in addresses.into_iter().filter(|address| tried.insert(address.clone())) {
        let Ok(target) = address.parse::<SocketAddrV4>() else { continue };
        if !mdns_wifi::answers(target, ANSWER_BUDGET) {
            continue;
        }
        let taken = table.devices.iter().filter(|known| {
            known.serial == address || wifi_relay::target_of(&known.serial) == Some(target)
        });
        let mut busy = false;
        for transport in taken {
            if transport.state == "device" {
                busy = true;
            } else {
                let _ = detach(&transport.serial);
            }
        }
        if busy {
            continue;
        }
        let serial = match attach(&address) {
            Ok(attached) => attached.serial,
            Err(message) => {
                failure = LinkFailure::Refused(message);
                continue;
            }
        };
        let raw = adb_client::exec_shell(&serial, IDENTITY_PROBE, IDENTITY_TIMEOUT_MS).unwrap_or_default();
        if parse_identity(&serial, &raw).id == device.id {
            return Ok(serial);
        }
        let _ = detach(&serial);
        failure = LinkFailure::Unreachable(format!("outro aparelho responde em {address}"));
    }
    Err(failure)
}

pub(crate) struct Attached {
    pub serial: String,
    message: String,
}

pub(crate) fn attach(address: &str) -> Result<Attached, String> {
    let target = address.parse::<SocketAddrV4>().ok().filter(|target| !target.ip().is_loopback());
    let relay = target
        .filter(|target| mdns_wifi::needs_lan_bypass(*target).is_some())
        .and_then(|target| wifi_relay::ensure(target).ok().map(|relay| (target, relay)));
    let serial = relay.as_ref().map_or_else(|| address.to_owned(), |(_, (local, _))| local.clone());

    let reply = adb_client::host_query(&format!("host:connect:{serial}"), CONNECT_BUDGET);
    let connected = reply.as_ref().is_ok_and(|reply| is_connected(reply));
    if connected {
        if let Some(target) = target {
            for stale in wifi_relay::retire_other_ports(*target.ip(), target) {
                let _ = detach(&stale);
            }
        }
        let message = if serial == address {
            reply.unwrap_or_default()
        } else {
            format!("connected to {address} (via {serial})")
        };
        return Ok(Attached { serial, message });
    }
    if let Some((target, (_, report))) = relay {
        let dial = report.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
        if dial.attempted && !dial.connected {
            return Err(mdns_wifi::format_dial_error(address, *target.ip(), &dial, false));
        }
    }
    Err(match reply {
        Ok(reply) | Err(reply) if !reply.trim().is_empty() => reply.replace(&serial, address),
        _ => format!("Falha ao conectar em {address}."),
    })
}

fn is_connected(reply: &str) -> bool {
    let reply = reply.to_ascii_lowercase();
    reply.starts_with("connected to") || reply.starts_with("already connected")
}

fn detach(serial: &str) -> Result<String, String> {
    wifi_relay::stop(serial);
    match adb_client::host_query(&format!("host:disconnect:{serial}"), DISCONNECT_BUDGET) {
        Err(e) if e.to_ascii_lowercase().contains("no such device") => Ok(format!("disconnected {serial}")),
        reply => reply,
    }
}

pub(crate) async fn off_the_runtime<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|e| e.to_string())?
}

pub(crate) async fn identity_of(serial: &str) -> String {
    let mut roster = watch_roster();
    let resolved = async {
        roster.wait_for(|roster| roster.identity_of(serial).is_some()).await.ok()?.identity_of(serial)
    };
    tokio::time::timeout(Duration::from_millis(IDENTITY_TIMEOUT_MS), resolved)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| serial.to_owned())
}

pub(crate) async fn trust(serial: &str) {
    ask(Request::Trust { serial: serial.to_owned() }).await;
}

pub(crate) async fn retry_all() {
    ask(Request::RetryAll).await;
}

pub(crate) async fn disconnect(serial: &str) -> Result<String, String> {
    ask(Request::Pause { serial: serial.to_owned() }).await;
    let serial = serial.to_owned();
    off_the_runtime(move || detach(&serial)).await
}

#[tauri::command]
pub(crate) async fn wifi_connect(address: String) -> Result<String, String> {
    let address = address.trim().to_owned();
    if address.is_empty() {
        return Err("Informe o endereco ip:porta para conectar.".to_owned());
    }
    let attached = off_the_runtime(move || attach(&address)).await?;
    trust(&attached.serial).await;
    Ok(attached.message)
}

#[tauri::command]
pub(crate) fn known_devices() -> Vec<KnownDeviceView> {
    known_sender().borrow().clone()
}

#[tauri::command]
pub(crate) async fn connect_known_device(id: String) {
    ask(Request::Connect { id }).await;
}

pub(crate) fn wireless_serials(id: &str) -> Vec<String> {
    let mut serials = roster().online_serials(id);
    serials.retain(|serial| adb_client::transport_of(serial) == "Wi-Fi");
    serials
}

pub(crate) fn has_other_route(serial: &str) -> bool {
    let roster = roster();
    roster
        .identity_of(serial)
        .is_some_and(|identity| roster.online_serials(&identity).iter().any(|other| other != serial))
}

pub(crate) async fn forget(id: &str) -> Result<(), String> {
    let wireless = wireless_serials(id);
    ask(Request::Forget { id: id.to_owned() }).await;
    for serial in wireless {
        disconnect(&serial).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(serial: &str, state: &str, identity: Option<&str>) -> Device {
        Device {
            serial: serial.to_owned(),
            state: state.to_owned(),
            model: "Phone".to_owned(),
            transport: adb_client::transport_of(serial).to_owned(),
            identity: identity.map(str::to_owned),
        }
    }

    #[test]
    fn the_same_phone_has_one_identity_on_the_cable_and_on_the_network() {
        let raw = "id=R3CXB0ABCDE\nmarket=\nmodel=SM-S931B\nqemu=\n";
        let cable = parse_identity("R3CXB0ABCDE", raw);
        let network = parse_identity("192.168.0.9:41234", raw);
        assert_eq!(cable, network);
        assert_eq!(cable.id, "R3CXB0ABCDE");
        assert_eq!(cable.name, "SM-S931B");
    }

    #[test]
    fn emulators_and_silent_phones_are_identified_by_their_address() {
        let emulator = "id=EMULATOR36X1X9X0\nmarket=\nmodel=sdk_gphone64\nqemu=1\n";
        assert_eq!(parse_identity("emulator-5554", emulator).id, "emulator-5554");
        assert_eq!(parse_identity("127.0.0.1:5601", emulator).id, "127.0.0.1:5601");
        assert_eq!(parse_identity("192.168.0.9:5555", "id=unknown\nmodel=TV\n").id, "192.168.0.9:5555");
        assert_eq!(parse_identity("192.168.0.9:5555", "").id, "192.168.0.9:5555");
    }

    #[test]
    fn a_session_keeps_its_route_and_falls_back_to_another_one() {
        let roster = Roster {
            tracking: true,
            devices: vec![
                device("192.168.0.9:41234", "device", Some("R3C")),
                device("R3C", "device", Some("R3C")),
                device("OTHER", "device", Some("OTHER")),
            ],
        };
        assert_eq!(roster.route_to("R3C", "192.168.0.9:41234").as_deref(), Some("192.168.0.9:41234"));
        assert_eq!(roster.route_to("R3C", "192.168.0.9:999").as_deref(), Some("R3C"));
        assert_eq!(roster.route_to("GONE", "GONE"), None);
    }

    #[test]
    fn an_offline_or_unidentified_transport_is_not_a_route() {
        let roster = Roster {
            tracking: true,
            devices: vec![device("R3C", "offline", Some("R3C")), device("192.168.0.9:1", "device", None)],
        };
        assert_eq!(roster.route_to("R3C", "R3C"), None);
        assert_eq!(roster.identity_of("192.168.0.9:1"), None);
    }

    #[test]
    fn adb_reports_failures_with_a_successful_reply() {
        assert!(is_connected("connected to 192.168.0.9:41234"));
        assert!(is_connected("already connected to 192.168.0.9:41234"));
        assert!(!is_connected("failed to connect to 192.168.0.9:41234"));
        assert!(!is_connected("failed to authenticate to 192.168.0.9:41234"));
        assert!(!is_connected("cannot connect to 192.168.0.9:41234: connection refused"));
    }

    #[test]
    fn a_loopback_address_is_only_remembered_for_an_emulator() {
        let phone = Identity { id: "R3C".into(), name: "Phone".into() };
        let emulator = Identity { id: "127.0.0.1:5601".into(), name: "sdk".into() };
        assert_eq!(lan_address("127.0.0.1:7629", &phone), None);
        assert_eq!(lan_address("127.0.0.1:5601", &emulator).as_deref(), Some("127.0.0.1:5601"));
        assert_eq!(lan_address("192.168.0.9:41234", &phone).as_deref(), Some("192.168.0.9:41234"));
    }
}
