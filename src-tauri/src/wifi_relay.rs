use crate::mdns_wifi::{connect_tcp_bound, find_matching_lan_iface, RelayDialState};
use socket2::{SockRef, TcpKeepalive};
use std::collections::HashMap;
use std::io;
use std::net::{Ipv4Addr, SocketAddrV4, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;
use tokio::task::JoinSet;

const DIAL_BUDGET: Duration = Duration::from_secs(5);
const PROBE_IDLE: Duration = Duration::from_secs(2);
const PROBE_INTERVAL: Duration = Duration::from_secs(1);
const PROBES_BEFORE_DEAD: u32 = 5;
const COPY_BUFFER: usize = 64 * 1024;

pub(crate) type DialReport = Arc<Mutex<RelayDialState>>;

struct Relay {
    local_addr: String,
    report: DialReport,
    task: tauri::async_runtime::JoinHandle<()>,
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn relays() -> MutexGuard<'static, HashMap<SocketAddrV4, Relay>> {
    static RELAYS: OnceLock<Mutex<HashMap<SocketAddrV4, Relay>>> = OnceLock::new();
    RELAYS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn write_report(report: &DialReport, state: RelayDialState) {
    *report.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = state;
}

pub(crate) fn notice_dead_peer(stream: &TcpStream) -> io::Result<()> {
    SockRef::from(stream).set_tcp_keepalive(
        &TcpKeepalive::new()
            .with_time(PROBE_IDLE)
            .with_interval(PROBE_INTERVAL)
            .with_retries(PROBES_BEFORE_DEAD),
    )
}

pub(crate) fn ensure(target: SocketAddrV4) -> io::Result<(String, DialReport)> {
    let mut relays = relays();
    if let Some(relay) = relays.get(&target) {
        write_report(&relay.report, RelayDialState::default());
        return Ok((relay.local_addr.clone(), Arc::clone(&relay.report)));
    }
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let local_addr = listener.local_addr()?.to_string();
    let report = DialReport::default();
    let task = tauri::async_runtime::spawn(accept_connections(listener, target, Arc::clone(&report)));
    relays.insert(target, Relay { local_addr: local_addr.clone(), report: Arc::clone(&report), task });
    Ok((local_addr, report))
}

pub(crate) fn target_of(local_addr: &str) -> Option<SocketAddrV4> {
    relays()
        .iter()
        .find(|(_, relay)| relay.local_addr == local_addr)
        .map(|(target, _)| *target)
}

pub(crate) fn serial_for(target: &str) -> Option<String> {
    let target = target.trim().parse::<SocketAddrV4>().ok()?;
    relays().get(&target).map(|relay| relay.local_addr.clone())
}

pub(crate) fn stop(address: &str) -> bool {
    let address = address.trim();
    let mut relays = relays();
    let before = relays.len();
    relays.retain(|target, relay| relay.local_addr != address && target.to_string() != address);
    relays.len() != before
}

pub(crate) fn retire_other_ports(ip: Ipv4Addr, keep: SocketAddrV4) -> Vec<String> {
    let mut relays = relays();
    let stale: Vec<SocketAddrV4> =
        relays.keys().filter(|target| *target.ip() == ip && **target != keep).copied().collect();
    stale
        .iter()
        .filter_map(|target| relays.remove(target))
        .map(|relay| relay.local_addr.clone())
        .collect()
}

async fn accept_connections(listener: TcpListener, target: SocketAddrV4, report: DialReport) {
    let Ok(listener) = tokio::net::TcpListener::from_std(listener) else { return };
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                if let Ok((local, _)) = accepted {
                    connections.spawn(relay_connection(local, target, Arc::clone(&report)));
                }
            }
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
        }
    }
}

async fn relay_connection(
    mut local: tokio::net::TcpStream,
    target: SocketAddrV4,
    report: DialReport,
) {
    let iface = find_matching_lan_iface(*target.ip());
    let mut state = RelayDialState {
        attempted: true,
        used_lan_ip: iface.map(|iface| iface.ip),
        ..RelayDialState::default()
    };
    let dialed = tokio::task::spawn_blocking(move || {
        let stream = connect_tcp_bound(target, iface, DIAL_BUDGET)?;
        notice_dead_peer(&stream)?;
        stream.set_nonblocking(true)?;
        Ok::<TcpStream, io::Error>(stream)
    })
    .await
    .unwrap_or_else(|e| Err(io::Error::other(e)))
    .and_then(tokio::net::TcpStream::from_std);

    let mut remote = match dialed {
        Ok(remote) => remote,
        Err(e) => {
            state.error_kind = Some(e.kind());
            state.error_message = Some(e.to_string());
            write_report(&report, state);
            return;
        }
    };
    state.connected = true;
    write_report(&report, state);
    let _ = local.set_nodelay(true);
    let _ =
        tokio::io::copy_bidirectional_with_sizes(&mut local, &mut remote, COPY_BUFFER, COPY_BUFFER).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{ErrorKind, Read, Write};
    use std::net::SocketAddr;
    use std::time::Instant;

    fn local_target(listener: &TcpListener) -> SocketAddrV4 {
        match listener.local_addr().unwrap() {
            SocketAddr::V4(addr) => addr,
            SocketAddr::V6(_) => unreachable!("loopback IPv4 only"),
        }
    }

    #[test]
    fn bytes_cross_the_relay_and_a_closed_phone_reaches_adb() {
        let phone = TcpListener::bind("127.0.0.1:0").unwrap();
        let target = local_target(&phone);
        let (local_addr, report) = ensure(target).unwrap();
        assert_eq!(target_of(&local_addr), Some(target));
        assert_eq!(serial_for(&target.to_string()), Some(local_addr.clone()));

        let mut adb = TcpStream::connect(&local_addr).unwrap();
        adb.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let (mut device, _) = phone.accept().unwrap();
        adb.write_all(b"CNXN").unwrap();
        let mut seen = [0u8; 4];
        device.read_exact(&mut seen).unwrap();
        assert_eq!(&seen, b"CNXN");
        assert!(report.lock().unwrap().connected);

        drop(device);
        assert_eq!(adb.read(&mut seen).unwrap(), 0);
        assert!(stop(&local_addr));
        assert!(target_of(&local_addr).is_none());
    }

    #[test]
    fn a_refused_phone_is_reported_and_adb_is_not_left_hanging() {
        let closed = local_target(&TcpListener::bind("127.0.0.1:0").unwrap());
        let (local_addr, report) = ensure(closed).unwrap();
        let mut adb = TcpStream::connect(&local_addr).unwrap();
        adb.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
        let _ = adb.read(&mut [0u8; 1]);
        let state = report.lock().unwrap().clone();
        assert!(state.attempted && !state.connected);
        assert!(matches!(state.error_kind, Some(ErrorKind::ConnectionRefused | ErrorKind::TimedOut)));
        assert!(stop(&local_addr));
    }

    #[test]
    fn stopping_a_relay_ends_the_connections_it_carried() {
        let phone = TcpListener::bind("127.0.0.1:0").unwrap();
        let (local_addr, _) = ensure(local_target(&phone)).unwrap();
        let mut adb = TcpStream::connect(&local_addr).unwrap();
        adb.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let (_device, _) = phone.accept().unwrap();
        let started = Instant::now();
        assert!(stop(&local_addr));
        let ended = adb.read(&mut [0u8; 1]);
        assert!(matches!(ended, Ok(0)) || ended.is_err());
        assert!(started.elapsed() < Duration::from_secs(4), "took {:?}", started.elapsed());
    }

    #[test]
    fn a_new_wireless_debugging_port_retires_the_previous_relay() {
        let ip = Ipv4Addr::new(198, 51, 100, 77);
        let (before, after) = (SocketAddrV4::new(ip, 41111), SocketAddrV4::new(ip, 42222));
        let (old_local, _) = ensure(before).unwrap();
        let (new_local, _) = ensure(after).unwrap();
        assert_ne!(old_local, new_local);
        assert_eq!(retire_other_ports(ip, after), vec![old_local.clone()]);
        assert!(!stop(&old_local));
        assert!(stop("198.51.100.77:42222"));
        assert!(!stop(&new_local));
    }
}
