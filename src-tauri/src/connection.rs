use crate::adb_client;
use crate::known_devices::{KnownDevice, KnownDevices, LinkFailure};
use crate::phones::{
    is_the_saved_phone, network_address, parse_identity, Attempt, Identity, KnownDeviceView, Phones, Request,
    IDENTITY_PROBE,
};
use crate::{emit_log, mdns_wifi, wifi_relay, Device};
use std::collections::HashSet;
use std::net::SocketAddrV4;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinSet;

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

    pub(crate) fn online_serials(&self, identity: &str) -> Vec<String> {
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
    let supervisor = Supervisor { app, phones: Phones::new(KnownDevices::load(store)), jobs: JoinSet::new() };
    tauri::async_runtime::spawn(supervisor.run(requests));
}

enum Outcome {
    Identified { serial: String, answered: Option<Identity> },
    Attempted { id: String, result: Result<String, LinkFailure> },
    Dismissed,
}

struct Supervisor {
    app: AppHandle,
    phones: Phones,
    jobs: JoinSet<Outcome>,
}

impl Supervisor {
    async fn run(mut self, mut requests: mpsc::UnboundedReceiver<(Request, oneshot::Sender<()>)>) {
        let mut table = adb_client::watch_devices();
        let mut heard = mdns_wifi::watch_announcements();
        let mut network = mdns_wifi::watch_network();
        table.mark_changed();
        loop {
            let next = self.phones.next_attempt();
            let mut applied = None;
            tokio::select! {
                Ok(()) = table.changed() => {
                    let current = table.borrow_and_update().clone();
                    for serial in self.phones.adopt_table(current) {
                        self.jobs.spawn(identify(serial));
                    }
                }
                Some((request, done)) = requests.recv() => {
                    self.phones.handle(request, Instant::now());
                    applied = Some(done);
                }
                Some(Ok(outcome)) = self.jobs.join_next() => match outcome {
                    Outcome::Identified { serial, answered } => self.phones.identified(&serial, answered),
                    Outcome::Attempted { id, result } => self.phones.attempted(&id, result, Instant::now()),
                    Outcome::Dismissed => {}
                },
                Ok(()) = heard.changed() => {
                    heard.borrow_and_update();
                    self.phones.heard(&mdns_wifi::heard_connect_services(), Instant::now());
                }
                Ok(()) = network.changed() => {
                    network.borrow_and_update();
                    self.phones.network_changed(Instant::now());
                }
                () = sleep_until(next), if next.is_some() => {}
                else => return,
            }
            self.advance();
            if let Some(done) = applied {
                let _ = done.send(());
            }
        }
    }

    fn advance(&mut self) {
        let step = self.phones.settle(Instant::now());
        for (level, message) in step.notes {
            emit_log(&self.app, level, message);
        }
        for request in step.attempts {
            self.jobs.spawn(attempt(request));
        }
        for serial in step.unwanted {
            self.jobs.spawn(dismiss(serial));
        }
        if replace(roster_sender(), step.roster) {
            let _ = self.app.emit("devices-changed", &roster_sender().borrow().devices);
        }
        if replace(known_sender(), step.known) {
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
    let address = network_address(&serial);
    for _ in 0..IDENTITY_ATTEMPTS {
        let reply = adb_client::exec_shell_async(&serial, IDENTITY_PROBE, IDENTITY_TIMEOUT_MS).await;
        if let Some(identity) = reply.ok().and_then(|raw| parse_identity(&address, &raw)) {
            return Outcome::Identified { serial, answered: Some(identity) };
        }
    }
    Outcome::Identified { serial, answered: None }
}

async fn attempt(request: Attempt) -> Outcome {
    let id = request.phone.id.clone();
    let result = tokio::task::spawn_blocking(move || reach(&request))
        .await
        .unwrap_or_else(|e| Err(LinkFailure::Unreachable(e.to_string())));
    Outcome::Attempted { id, result }
}

async fn dismiss(serial: String) -> Outcome {
    let _ = tokio::task::spawn_blocking(move || detach(&serial)).await;
    Outcome::Dismissed
}

fn announced_addresses(device: &KnownDevice, services: Vec<mdns_wifi::DiscoveredMdns>) -> Vec<String> {
    services
        .into_iter()
        .filter(|service| device.announces_as(&service.instance))
        .map(|service| service.address)
        .collect()
}

fn reach(request: &Attempt) -> Result<String, LinkFailure> {
    let device = &request.phone;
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
        let taken = request.table.devices.iter().filter(|known| {
            known.serial == address || wifi_relay::target_of(&known.serial) == Some(target)
        });
        let mut busy = false;
        for transport in taken {
            if transport.state == "device" && !request.silent.contains(&transport.serial) {
                busy = true;
            } else {
                let _ = release(&transport.serial);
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
        let answered = parse_identity(&address, &raw);
        if answered.as_ref().is_some_and(|answered| is_the_saved_phone(device, &address, answered)) {
            return Ok(serial);
        }
        let belongs_to_another = answered.as_ref().is_some_and(|other| request.saved.contains(&other.id));
        if !belongs_to_another {
            let _ = detach(&serial);
        }
        failure = LinkFailure::Unreachable(match answered {
            Some(_) => format!("outro aparelho responde em {address}"),
            None => format!("o aparelho conectou em {address} e parou de responder"),
        });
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
            let _ = detach(&serial);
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

fn detach(address: &str) -> Result<String, String> {
    let serial = wifi_relay::serial_for(address).unwrap_or_else(|| address.to_owned());
    wifi_relay::stop(&serial);
    release(&serial)
}

fn release(serial: &str) -> Result<String, String> {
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
            owner: None,
        }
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
}
