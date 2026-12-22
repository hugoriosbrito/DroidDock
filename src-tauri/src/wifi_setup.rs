use crate::connection::{self, attach, off_the_runtime};
use crate::mdns_wifi::{self, DiscoveredMdns};
use crate::adb_client;
use serde::Serialize;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::OnceLock;
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use tokio::io::AsyncReadExt;
use tokio::sync::watch;
use tokio::time::Instant;

const PAIRING_SERVICE: &str = "_adb-tls-pairing._tcp";
const CONNECT_SERVICE: &str = "_adb-tls-connect._tcp";
const QR_INSTANCE_PREFIX: &str = "studio-";
const TCPIP_PORT: u16 = 5555;
const PAIR_BUDGET: Duration = Duration::from_secs(25);
const CODE_DISCOVERY: Duration = Duration::from_secs(12);
const ATTACH_WINDOW: Duration = Duration::from_secs(15);
const QUERY_INTERVAL: Duration = Duration::from_secs(1);
const TCPIP_WINDOW: Duration = Duration::from_secs(12);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Pairing {
    address: String,
    serial: Option<String>,
    candidates: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PairingStep<'a> {
    step: &'a str,
    address: &'a str,
}

#[derive(Debug, PartialEq)]
struct MdnsService {
    instance: String,
    service: String,
    address: String,
}

fn parse_mdns_services(output: &str) -> Vec<MdnsService> {
    output
        .lines()
        .filter_map(|line| {
            let mut fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() < 3 {
                return None;
            }
            let address = fields.pop()?.to_owned();
            let service = fields.pop()?.trim_end_matches('.').to_owned();
            if !service.starts_with('_') || !address.contains(':') {
                return None;
            }
            Some(MdnsService { instance: fields.join(" "), service, address })
        })
        .collect()
}

fn services_heard_by_adb() -> Vec<MdnsService> {
    let mut services = adb_client::host_query("host:mdns:services", Duration::from_secs(3))
        .map(|raw| parse_mdns_services(&raw))
        .unwrap_or_default();
    services.sort_by_key(|service| service.address.starts_with('['));
    services
}

fn turns() -> &'static watch::Sender<u64> {
    static TURNS: OnceLock<watch::Sender<u64>> = OnceLock::new();
    TURNS.get_or_init(|| watch::channel(0).0)
}

async fn unless_replaced<T>(
    work: impl std::future::Future<Output = Result<T, String>>,
) -> Result<Option<T>, String> {
    turns().send_modify(|turn| *turn += 1);
    let mut replaced = turns().subscribe();
    tokio::select! {
        _ = replaced.changed() => Ok(None),
        result = work => result.map(Some),
    }
}

#[tauri::command]
pub(crate) fn cancel_wifi_pairing() {
    turns().send_modify(|turn| *turn += 1);
}

#[tauri::command]
pub(crate) async fn wifi_pair_by_qr(
    app: AppHandle,
    instance: String,
    password: String,
) -> Result<Option<Pairing>, String> {
    unless_replaced(async move {
        let address = wait_for_pairing_server(|heard| heard.eq_ignore_ascii_case(&instance), None).await?;
        pair_and_attach(&app, address, password).await
    })
    .await
}

#[tauri::command]
pub(crate) async fn wifi_pair(
    app: AppHandle,
    address: Option<String>,
    code: String,
) -> Result<Option<Pairing>, String> {
    let code = code.trim().to_owned();
    if code.is_empty() {
        return Err("Informe o codigo de pareamento que aparece no celular.".to_owned());
    }
    let address = address.map(|address| address.trim().to_owned()).filter(|address| !address.is_empty());
    unless_replaced(async move {
        let address = match address {
            Some(address) => address,
            None => {
                let shows_a_code = |heard: &str| !heard.starts_with(QR_INSTANCE_PREFIX);
                wait_for_pairing_server(shows_a_code, Some(CODE_DISCOVERY)).await?
            }
        };
        pair_and_attach(&app, address, code).await
    })
    .await
}

async fn wait_for_pairing_server(
    matches: impl Fn(&str) -> bool,
    budget: Option<Duration>,
) -> Result<String, String> {
    let deadline = budget.map(|budget| Instant::now() + budget);
    let mut heard = mdns_wifi::watch_announcements();
    loop {
        heard.borrow_and_update();
        let (own, adb) = off_the_runtime(|| {
            Ok((mdns_wifi::discover_pairing_services(), services_heard_by_adb()))
        })
        .await?;
        let found = own
            .into_iter()
            .map(|service| (service.instance, service.address))
            .chain(
                adb.into_iter()
                    .filter(|service| service.service == PAIRING_SERVICE)
                    .map(|service| (service.instance, service.address)),
            )
            .find(|(instance, _)| matches(instance));
        if let Some((_, address)) = found {
            return Ok(address);
        }
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            return Err("O celular nao apareceu na rede. Deixe a tela do codigo aberta ou informe o endereco que ela mostra.".to_owned());
        }
        next_chance(&mut heard).await;
    }
}

async fn next_chance(heard: &mut watch::Receiver<u64>) {
    let _ = tokio::time::timeout(QUERY_INTERVAL, heard.changed()).await;
}

async fn pair_and_attach(app: &AppHandle, address: String, code: String) -> Result<Pairing, String> {
    let _ = app.emit("wifi-pairing", PairingStep { step: "pairing", address: &address });
    let target = address.clone();
    let reply = off_the_runtime(move || pair(&target, &code)).await?;
    let _ = app.emit("wifi-pairing", PairingStep { step: "connecting", address: &address });
    connection::retry_all().await;

    let guid = paired_guid(&reply);
    let host = host_of(&address);
    let deadline = Instant::now() + ATTACH_WINDOW;
    let mut heard = mdns_wifi::watch_announcements();
    let is_this_phone = |service: &DiscoveredMdns| {
        guid.as_deref().is_some_and(|guid| service.instance.eq_ignore_ascii_case(guid))
            || (host.is_some() && host_of(&service.address) == host)
    };
    let mut candidates = Vec::new();
    while Instant::now() < deadline {
        heard.borrow_and_update();
        if let Some(serial) = already_attached(guid.as_deref(), &address) {
            connection::trust(&serial).await;
            return Ok(Pairing { address, serial: Some(serial), candidates: Vec::new() });
        }
        let mut services = off_the_runtime(|| Ok(mdns_wifi::discover_connect_services())).await?;
        services.sort_by_key(|service| service.service != CONNECT_SERVICE);
        candidates = services.iter().map(|service| service.address.clone()).collect();
        if let Some(service) = services.into_iter().find(&is_this_phone) {
            let target = service.address.clone();
            if let Ok(attached) = off_the_runtime(move || attach(&target)).await {
                connection::trust(&attached.serial).await;
                return Ok(Pairing { address: service.address, serial: Some(attached.serial), candidates: Vec::new() });
            }
        }
        next_chance(&mut heard).await;
    }
    Ok(Pairing { address, serial: None, candidates })
}

fn already_attached(guid: Option<&str>, address: &str) -> Option<String> {
    let host = host_of(address)?;
    connection::roster()
        .devices
        .into_iter()
        .filter(|device| device.state == "device")
        .map(|device| device.serial)
        .find(|serial| {
            guid.is_some_and(|guid| serial.starts_with(&format!("{guid}._adb"))) || host_of(serial) == Some(host)
        })
}

fn host_of(address: &str) -> Option<Ipv4Addr> {
    address
        .parse::<SocketAddrV4>()
        .ok()
        .map(|address| *address.ip())
        .filter(|ip| !ip.is_loopback())
}

fn paired_guid(reply: &str) -> Option<String> {
    let (_, rest) = reply.split_once("guid=")?;
    let guid = rest.split([']', ' ', '\n']).next()?.trim();
    (!guid.is_empty()).then(|| guid.to_owned())
}

fn pair(address: &str, code: &str) -> Result<String, String> {
    let target = address.parse::<SocketAddrV4>().ok().filter(|target| !target.ip().is_loopback());
    let relay = target.and_then(|target| {
        mdns_wifi::PairTcpRelay::start(target).ok().map(|relay| (target, relay))
    });
    let dialed = relay.as_ref().map_or_else(|| address.to_owned(), |(_, relay)| relay.local_addr().to_owned());
    let reply = adb_client::host_query(&format!("host:pair:{code}:{dialed}"), PAIR_BUDGET);
    let report = relay.map(|(target, relay)| (target, relay.finish()));

    let detail = match reply {
        Ok(reply) if reply.to_ascii_lowercase().contains("successfully paired") => {
            return Ok(reply.replace(&dialed, address));
        }
        Ok(reply) | Err(reply) => reply,
    };
    match report {
        Some((target, dial)) if dial.attempted && !dial.connected => {
            Err(mdns_wifi::format_dial_error(address, *target.ip(), &dial, true))
        }
        Some((_, dial)) if dial.connected && detail.to_ascii_lowercase().contains("protocol fault") => {
            Err(format!("O celular encerrou o pareamento em {address}. Gere um codigo novo e tente de novo."))
        }
        _ if detail.trim().is_empty() => Err(format!("Falha ao parear com {address}.")),
        _ => Err(detail.replace(&dialed, address)),
    }
}

#[tauri::command]
pub(crate) async fn connect_wifi(serial: String, address: Option<String>) -> Result<String, String> {
    let typed = address.map(|address| address.trim().to_owned()).filter(|address| !address.is_empty());
    let address = match typed {
        Some(address) => address,
        None => {
            let raw = adb_client::exec_shell_async(&serial, "ip -o -4 addr show scope global", 4000).await?;
            let ip = phone_lan_ip(&raw, |ip| mdns_wifi::find_matching_lan_iface(ip).is_some())
                .ok_or("O celular nao esta em uma rede Wi-Fi. Ative o Wi-Fi nele e tente de novo.")?;
            format!("{ip}:{TCPIP_PORT}")
        }
    };
    let target: SocketAddrV4 =
        address.parse().map_err(|_| format!("O endereco {address} precisa estar no formato ip:porta."))?;

    let mut reply = Vec::new();
    let mut stream = adb_client::open_device_stream(&serial, &format!("tcpip:{}", target.port())).await?;
    let _ = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut reply)).await;

    let deadline = Instant::now() + TCPIP_WINDOW;
    while !off_the_runtime(move || Ok(mdns_wifi::answers(target, QUERY_INTERVAL))).await? {
        if Instant::now() >= deadline {
            return Err(format!("O celular nao respondeu em {address}. Confira se ele e o PC estao na mesma rede."));
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    connection::wifi_connect(address).await
}

fn phone_lan_ip(raw: &str, on_our_network: impl Fn(Ipv4Addr) -> bool) -> Option<Ipv4Addr> {
    let addresses: Vec<(&str, Ipv4Addr)> = raw
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace().skip(1);
            let name = fields.next()?;
            let address = fields.skip_while(|field| *field != "inet").nth(1)?;
            Some((name, address.split('/').next()?.parse().ok()?))
        })
        .collect();
    addresses
        .iter()
        .find(|(_, ip)| on_our_network(*ip))
        .or_else(|| addresses.iter().find(|(name, _)| name.starts_with("wlan")))
        .map(|(_, ip)| *ip)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_services_adb_heard() {
        let raw = "List of discovered mdns services\n\
                   studio-abc\t_adb-tls-pairing._tcp\t192.168.0.9:37123\n\
                   adb-R3C-x1 (2)\t_adb-tls-connect._tcp.\t192.168.0.9:41234\n\
                   * daemon not running\n";
        let services = parse_mdns_services(raw);
        assert_eq!(services.len(), 2);
        assert_eq!(services[0].instance, "studio-abc");
        assert_eq!(services[1].instance, "adb-R3C-x1 (2)");
        assert_eq!(services[1].service, CONNECT_SERVICE);
        assert_eq!(services[1].address, "192.168.0.9:41234");
    }

    #[test]
    fn the_phone_that_was_paired_is_named_in_the_reply() {
        let reply = "Successfully paired to 192.168.0.9:37123 [guid=adb-R3C-Yk3v9Q]";
        assert_eq!(paired_guid(reply).as_deref(), Some("adb-R3C-Yk3v9Q"));
        assert_eq!(paired_guid("Failed: Wrong password or connection was dropped."), None);
    }

    #[test]
    fn the_address_of_the_phone_is_the_one_on_our_network() {
        let raw = "12: rmnet0    inet 100.70.1.2/30 scope global rmnet0\\       valid_lft forever\n\
                   31: wlan0    inet 192.168.0.9/24 brd 192.168.0.255 scope global wlan0\\       valid_lft forever\n\
                   40: tun0    inet 10.8.0.2/24 scope global tun0\\       valid_lft forever\n";
        let wlan = Ipv4Addr::new(192, 168, 0, 9);
        assert_eq!(phone_lan_ip(raw, |ip| ip == wlan), Some(wlan));
        assert_eq!(phone_lan_ip(raw, |_| false), Some(wlan));
        assert_eq!(phone_lan_ip("", |_| true), None);
    }

    #[tokio::test]
    async fn a_new_code_replaces_the_attempt_that_was_waiting() {
        let first = tokio::spawn(unless_replaced(std::future::pending::<Result<(), String>>()));
        while turns().receiver_count() == 0 {
            tokio::task::yield_now().await;
        }
        let second = unless_replaced(async { Ok("paired") }).await;
        assert_eq!(second, Ok(Some("paired")));
        assert_eq!(first.await.unwrap(), Ok(None));
    }
}
