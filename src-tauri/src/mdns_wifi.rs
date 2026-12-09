//! Native multi-interface mDNS (RFC 6762) discovery for Android 11+ wireless
//! debugging (`_adb-tls-pairing._tcp.local` and `_adb-tls-connect._tcp.local`).
//!
//! Why this exists alongside `adb mdns services`:
//! On Windows machines with virtual adapters (WSL Hyper-V, Tailscale, VPNs,
//! Docker), `adb.exe`'s Openscreen mDNS stack frequently routes multicast
//! queries through a virtual interface or gets dropped by Windows Firewall on
//! inbound UDP 5353, leaving Android's QR pairing screen spinning indefinitely.
//!
//! This module fixes both causes simultaneously:
//! 1. Sends active RFC 6762 **QU** (`0x8001`, unicast-response) queries from
//!    an ephemeral socket explicitly bound to **every** active local IPv4
//!    interface (prioritizing LAN `192.168.*` / `10.*` / `172.16-31.*`).
//!    Stateful Windows Firewall permits the phone's unicast UDP reply back to
//!    our ephemeral port without needing admin firewall rules.
//! 2. Keeps a lightweight background multicast listener on `0.0.0.0:5353`
//!    (`SO_REUSEADDR`) joined to `224.0.0.251` on **every** local IPv4
//!    interface, catching unsolicited announcements from phones that ignore QU.

use std::collections::HashMap;
use std::io::{self, ErrorKind};
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, SocketAddrV4, TcpListener, TcpStream, UdpSocket};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

const MDNS_GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
const MDNS_PORT: u16 = 5353;
const MDNS_DEST: SocketAddrV4 = SocketAddrV4::new(MDNS_GROUP, MDNS_PORT);

const PAIRING_SERVICE_FQDN: &str = "_adb-tls-pairing._tcp.local";
const CONNECT_SERVICE_FQDN: &str = "_adb-tls-connect._tcp.local";

const QTYPE_A: u16 = 1;
const QTYPE_PTR: u16 = 12;
const QTYPE_SRV: u16 = 33;

const CACHE_TTL: Duration = Duration::from_secs(45);
const IFACE_CACHE_TTL: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LocalIpv4Iface {
    pub ip: Ipv4Addr,
    pub mask: Ipv4Addr,
    pub if_index: u32,
}

impl LocalIpv4Iface {
    pub(crate) fn same_subnet(&self, target: Ipv4Addr) -> bool {
        let mask_u32 = u32::from(self.mask);
        // Ignore host-only (/32) or unspecified (/0) masks (e.g. Tailscale /32).
        if mask_u32 == 0 || mask_u32 == u32::MAX {
            return false;
        }
        (u32::from(self.ip) & mask_u32) == (u32::from(target) & mask_u32)
    }

    pub(crate) fn prefix_len(&self) -> u32 {
        u32::from(self.mask).count_ones()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DiscoveredMdns {
    pub instance: String,
    pub service: String,
    pub address: String,
}

#[derive(Debug, Clone)]
struct CachedEntry {
    record: DiscoveredMdns,
    seen_at: Instant,
}

static DISCOVERY_CACHE: OnceLock<Mutex<HashMap<String, CachedEntry>>> = OnceLock::new();
static LISTENER_STARTED: OnceLock<()> = OnceLock::new();
static IFACE_CACHE: OnceLock<Mutex<(Instant, Vec<LocalIpv4Iface>)>> = OnceLock::new();
static ACTIVE_WIFI_RELAYS: OnceLock<Mutex<HashMap<SocketAddrV4, PersistentRelayHandle>>> = OnceLock::new();

fn cache() -> &'static Mutex<HashMap<String, CachedEntry>> {
    DISCOVERY_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cache_key(service: &str, instance: &str) -> String {
    format!("{}::{}", service.to_ascii_lowercase(), instance.to_ascii_lowercase())
}

fn store_discovered(items: &[DiscoveredMdns]) {
    if items.is_empty() {
        return;
    }
    let now = Instant::now();
    if let Ok(mut map) = cache().lock() {
        map.retain(|_, v| now.duration_since(v.seen_at) <= CACHE_TTL);
        for item in items {
            let key = cache_key(&item.service, &item.instance);
            map.insert(
                key,
                CachedEntry {
                    record: item.clone(),
                    seen_at: now,
                },
            );
        }
    }
}

fn lookup_cached_pairing(instance: &str) -> Option<String> {
    let now = Instant::now();
    let key = cache_key("_adb-tls-pairing._tcp", instance);
    let Ok(mut map) = cache().lock() else {
        return None;
    };
    map.retain(|_, v| now.duration_since(v.seen_at) <= CACHE_TTL);
    map.get(&key).map(|entry| entry.record.address.clone())
}

fn lookup_cached_connect() -> Vec<String> {
    let now = Instant::now();
    let Ok(mut map) = cache().lock() else {
        return Vec::new();
    };
    map.retain(|_, v| now.duration_since(v.seen_at) <= CACHE_TTL);
    let mut out: Vec<String> = map
        .values()
        .filter(|entry| entry.record.service == "_adb-tls-connect._tcp")
        .map(|entry| entry.record.address.clone())
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Clears any stale cached pairing entry (e.g. when user generates a new QR).
#[allow(dead_code)]
pub(crate) fn clear_pairing_cache() {
    if let Ok(mut map) = cache().lock() {
        map.retain(|_, v| v.record.service != "_adb-tls-pairing._tcp");
    }
}

/// Rank LAN interfaces so real home/office networks (`192.168.*`, `10.*`,
/// `172.16-31.*`) are probed ahead of VPN/overlay adapters (`100.*`, `26.*`).
fn ipv4_lan_rank(ip: Ipv4Addr) -> u8 {
    let [a, b, _, _] = ip.octets();
    if a == 192 && b == 168 {
        0
    } else if a == 10 {
        1
    } else if a == 172 && (16..=31).contains(&b) {
        2
    } else {
        3
    }
}

#[cfg(target_os = "windows")]
fn enumerate_windows_ipv4_ifaces() -> Vec<LocalIpv4Iface> {
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
    const NO_ERROR: u32 = 0;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct MibIpAddrRow {
        dw_addr: u32,
        dw_index: u32,
        dw_mask: u32,
        dw_bcast_addr: u32,
        dw_reasm_size: u32,
        unused1: u16,
        w_type: u16,
    }

    #[link(name = "iphlpapi")]
    unsafe extern "system" {
        fn GetIpAddrTable(p_ip_addr_table: *mut u8, pdw_size: *mut u32, b_order: i32) -> u32;
    }

    let mut size: u32 = 0;
    let first = unsafe { GetIpAddrTable(std::ptr::null_mut(), &mut size, 0) };
    if first != ERROR_INSUFFICIENT_BUFFER || size < 4 {
        return Vec::new();
    }

    let mut buf = vec![0u8; size as usize + 64];
    let mut cap = buf.len() as u32;
    let status = unsafe { GetIpAddrTable(buf.as_mut_ptr(), &mut cap, 0) };
    if status != NO_ERROR || (cap as usize) < 4 {
        return Vec::new();
    }

    let count = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    let row_size = std::mem::size_of::<MibIpAddrRow>();
    let mut out = Vec::new();
    for i in 0..count {
        let offset = 4 + i * row_size;
        if offset + row_size > buf.len() {
            break;
        }
        let row = unsafe { std::ptr::read_unaligned(buf.as_ptr().add(offset).cast::<MibIpAddrRow>()) };
        let ip = Ipv4Addr::from(u32::from_be(row.dw_addr));
        let mask = Ipv4Addr::from(u32::from_be(row.dw_mask));
        if ip.is_loopback() || ip.is_link_local() || ip.is_unspecified() {
            continue;
        }
        if !out.iter().any(|existing: &LocalIpv4Iface| existing.ip == ip) {
            out.push(LocalIpv4Iface {
                ip,
                mask,
                if_index: row.dw_index,
            });
        }
    }
    out
}

/// Enumerates non-loopback, non-link-local IPv4 interfaces with subnet mask and
/// Windows `ifIndex` (for `IP_UNICAST_IF` / `IP_MULTICAST_IF`).
pub(crate) fn local_ipv4_ifaces() -> Vec<LocalIpv4Iface> {
    let slot = IFACE_CACHE.get_or_init(|| Mutex::new((Instant::now() - IFACE_CACHE_TTL, Vec::new())));
    if let Ok(guard) = slot.lock() {
        if guard.0.elapsed() < IFACE_CACHE_TTL && !guard.1.is_empty() {
            return guard.1.clone();
        }
    }

    #[cfg(target_os = "windows")]
    let mut found: Vec<LocalIpv4Iface> = enumerate_windows_ipv4_ifaces();
    #[cfg(not(target_os = "windows"))]
    let mut found: Vec<LocalIpv4Iface> = Vec::new();

    // Fallback when Win32 GetIpAddrTable is unavailable or on non-Windows.
    if found.is_empty() {
        if let Ok(probe) = UdpSocket::bind("0.0.0.0:0") {
            if probe.connect("8.8.8.8:80").is_ok() {
                if let Ok(SocketAddr::V4(local)) = probe.local_addr() {
                    let ip = *local.ip();
                    if !ip.is_loopback() && !ip.is_link_local() && !ip.is_unspecified() {
                        found.push(LocalIpv4Iface {
                            ip,
                            mask: Ipv4Addr::new(255, 255, 255, 0),
                            if_index: 0,
                        });
                    }
                }
            }
        }

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            if let Ok(out) = Command::new("ipconfig")
                .creation_flags(0x0800_0000)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .output()
            {
                let text = String::from_utf8_lossy(&out.stdout);
                for line in text.lines() {
                    let lower = line.to_ascii_lowercase();
                    if !lower.contains("ipv4") {
                        continue;
                    }
                    if let Some((_, right)) = line.rsplit_once(':') {
                        let candidate = right
                            .trim()
                            .split('(')
                            .next()
                            .unwrap_or("")
                            .trim();
                        if let Ok(ip) = candidate.parse::<Ipv4Addr>() {
                            if !ip.is_loopback()
                                && !ip.is_link_local()
                                && !ip.is_unspecified()
                                && !found.iter().any(|f| f.ip == ip)
                            {
                                found.push(LocalIpv4Iface {
                                    ip,
                                    mask: Ipv4Addr::new(255, 255, 255, 0),
                                    if_index: 0,
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    found.sort_by_key(|iface| ipv4_lan_rank(iface.ip));

    if let Ok(mut guard) = slot.lock() {
        *guard = (Instant::now(), found.clone());
    }
    found
}

/// Enumerates non-loopback, non-link-local IPv4 addresses on this host.
pub(crate) fn local_ipv4_interfaces() -> Vec<Ipv4Addr> {
    local_ipv4_ifaces().into_iter().map(|iface| iface.ip).collect()
}

/// Binds a shared UDP socket on `0.0.0.0:5353` with `SO_REUSEADDR` enabled so it
/// can coexist cleanly with Windows mDNS Responder (`dnscache`), Bonjour, and
/// `adb.exe` Openscreen on port 5353.
#[cfg(target_os = "windows")]
fn bind_shared_mdns_listener() -> Option<UdpSocket> {
    use std::os::windows::io::FromRawSocket;

    const AF_INET: i32 = 2;
    const SOCK_DGRAM: i32 = 2;
    const IPPROTO_UDP: i32 = 17;
    const SOL_SOCKET: i32 = 0xffff;
    const SO_REUSEADDR: i32 = 0x0004;
    const INVALID_SOCKET: usize = !0usize;

    #[repr(C)]
    struct SockAddrIn {
        sin_family: u16,
        sin_port: u16,
        sin_addr: u32,
        sin_zero: [u8; 8],
    }

    #[link(name = "ws2_32")]
    unsafe extern "system" {
        fn socket(af: i32, sock_type: i32, protocol: i32) -> usize;
        fn setsockopt(s: usize, level: i32, optname: i32, optval: *const u8, optlen: i32) -> i32;
        fn bind(s: usize, name: *const SockAddrIn, namelen: i32) -> i32;
        fn closesocket(s: usize) -> i32;
    }

    // Ensure Winsock is initialized via std before calling raw ws2_32 functions.
    let _init = UdpSocket::bind("127.0.0.1:0").ok()?;

    unsafe {
        let raw = socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP);
        if raw == INVALID_SOCKET {
            return None;
        }
        let yes: i32 = 1;
        let _ = setsockopt(
            raw,
            SOL_SOCKET,
            SO_REUSEADDR,
            (&yes as *const i32).cast::<u8>(),
            std::mem::size_of::<i32>() as i32,
        );
        let addr = SockAddrIn {
            sin_family: AF_INET as u16,
            sin_port: MDNS_PORT.to_be(),
            sin_addr: 0, // INADDR_ANY
            sin_zero: [0; 8],
        };
        if bind(raw, &addr, std::mem::size_of::<SockAddrIn>() as i32) != 0 {
            let _ = closesocket(raw);
            return None;
        }
        Some(UdpSocket::from_raw_socket(raw as u64))
    }
}

#[cfg(not(target_os = "windows"))]
fn bind_shared_mdns_listener() -> Option<UdpSocket> {
    UdpSocket::bind(("0.0.0.0", MDNS_PORT)).ok()
}

fn ensure_multicast_listener() {
    LISTENER_STARTED.get_or_init(|| {
        thread::spawn(move || {
            let Some(sock) = bind_shared_mdns_listener() else {
                return;
            };
            let _ = sock.set_read_timeout(Some(Duration::from_millis(500)));

            let mut joined: Vec<Ipv4Addr> = Vec::new();
            let mut last_join = Instant::now() - Duration::from_secs(60);
            let mut buf = [0u8; 4096];

            loop {
                if last_join.elapsed() >= Duration::from_secs(20) {
                    let ifaces = local_ipv4_interfaces();
                    for ip in ifaces {
                        if !joined.contains(&ip) && sock.join_multicast_v4(&MDNS_GROUP, &ip).is_ok() {
                            joined.push(ip);
                        }
                    }
                    if joined.is_empty() {
                        let _ = sock.join_multicast_v4(&MDNS_GROUP, &Ipv4Addr::UNSPECIFIED);
                    }
                    last_join = Instant::now();
                }

                match sock.recv_from(&mut buf) {
                    Ok((len, SocketAddr::V4(peer))) => {
                        let parsed = parse_mdns_packet(&buf[..len], *peer.ip());
                        if !parsed.services.is_empty() {
                            store_discovered(&parsed.services);
                        }
                    }
                    Ok(_) => {}
                    Err(_) => {}
                }
            }
        });
    });
}

// ---------------------------------------------------------------------------
// RFC 1035 / RFC 6762 DNS Wire Encoder & Parser
// ---------------------------------------------------------------------------

pub(crate) fn build_mdns_query(questions: &[(&str, u16, bool)]) -> Vec<u8> {
    let mut pkt = Vec::with_capacity(96);
    // Header: ID=0, Flags=0 (standard query), QDCOUNT=questions.len(), AN/NS/AR=0
    pkt.extend_from_slice(&0u16.to_be_bytes());
    pkt.extend_from_slice(&0u16.to_be_bytes());
    pkt.extend_from_slice(&(questions.len() as u16).to_be_bytes());
    pkt.extend_from_slice(&0u16.to_be_bytes());
    pkt.extend_from_slice(&0u16.to_be_bytes());
    pkt.extend_from_slice(&0u16.to_be_bytes());

    for &(name, qtype, unicast) in questions {
        for label in name.trim_end_matches('.').split('.') {
            let bytes = label.as_bytes();
            if bytes.is_empty() || bytes.len() > 63 {
                continue;
            }
            pkt.push(bytes.len() as u8);
            pkt.extend_from_slice(bytes);
        }
        pkt.push(0); // root label
        pkt.extend_from_slice(&qtype.to_be_bytes());
        let qclass: u16 = if unicast { 0x8001 } else { 0x0001 };
        pkt.extend_from_slice(&qclass.to_be_bytes());
    }
    pkt
}

/// Decodes a DNS name at `offset`, following RFC 1035 `0xC0` compression
/// pointers with strict cycle protection. Returns `(decoded_name, next_offset)`.
fn decode_dns_name(packet: &[u8], start: usize) -> Option<(String, usize)> {
    let mut labels: Vec<String> = Vec::new();
    let mut pos = start;
    let mut end_pos = None;
    let mut jumps = 0u8;

    loop {
        let len_byte = *packet.get(pos)?;
        if len_byte == 0 {
            let next = end_pos.unwrap_or(pos + 1);
            return Some((labels.join("."), next));
        }
        if (len_byte & 0xC0) == 0xC0 {
            let b2 = *packet.get(pos + 1)?;
            let ptr = (((len_byte & 0x3F) as usize) << 8) | (b2 as usize);
            if ptr >= packet.len() || jumps >= 16 {
                return None;
            }
            if end_pos.is_none() {
                end_pos = Some(pos + 2);
            }
            pos = ptr;
            jumps += 1;
            continue;
        }
        if (len_byte & 0xC0) != 0 {
            return None;
        }
        let label_len = len_byte as usize;
        pos += 1;
        let slice = packet.get(pos..pos + label_len)?;
        labels.push(String::from_utf8_lossy(slice).into_owned());
        pos += label_len;
    }
}

#[derive(Debug, Default)]
pub(crate) struct ParsedMdnsPacket {
    pub services: Vec<DiscoveredMdns>,
    pub ptr_targets: Vec<String>,
}

fn split_instance_and_service(fqdn: &str) -> Option<(String, &'static str)> {
    let trimmed = fqdn.trim_end_matches('.');
    let lower = trimmed.to_ascii_lowercase();
    for (suffix, normalized) in [
        ("._adb-tls-pairing._tcp.local", "_adb-tls-pairing._tcp"),
        ("._adb-tls-connect._tcp.local", "_adb-tls-connect._tcp"),
    ] {
        if lower.ends_with(suffix) && trimmed.len() > suffix.len() {
            let instance = &trimmed[..trimmed.len() - suffix.len()];
            return Some((instance.to_owned(), normalized));
        }
    }
    None
}

/// Parses an mDNS response packet (`PTR`, `SRV`, `A` records across Answer,
/// Authority, and Additional sections). If a device omits the `A` record for
/// its SRV target, falls back to the UDP packet's source IPv4 (`peer_ip`).
pub(crate) fn parse_mdns_packet(packet: &[u8], peer_ip: Ipv4Addr) -> ParsedMdnsPacket {
    let mut result = ParsedMdnsPacket::default();
    if packet.len() < 12 {
        return result;
    }
    let qdcount = u16::from_be_bytes([packet[4], packet[5]]) as usize;
    let ancount = u16::from_be_bytes([packet[6], packet[7]]) as usize;
    let nscount = u16::from_be_bytes([packet[8], packet[9]]) as usize;
    let arcount = u16::from_be_bytes([packet[10], packet[11]]) as usize;

    let mut pos = 12usize;
    for _ in 0..qdcount {
        let Some((_, next)) = decode_dns_name(packet, pos) else {
            return result;
        };
        if next + 4 > packet.len() {
            return result;
        }
        pos = next + 4;
    }

    let mut a_records: HashMap<String, Ipv4Addr> = HashMap::new();
    let mut srv_records: Vec<(String, u16, String)> = Vec::new();
    let total_rrs = ancount.saturating_add(nscount).saturating_add(arcount).min(256);

    for _ in 0..total_rrs {
        let Some((name, next)) = decode_dns_name(packet, pos) else {
            break;
        };
        if next + 10 > packet.len() {
            break;
        }
        let rtype = u16::from_be_bytes([packet[next], packet[next + 1]]);
        let rdlen = u16::from_be_bytes([packet[next + 8], packet[next + 9]]) as usize;
        let rdata_start = next + 10;
        let rdata_end = rdata_start.saturating_add(rdlen);
        if rdata_end > packet.len() {
            break;
        }

        match rtype {
            QTYPE_A if rdlen == 4 => {
                let ip = Ipv4Addr::new(
                    packet[rdata_start],
                    packet[rdata_start + 1],
                    packet[rdata_start + 2],
                    packet[rdata_start + 3],
                );
                if !ip.is_loopback() && !ip.is_unspecified() {
                    a_records.insert(name.trim_end_matches('.').to_ascii_lowercase(), ip);
                }
            }
            QTYPE_PTR => {
                if let Some((target, _)) = decode_dns_name(packet, rdata_start) {
                    let clean_name = name.trim_end_matches('.').to_ascii_lowercase();
                    if clean_name == PAIRING_SERVICE_FQDN || clean_name == CONNECT_SERVICE_FQDN {
                        result.ptr_targets.push(target);
                    }
                }
            }
            QTYPE_SRV if rdlen >= 6 => {
                let port = u16::from_be_bytes([packet[rdata_start + 4], packet[rdata_start + 5]]);
                if port > 0 {
                    if let Some((target, _)) = decode_dns_name(packet, rdata_start + 6) {
                        srv_records.push((name, port, target));
                    }
                }
            }
            _ => {}
        }

        pos = rdata_end;
    }

    for (owner, port, target) in srv_records {
        let Some((instance, service)) = split_instance_and_service(&owner) else {
            continue;
        };
        let ip = a_records
            .get(&target.trim_end_matches('.').to_ascii_lowercase())
            .copied()
            .filter(|addr| !addr.is_loopback() && !addr.is_unspecified())
            .or_else(|| {
                (!peer_ip.is_loopback() && !peer_ip.is_unspecified()).then_some(peer_ip)
            });
        let Some(ip) = ip else { continue };
        result.services.push(DiscoveredMdns {
            instance,
            service: service.to_owned(),
            address: format!("{ip}:{port}"),
        });
    }

    result
}

// ---------------------------------------------------------------------------
// Active Multi-Interface Probe
// ---------------------------------------------------------------------------

#[cfg(target_os = "windows")]
fn set_multicast_if_v4(sock: &UdpSocket, iface_ip: Ipv4Addr) {
    use std::os::windows::io::AsRawSocket;
    const IPPROTO_IP: i32 = 0;
    const IP_MULTICAST_IF: i32 = 9;
    #[link(name = "ws2_32")]
    unsafe extern "system" {
        fn setsockopt(s: usize, level: i32, optname: i32, optval: *const u8, optlen: i32) -> i32;
    }
    let octets = iface_ip.octets();
    unsafe {
        let _ = setsockopt(
            sock.as_raw_socket() as usize,
            IPPROTO_IP,
            IP_MULTICAST_IF,
            octets.as_ptr(),
            4,
        );
    }
}

#[cfg(not(target_os = "windows"))]
fn set_multicast_if_v4(_sock: &UdpSocket, _iface_ip: Ipv4Addr) {}

fn send_and_collect(
    ifaces: &[Ipv4Addr],
    queries: &[Vec<u8>],
    wait: Duration,
) -> (Vec<DiscoveredMdns>, Vec<String>) {
    let mut sockets: Vec<UdpSocket> = Vec::new();
    for &ip in ifaces {
        if let Ok(sock) = UdpSocket::bind(SocketAddrV4::new(ip, 0)) {
            set_multicast_if_v4(&sock, ip);
            let _ = sock.set_multicast_ttl_v4(255);
            let _ = sock.set_nonblocking(true);
            for query in queries {
                let _ = sock.send_to(query, MDNS_DEST);
            }
            sockets.push(sock);
        }
    }
    if sockets.is_empty() {
        if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
            let _ = sock.set_multicast_ttl_v4(255);
            let _ = sock.set_nonblocking(true);
            for query in queries {
                let _ = sock.send_to(query, MDNS_DEST);
            }
            sockets.push(sock);
        }
    }

    let deadline = Instant::now() + wait;
    let mut found: Vec<DiscoveredMdns> = Vec::new();
    let mut ptr_targets: Vec<String> = Vec::new();
    let mut buf = [0u8; 4096];

    while Instant::now() < deadline {
        let mut received_any = false;
        for sock in &sockets {
            while let Ok((len, peer)) = sock.recv_from(&mut buf) {
                received_any = true;
                let peer_ip = match peer.ip() {
                    IpAddr::V4(v4) => v4,
                    IpAddr::V6(_) => Ipv4Addr::UNSPECIFIED,
                };
                let parsed = parse_mdns_packet(&buf[..len], peer_ip);
                if !parsed.services.is_empty() {
                    store_discovered(&parsed.services);
                    found.extend(parsed.services);
                }
                for target in parsed.ptr_targets {
                    if !ptr_targets.iter().any(|t| t.eq_ignore_ascii_case(&target)) {
                        ptr_targets.push(target);
                    }
                }
            }
        }
        if !received_any {
            thread::sleep(Duration::from_millis(18));
        }
    }

    (found, ptr_targets)
}

/// Actively discovers the Android wireless pairing service for `instance` across
/// EVERY active IPv4 network interface (both QU unicast and multicast 5353).
pub(crate) fn discover_pairing_address(instance: &str) -> Option<String> {
    ensure_multicast_listener();

    if let Some(addr) = lookup_cached_pairing(instance) {
        return Some(addr);
    }

    let ifaces = local_ipv4_interfaces();
    let target_fqdn = format!("{instance}.{PAIRING_SERVICE_FQDN}");
    // Send BOTH QU (unicast reply, firewall-friendly) and QM (multicast reply)
    // for the exact QR instance SRV record + general pairing PTR record.
    let q_qu = build_mdns_query(&[
        (&target_fqdn, QTYPE_SRV, true),
        (PAIRING_SERVICE_FQDN, QTYPE_PTR, true),
    ]);
    let q_qm = build_mdns_query(&[
        (&target_fqdn, QTYPE_SRV, false),
        (PAIRING_SERVICE_FQDN, QTYPE_PTR, false),
    ]);

    let (found, ptrs) = send_and_collect(&ifaces, &[q_qu, q_qm], Duration::from_millis(320));
    if let Some(hit) = found
        .iter()
        .find(|s| s.service == "_adb-tls-pairing._tcp" && s.instance.eq_ignore_ascii_case(instance))
    {
        return Some(hit.address.clone());
    }
    if let Some(addr) = lookup_cached_pairing(instance) {
        return Some(addr);
    }

    // If a phone replied to PTR without bundling SRV/A, follow up directly.
    if let Some(ptr) = ptrs
        .iter()
        .find(|p| p.to_ascii_lowercase().starts_with(&format!("{}.", instance.to_ascii_lowercase())))
    {
        let q_srv = build_mdns_query(&[(ptr, QTYPE_SRV, true), (ptr, QTYPE_A, true)]);
        let (follow, _) = send_and_collect(&ifaces, &[q_srv], Duration::from_millis(240));
        if let Some(hit) = follow
            .iter()
            .find(|s| s.service == "_adb-tls-pairing._tcp" && s.instance.eq_ignore_ascii_case(instance))
        {
            return Some(hit.address.clone());
        }
    }

    lookup_cached_pairing(instance)
}

/// Actively discovers all `_adb-tls-connect._tcp` endpoints across every local
/// IPv4 interface so DroidDock attaches immediately after pairing succeeds.
pub(crate) fn discover_connect_addresses() -> Vec<String> {
    ensure_multicast_listener();

    let ifaces = local_ipv4_interfaces();
    let q_qu = build_mdns_query(&[(CONNECT_SERVICE_FQDN, QTYPE_PTR, true)]);
    let q_qm = build_mdns_query(&[(CONNECT_SERVICE_FQDN, QTYPE_PTR, false)]);
    let (mut found, ptrs) = send_and_collect(&ifaces, &[q_qu, q_qm], Duration::from_millis(300));

    // Resolve any PTR targets that did not inline their SRV record.
    let unresolved: Vec<String> = ptrs
        .into_iter()
        .filter(|target| {
            split_instance_and_service(target)
                .map(|(inst, _)| !found.iter().any(|s| s.instance.eq_ignore_ascii_case(&inst)))
                .unwrap_or(false)
        })
        .take(6)
        .collect();
    if !unresolved.is_empty() {
        let qs: Vec<(&str, u16, bool)> = unresolved.iter().map(|t| (t.as_str(), QTYPE_SRV, true)).collect();
        let q_srv = build_mdns_query(&qs);
        let (extra, _) = send_and_collect(&ifaces, &[q_srv], Duration::from_millis(240));
        found.extend(extra);
    }

    let mut out = lookup_cached_connect();
    for item in found {
        if item.service == "_adb-tls-connect._tcp" && !out.contains(&item.address) {
            out.push(item.address);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// LAN-Bound TCP Bridge (bypasses Tailscale / VPN subnet hijacks for adb pair
// and adb connect without requiring admin privileges or disabling VPNs)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub(crate) struct RelayDialState {
    pub attempted: bool,
    pub connected: bool,
    pub error_kind: Option<ErrorKind>,
    pub error_message: Option<String>,
    pub used_lan_ip: Option<Ipv4Addr>,
}

#[derive(Clone)]
struct PersistentRelayHandle {
    local_addr: String,
    stop: Arc<AtomicBool>,
    last_dial: Arc<Mutex<RelayDialState>>,
    active_sockets: Arc<Mutex<Vec<(TcpStream, TcpStream)>>>,
}

/// Finds the best local IPv4 interface whose subnet directly contains `target_ip`.
pub(crate) fn find_matching_lan_iface(target_ip: Ipv4Addr) -> Option<LocalIpv4Iface> {
    if target_ip.is_loopback() || target_ip.is_unspecified() {
        return None;
    }
    let mut matches: Vec<LocalIpv4Iface> = local_ipv4_ifaces()
        .into_iter()
        .filter(|iface| iface.same_subnet(target_ip))
        .collect();
    matches.sort_by_key(|iface| (ipv4_lan_rank(iface.ip), std::cmp::Reverse(iface.prefix_len())));
    matches.into_iter().next()
}

/// Zero-packet check returning the source IPv4 address Windows/OS default routing
/// would pick for `target` (what `adb.exe` uses natively).
pub(crate) fn default_route_source_ip(target: SocketAddrV4) -> Option<Ipv4Addr> {
    let probe = UdpSocket::bind("0.0.0.0:0").ok()?;
    probe.connect(target).ok()?;
    match probe.local_addr().ok()? {
        SocketAddr::V4(v4) => Some(*v4.ip()),
        SocketAddr::V6(_) => None,
    }
}

/// Returns `Some(lan_iface)` when `target` belongs to a directly attached LAN
/// subnet, yet the OS default route would send packets through a different
/// adapter (e.g. Tailscale / VPN subnet route with lower metric).
pub(crate) fn needs_lan_bypass(target: SocketAddrV4) -> Option<LocalIpv4Iface> {
    let lan = find_matching_lan_iface(*target.ip())?;
    match default_route_source_ip(target) {
        Some(default_ip) if default_ip == lan.ip => None,
        _ => Some(lan),
    }
}

#[cfg(target_os = "windows")]
pub(crate) fn connect_tcp_bound(
    target: SocketAddrV4,
    bind_iface: Option<LocalIpv4Iface>,
    timeout: Duration,
) -> io::Result<TcpStream> {
    use std::os::windows::io::FromRawSocket;

    const AF_INET: i32 = 2;
    const SOCK_STREAM: i32 = 1;
    const IPPROTO_IP: i32 = 0;
    const IPPROTO_TCP: i32 = 6;
    const IP_UNICAST_IF: i32 = 31;
    const SOL_SOCKET: i32 = 0xffff;
    const SO_ERROR: i32 = 0x1007;
    const FIONBIO: i32 = 0x8004_667Eu32 as i32;
    const WSAEWOULDBLOCK: i32 = 10035;
    const INVALID_SOCKET: usize = !0usize;

    #[repr(C)]
    struct SockAddrIn {
        sin_family: u16,
        sin_port: u16,
        sin_addr: u32,
        sin_zero: [u8; 8],
    }

    #[repr(C)]
    struct FdSet {
        fd_count: u32,
        fd_array: [usize; 64],
    }

    #[repr(C)]
    struct TimeVal {
        tv_sec: i32,
        tv_usec: i32,
    }

    #[link(name = "ws2_32")]
    unsafe extern "system" {
        fn socket(af: i32, sock_type: i32, protocol: i32) -> usize;
        fn setsockopt(s: usize, level: i32, optname: i32, optval: *const u8, optlen: i32) -> i32;
        fn getsockopt(s: usize, level: i32, optname: i32, optval: *mut u8, optlen: *mut i32) -> i32;
        fn bind(s: usize, name: *const SockAddrIn, namelen: i32) -> i32;
        fn connect(s: usize, name: *const SockAddrIn, namelen: i32) -> i32;
        fn ioctlsocket(s: usize, cmd: i32, argp: *mut u32) -> i32;
        fn select(
            nfds: i32,
            readfds: *mut FdSet,
            writefds: *mut FdSet,
            exceptfds: *mut FdSet,
            timeout: *const TimeVal,
        ) -> i32;
        fn closesocket(s: usize) -> i32;
        fn WSAGetLastError() -> i32;
    }

    // Ensure Winsock is initialized before raw ws2_32 calls.
    let _init = UdpSocket::bind("127.0.0.1:0")?;

    unsafe {
        let raw = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
        if raw == INVALID_SOCKET {
            return Err(io::Error::from_raw_os_error(WSAGetLastError()));
        }

        if let Some(iface) = bind_iface {
            if iface.if_index > 0 {
                // Microsoft Docs: IP_UNICAST_IF expects the interface index in network byte order.
                let net_idx = iface.if_index.to_be();
                let _ = setsockopt(
                    raw,
                    IPPROTO_IP,
                    IP_UNICAST_IF,
                    (&net_idx as *const u32).cast::<u8>(),
                    std::mem::size_of::<u32>() as i32,
                );
            }
            let local = SockAddrIn {
                sin_family: AF_INET as u16,
                sin_port: 0,
                sin_addr: u32::from(iface.ip).to_be(),
                sin_zero: [0; 8],
            };
            if bind(raw, &local, std::mem::size_of::<SockAddrIn>() as i32) != 0 {
                let err = WSAGetLastError();
                let _ = closesocket(raw);
                return Err(io::Error::from_raw_os_error(err));
            }
        }

        let mut nonblocking: u32 = 1;
        if ioctlsocket(raw, FIONBIO, &mut nonblocking) != 0 {
            let err = WSAGetLastError();
            let _ = closesocket(raw);
            return Err(io::Error::from_raw_os_error(err));
        }

        let remote = SockAddrIn {
            sin_family: AF_INET as u16,
            sin_port: target.port().to_be(),
            sin_addr: u32::from(*target.ip()).to_be(),
            sin_zero: [0; 8],
        };

        let rc = connect(raw, &remote, std::mem::size_of::<SockAddrIn>() as i32);
        if rc != 0 {
            let err = WSAGetLastError();
            if err != WSAEWOULDBLOCK {
                let _ = closesocket(raw);
                return Err(io::Error::from_raw_os_error(err));
            }

            let mut write_fds = FdSet {
                fd_count: 1,
                fd_array: [0; 64],
            };
            write_fds.fd_array[0] = raw;
            let mut except_fds = FdSet {
                fd_count: 1,
                fd_array: [0; 64],
            };
            except_fds.fd_array[0] = raw;

            let tv = TimeVal {
                tv_sec: timeout.as_secs().min(i32::MAX as u64) as i32,
                tv_usec: timeout.subsec_micros() as i32,
            };

            let ready = select(
                0,
                std::ptr::null_mut(),
                &mut write_fds,
                &mut except_fds,
                &tv,
            );
            if ready == 0 {
                let _ = closesocket(raw);
                return Err(io::Error::new(ErrorKind::TimedOut, "connection timed out"));
            }
            if ready < 0 {
                let sel_err = WSAGetLastError();
                let _ = closesocket(raw);
                return Err(io::Error::from_raw_os_error(sel_err));
            }

            let mut so_err: i32 = 0;
            let mut so_len: i32 = std::mem::size_of::<i32>() as i32;
            let _ = getsockopt(
                raw,
                SOL_SOCKET,
                SO_ERROR,
                (&mut so_err as *mut i32).cast::<u8>(),
                &mut so_len,
            );
            if so_err != 0 {
                let _ = closesocket(raw);
                return Err(io::Error::from_raw_os_error(so_err));
            }
            if except_fds.fd_count > 0 && write_fds.fd_count == 0 {
                let _ = closesocket(raw);
                return Err(io::Error::new(ErrorKind::ConnectionRefused, "connection failed"));
            }
        }

        let mut blocking: u32 = 0;
        let _ = ioctlsocket(raw, FIONBIO, &mut blocking);
        let stream = TcpStream::from_raw_socket(raw as u64);
        let _ = stream.set_nodelay(true);
        Ok(stream)
    }
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn connect_tcp_bound(
    target: SocketAddrV4,
    _bind_iface: Option<LocalIpv4Iface>,
    timeout: Duration,
) -> io::Result<TcpStream> {
    let stream = TcpStream::connect_timeout(&SocketAddr::V4(target), timeout)?;
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

fn pump_bidirectional(local: TcpStream, remote: TcpStream, half_close_grace: Duration) {
    let Ok(mut local_r) = local.try_clone() else { return };
    let Ok(mut remote_w) = remote.try_clone() else { return };
    let Ok(local_kill_a) = local.try_clone() else { return };
    let Ok(remote_kill_a) = remote.try_clone() else { return };
    let Ok(local_kill_b) = local.try_clone() else { return };
    let Ok(remote_kill_b) = remote.try_clone() else { return };
    let mut remote_r = remote;
    let mut local_w = local;

    let r2l_done = Arc::new(AtomicBool::new(false));
    let l2r_done = Arc::new(AtomicBool::new(false));

    let r2l_done_t = Arc::clone(&r2l_done);
    let l2r_done_t = Arc::clone(&l2r_done);

    let t = thread::spawn(move || {
        let _ = io::copy(&mut local_r, &mut remote_w);
        l2r_done_t.store(true, Ordering::Release);
        let _ = remote_w.shutdown(Shutdown::Write);
        // If `adb` already closed its end (FIN_WAIT_2) and the phone never sends
        // a TCP FIN back, break the opposite read after a brief drain window so
        // `adb` receives EOF and neither socket lingers in CLOSE_WAIT.
        let deadline = Instant::now() + half_close_grace;
        while !r2l_done_t.load(Ordering::Acquire) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(15));
        }
        if !r2l_done_t.load(Ordering::Acquire) {
            let _ = remote_kill_a.shutdown(Shutdown::Both);
            let _ = local_kill_a.shutdown(Shutdown::Both);
        }
    });

    let _ = io::copy(&mut remote_r, &mut local_w);
    r2l_done.store(true, Ordering::Release);
    let _ = local_w.shutdown(Shutdown::Write);
    let deadline = Instant::now() + half_close_grace;
    while !l2r_done.load(Ordering::Acquire) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(15));
    }
    if !l2r_done.load(Ordering::Acquire) {
        let _ = local_kill_b.shutdown(Shutdown::Both);
        let _ = remote_kill_b.shutdown(Shutdown::Both);
    }
    let _ = t.join();
}

/// Single-shot local TCP relay for `adb pair`. Opens at most ONE TCP connection
/// to the phone (never disturbing Android's single-session SPAKE2 server),
/// automatically binds to the matching physical LAN adapter to bypass Tailscale
/// or VPN subnet hijacks, and records exact OS dial errors so `adb pair` never
/// surfaces a cryptic `protocol fault` on network/routing failures.
pub(crate) struct PairTcpRelay {
    local_addr: String,
    stop: Arc<AtomicBool>,
    state: Arc<Mutex<RelayDialState>>,
    active_sockets: Arc<Mutex<Option<(TcpStream, TcpStream)>>>,
}

impl PairTcpRelay {
    pub(crate) fn start(target: SocketAddrV4) -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let local_addr = listener.local_addr()?.to_string();
        listener.set_nonblocking(true)?;

        let bind_iface = find_matching_lan_iface(*target.ip());
        let stop = Arc::new(AtomicBool::new(false));
        let state = Arc::new(Mutex::new(RelayDialState::default()));
        let active_sockets: Arc<Mutex<Option<(TcpStream, TcpStream)>>> = Arc::new(Mutex::new(None));

        let stop_bg = Arc::clone(&stop);
        let state_bg = Arc::clone(&state);
        let sockets_bg = Arc::clone(&active_sockets);

        thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(25);
            let local = loop {
                if stop_bg.load(Ordering::Relaxed) || Instant::now() >= deadline {
                    return;
                }
                match listener.accept() {
                    Ok((sock, _)) => break sock,
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(12));
                    }
                    Err(_) => return,
                }
            };

            let _ = local.set_nonblocking(false);
            let _ = local.set_nodelay(true);

            if let Ok(mut guard) = state_bg.lock() {
                guard.attempted = true;
                guard.used_lan_ip = bind_iface.map(|b| b.ip);
            }

            let dial_res = match connect_tcp_bound(target, bind_iface, Duration::from_secs(6)) {
                Ok(remote) => Ok(remote),
                Err(err) if bind_iface.is_some() && err.kind() == ErrorKind::AddrNotAvailable => {
                    connect_tcp_bound(target, None, Duration::from_secs(6))
                }
                Err(err) => Err(err),
            };

            match dial_res {
                Ok(remote) => {
                    if let Ok(mut guard) = state_bg.lock() {
                        guard.connected = true;
                    }
                    if let (Ok(l_ref), Ok(r_ref)) = (local.try_clone(), remote.try_clone()) {
                        if let Ok(mut slot) = sockets_bg.lock() {
                            *slot = Some((l_ref, r_ref));
                        }
                    }
                    if stop_bg.load(Ordering::Relaxed) {
                        let _ = local.shutdown(Shutdown::Both);
                        let _ = remote.shutdown(Shutdown::Both);
                        return;
                    }
                    pump_bidirectional(local, remote, Duration::from_millis(250));
                    if let Ok(mut slot) = sockets_bg.lock() {
                        *slot = None;
                    }
                }
                Err(err) => {
                    if let Ok(mut guard) = state_bg.lock() {
                        guard.error_kind = Some(err.kind());
                        guard.error_message = Some(err.to_string());
                    }
                    // Immediately drop `local` so `adb pair` unblocks without hanging.
                    drop(local);
                }
            }
        });

        Ok(Self {
            local_addr,
            stop,
            state,
            active_sockets,
        })
    }

    pub(crate) fn local_addr(&self) -> &str {
        &self.local_addr
    }

    /// Signals shutdown, forcefully wakes any lingering half-open pairing
    /// sockets, and returns immediately without blocking on a hung peer FIN.
    pub(crate) fn finish(self) -> RelayDialState {
        self.stop.store(true, Ordering::Relaxed);
        if let Ok(mut slot) = self.active_sockets.lock() {
            if let Some((local, remote)) = slot.take() {
                let _ = local.shutdown(Shutdown::Both);
                let _ = remote.shutdown(Shutdown::Both);
            }
        }
        self.state.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

/// Starts or reuses a persistent LAN-bound TCP relay on `127.0.0.1:<port>` for
/// `adb connect` when a VPN/Tailscale route hijacks the phone's local subnet.
pub(crate) fn ensure_persistent_wifi_relay(
    target: SocketAddrV4,
    bind_iface: LocalIpv4Iface,
) -> io::Result<(String, Arc<Mutex<RelayDialState>>)> {
    let map = ACTIVE_WIFI_RELAYS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = map.lock() {
        if let Some(existing) = guard.get(&target) {
            if let Ok(mut st) = existing.last_dial.lock() {
                *st = RelayDialState {
                    used_lan_ip: Some(bind_iface.ip),
                    ..Default::default()
                };
            }
            return Ok((existing.local_addr.clone(), Arc::clone(&existing.last_dial)));
        }
    }

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let local_addr = listener.local_addr()?.to_string();
    listener.set_nonblocking(true)?;
    let stop = Arc::new(AtomicBool::new(false));
    let last_dial = Arc::new(Mutex::new(RelayDialState {
        used_lan_ip: Some(bind_iface.ip),
        ..Default::default()
    }));
    let active_sockets: Arc<Mutex<Vec<(TcpStream, TcpStream)>>> = Arc::new(Mutex::new(Vec::new()));

    let stop_bg = Arc::clone(&stop);
    let dial_bg = Arc::clone(&last_dial);
    let sockets_bg = Arc::clone(&active_sockets);
    thread::spawn(move || {
        loop {
            if stop_bg.load(Ordering::Relaxed) {
                break;
            }
            let local = match listener.accept() {
                Ok((sock, _)) => sock,
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(50));
                    continue;
                }
                Err(_) => break,
            };
            let _ = local.set_nonblocking(false);
            let _ = local.set_nodelay(true);
            let dial_slot = Arc::clone(&dial_bg);
            let stop_conn = Arc::clone(&stop_bg);
            let sockets_conn = Arc::clone(&sockets_bg);
            thread::spawn(move || {
                if stop_conn.load(Ordering::Relaxed) {
                    return;
                }
                if let Ok(mut st) = dial_slot.lock() {
                    st.attempted = true;
                    st.connected = false;
                    st.error_kind = None;
                    st.error_message = None;
                    st.used_lan_ip = Some(bind_iface.ip);
                }
                match connect_tcp_bound(target, Some(bind_iface), Duration::from_secs(5)) {
                    Ok(remote) => {
                        if stop_conn.load(Ordering::Relaxed) {
                            let _ = local.shutdown(Shutdown::Both);
                            let _ = remote.shutdown(Shutdown::Both);
                            return;
                        }
                        if let Ok(mut st) = dial_slot.lock() {
                            st.connected = true;
                        }
                        if let (Ok(l_ref), Ok(r_ref)) = (local.try_clone(), remote.try_clone()) {
                            if let Ok(mut list) = sockets_conn.lock() {
                                list.push((l_ref, r_ref));
                            }
                        }
                        pump_bidirectional(local, remote, Duration::from_millis(500));
                    }
                    Err(err) => {
                        if let Ok(mut st) = dial_slot.lock() {
                            st.error_kind = Some(err.kind());
                            st.error_message = Some(err.to_string());
                        }
                        drop(local);
                    }
                }
            });
        }
    });

    if let Ok(mut guard) = map.lock() {
        guard.insert(
            target,
            PersistentRelayHandle {
                local_addr: local_addr.clone(),
                stop,
                last_dial: Arc::clone(&last_dial),
                active_sockets,
            },
        );
    }

    Ok((local_addr, last_dial))
}

fn shutdown_relay_handle(handle: PersistentRelayHandle) {
    handle.stop.store(true, Ordering::Relaxed);
    if let Ok(mut list) = handle.active_sockets.lock() {
        for (local, remote) in list.drain(..) {
            let _ = local.shutdown(Shutdown::Both);
            let _ = remote.shutdown(Shutdown::Both);
        }
    }
}

/// Stops and removes any active persistent Wi-Fi relay matching `addr` (either
/// its `127.0.0.1:<port>` loopback serial or its remote `ip:port` target).
pub(crate) fn stop_persistent_wifi_relay(addr: &str) -> bool {
    let needle = addr.trim();
    if needle.is_empty() {
        return false;
    }
    let Some(map) = ACTIVE_WIFI_RELAYS.get() else {
        return false;
    };
    let removed: Vec<PersistentRelayHandle> = match map.lock() {
        Ok(mut guard) => {
            let keys: Vec<SocketAddrV4> = guard
                .iter()
                .filter(|(target, handle)| handle.local_addr == needle || target.to_string() == needle)
                .map(|(target, _)| *target)
                .collect();
            keys.into_iter().filter_map(|k| guard.remove(&k)).collect()
        }
        Err(_) => Vec::new(),
    };
    let any = !removed.is_empty();
    for handle in removed {
        shutdown_relay_handle(handle);
    }
    any
}

/// Stops any older persistent relays targeting the same phone IP on a different
/// port (e.g. after Android rotated its Wireless Debugging port) and returns
/// their loopback `127.0.0.1:<port>` addresses so ADB can disconnect them cleanly.
pub(crate) fn stop_stale_relays_for_ip(target_ip: Ipv4Addr, keep_target: SocketAddrV4) -> Vec<String> {
    let Some(map) = ACTIVE_WIFI_RELAYS.get() else {
        return Vec::new();
    };
    let removed: Vec<PersistentRelayHandle> = match map.lock() {
        Ok(mut guard) => {
            let keys: Vec<SocketAddrV4> = guard
                .iter()
                .filter(|(target, _)| *target.ip() == target_ip && **target != keep_target)
                .map(|(target, _)| *target)
                .collect();
            keys.into_iter().filter_map(|k| guard.remove(&k)).collect()
        }
        Err(_) => Vec::new(),
    };
    let mut old_addrs = Vec::with_capacity(removed.len());
    for handle in removed {
        old_addrs.push(handle.local_addr.clone());
        shutdown_relay_handle(handle);
    }
    old_addrs
}

/// Formats a clear Portuguese error explaining why a wireless ADB TCP dial
/// failed (subnet mismatch vs closed pairing dialog vs AP isolation).
pub(crate) fn format_dial_error(
    address: &str,
    target_ip: Ipv4Addr,
    dial: &RelayDialState,
    for_pairing: bool,
) -> String {
    let lan_ips: Vec<String> = local_ipv4_ifaces()
        .into_iter()
        .filter(|iface| ipv4_lan_rank(iface.ip) <= 2)
        .map(|iface| iface.ip.to_string())
        .collect();
    let matches_local = find_matching_lan_iface(target_ip).is_some();

    match dial.error_kind {
        Some(ErrorKind::ConnectionRefused) => {
            if for_pairing {
                format!(
                    "Conexao recusada em {address}. A porta de pareamento fechou ou esta incorreta. Mantenha a tela de pareamento aberta no celular e confirme o IP:porta exibido."
                )
            } else {
                format!(
                    "Conexao recusada em {address}. Verifique se a Depuracao sem fio esta ativada e se a porta corresponde a tela principal da Depuracao sem fio."
                )
            }
        }
        Some(ErrorKind::TimedOut) => {
            if !matches_local && !lan_ips.is_empty() {
                format!(
                    "Sem resposta de {address} (tempo esgotado). Este PC esta na rede {}, que parece diferente da rede do celular ({target_ip}). Conecte o celular no mesmo roteador/Wi-Fi do PC.",
                    lan_ips.join(", ")
                )
            } else if for_pairing {
                format!(
                    "Sem resposta de {address} (tempo esgotado). Verifique se a janela de pareamento continua aberta no celular e se o roteador nao bloqueia comunicacao entre dispositivos (AP Isolation)."
                )
            } else {
                format!(
                    "Sem resposta de {address} (tempo esgotado). Verifique se o celular esta na mesma rede Wi-Fi e se o roteador permite trafego local."
                )
            }
        }
        _ => {
            let detail = dial.error_message.as_deref().unwrap_or("falha de rede");
            if !matches_local && !lan_ips.is_empty() {
                format!(
                    "Nao foi possivel alcancar {address} ({detail}). Este PC esta na rede {}, diferente de {target_ip}. Conecte ambos na mesma rede Wi-Fi.",
                    lan_ips.join(", ")
                )
            } else {
                format!("Nao foi possivel conectar em {address} ({detail}).")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    fn push_name(buf: &mut Vec<u8>, name: &str) {
        for label in name.trim_end_matches('.').split('.') {
            buf.push(label.len() as u8);
            buf.extend_from_slice(label.as_bytes());
        }
        buf.push(0);
    }

    #[test]
    fn builds_valid_unicast_mdns_query_with_qu_bit() {
        let pkt = build_mdns_query(&[("_adb-tls-pairing._tcp.local", QTYPE_PTR, true)]);
        assert_eq!(u16::from_be_bytes([pkt[4], pkt[5]]), 1);
        let tail = &pkt[pkt.len() - 4..];
        assert_eq!(u16::from_be_bytes([tail[0], tail[1]]), QTYPE_PTR);
        assert_eq!(u16::from_be_bytes([tail[2], tail[3]]), 0x8001);
    }

    #[test]
    fn parses_pairing_srv_and_a_records_with_compression() {
        let mut pkt = Vec::new();
        // Header: 0 questions, 1 answer (SRV), 0 authority, 1 additional (A)
        pkt.extend_from_slice(&[0, 0, 0x84, 0x00, 0, 0, 0, 1, 0, 0, 0, 1]);
        // Answer: studio-AbCdEf1234._adb-tls-pairing._tcp.local SRV -> Android.local:39421
        push_name(&mut pkt, "studio-AbCdEf1234._adb-tls-pairing._tcp.local");
        pkt.extend_from_slice(&QTYPE_SRV.to_be_bytes());
        pkt.extend_from_slice(&0x8001u16.to_be_bytes());
        pkt.extend_from_slice(&120u32.to_be_bytes());
        let mut rdata = Vec::new();
        rdata.extend_from_slice(&0u16.to_be_bytes()); // priority
        rdata.extend_from_slice(&0u16.to_be_bytes()); // weight
        rdata.extend_from_slice(&39421u16.to_be_bytes()); // port
        let target_offset = pkt.len() + 2 + rdata.len();
        push_name(&mut rdata, "Android.local");
        pkt.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
        pkt.extend_from_slice(&rdata);

        // Additional: compressed pointer to Android.local -> A 192.168.0.55
        let ptr = 0xC000u16 | (target_offset as u16);
        pkt.extend_from_slice(&ptr.to_be_bytes());
        pkt.extend_from_slice(&QTYPE_A.to_be_bytes());
        pkt.extend_from_slice(&0x8001u16.to_be_bytes());
        pkt.extend_from_slice(&120u32.to_be_bytes());
        pkt.extend_from_slice(&4u16.to_be_bytes());
        pkt.extend_from_slice(&[192, 168, 0, 55]);

        let parsed = parse_mdns_packet(&pkt, Ipv4Addr::new(192, 168, 0, 99));
        assert_eq!(parsed.services.len(), 1);
        assert_eq!(parsed.services[0].instance, "studio-AbCdEf1234");
        assert_eq!(parsed.services[0].service, "_adb-tls-pairing._tcp");
        assert_eq!(parsed.services[0].address, "192.168.0.55:39421");
    }

    #[test]
    fn falls_back_to_udp_peer_ip_when_a_record_omitted() {
        let mut pkt = Vec::new();
        pkt.extend_from_slice(&[0, 0, 0x84, 0x00, 0, 0, 0, 1, 0, 0, 0, 0]);
        push_name(&mut pkt, "studio-XYZ1234567._adb-tls-pairing._tcp.local");
        pkt.extend_from_slice(&QTYPE_SRV.to_be_bytes());
        pkt.extend_from_slice(&0x0001u16.to_be_bytes());
        pkt.extend_from_slice(&120u32.to_be_bytes());
        let mut rdata = Vec::new();
        rdata.extend_from_slice(&0u16.to_be_bytes());
        rdata.extend_from_slice(&0u16.to_be_bytes());
        rdata.extend_from_slice(&41234u16.to_be_bytes());
        push_name(&mut rdata, "Phone.local");
        pkt.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
        pkt.extend_from_slice(&rdata);

        let parsed = parse_mdns_packet(&pkt, Ipv4Addr::new(192, 168, 0, 42));
        assert_eq!(parsed.services.len(), 1);
        assert_eq!(parsed.services[0].address, "192.168.0.42:41234");
    }

    #[test]
    fn subnet_matching_accepts_lan_and_ignores_host_only_vpn_masks() {
        let lan = LocalIpv4Iface {
            ip: Ipv4Addr::new(192, 168, 0, 239),
            mask: Ipv4Addr::new(255, 255, 255, 0),
            if_index: 17,
        };
        let tailscale = LocalIpv4Iface {
            ip: Ipv4Addr::new(100, 65, 37, 88),
            mask: Ipv4Addr::new(255, 255, 255, 255),
            if_index: 6,
        };
        assert!(lan.same_subnet(Ipv4Addr::new(192, 168, 0, 123)));
        assert!(!lan.same_subnet(Ipv4Addr::new(192, 168, 10, 90)));
        assert!(!tailscale.same_subnet(Ipv4Addr::new(100, 65, 37, 88)));
    }

    #[test]
    fn pair_tcp_relay_forwards_bytes_bidirectionally() {
        let echo = TcpListener::bind("127.0.0.1:0").expect("bind echo");
        let echo_addr = match echo.local_addr().unwrap() {
            SocketAddr::V4(v4) => v4,
            _ => unreachable!(),
        };
        let echo_thread = thread::spawn(move || {
            let (mut s, _) = echo.accept().expect("accept");
            let mut buf = [0u8; 16];
            let n = s.read(&mut buf).expect("read");
            s.write_all(&buf[..n]).expect("write");
        });

        let relay = PairTcpRelay::start(echo_addr).expect("start relay");
        let mut client = TcpStream::connect(relay.local_addr()).expect("connect relay");
        client.write_all(b"ping-adb").expect("send");
        let _ = client.shutdown(Shutdown::Write);
        let mut reply = String::new();
        client.read_to_string(&mut reply).expect("recv");
        drop(client);

        echo_thread.join().expect("echo join");
        let state = relay.finish();
        assert_eq!(reply, "ping-adb");
        assert!(state.attempted);
        assert!(state.connected);
        assert!(state.error_kind.is_none());
    }

    #[test]
    fn pair_tcp_relay_records_connection_refused_cleanly() {
        // Reserve and immediately release an ephemeral port so it refuses TCP SYN.
        let temp = TcpListener::bind("127.0.0.1:0").expect("bind temp");
        let unused_addr = match temp.local_addr().unwrap() {
            SocketAddr::V4(v4) => v4,
            _ => unreachable!(),
        };
        drop(temp);

        let relay = PairTcpRelay::start(unused_addr).expect("start relay");
        let mut client = TcpStream::connect(relay.local_addr()).expect("connect relay");
        let mut buf = [0u8; 8];
        let _ = client.read(&mut buf);
        drop(client);

        let state = relay.finish();
        assert!(state.attempted);
        assert!(!state.connected);
        assert_eq!(state.error_kind, Some(ErrorKind::ConnectionRefused));
        let msg = format_dial_error(&unused_addr.to_string(), *unused_addr.ip(), &state, true);
        assert!(msg.contains("Conexao recusada"));
    }

    #[test]
    fn pair_tcp_relay_finish_never_hangs_when_remote_holds_socket_open() {
        let hold = TcpListener::bind("127.0.0.1:0").expect("bind hold");
        let hold_addr = match hold.local_addr().unwrap() {
            SocketAddr::V4(v4) => v4,
            _ => unreachable!(),
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let holder = thread::spawn(move || {
            let (mut s, _) = hold.accept().expect("accept");
            let mut buf = [0u8; 8];
            let _ = s.read(&mut buf);
            let _ = s.write_all(b"ok");
            // Deliberately keep `s` open without sending FIN until test ends.
            let _ = rx.recv_timeout(Duration::from_secs(5));
        });

        let relay = PairTcpRelay::start(hold_addr).expect("start relay");
        let mut client = TcpStream::connect(relay.local_addr()).expect("connect relay");
        client.write_all(b"hi").expect("send");
        let mut reply = [0u8; 2];
        client.read_exact(&mut reply).expect("recv");
        assert_eq!(&reply, b"ok");
        // Client closes its end (`adb pair` finished), remote still holds TCP open!
        drop(client);

        let started = Instant::now();
        let state = relay.finish();
        assert!(started.elapsed() < Duration::from_secs(1), "finish() must not hang");
        assert!(state.connected);

        let _ = tx.send(());
        let _ = holder.join();
    }

    #[test]
    fn persistent_wifi_relay_can_be_stopped_by_local_addr_or_stale_ip() {
        let iface = LocalIpv4Iface {
            ip: Ipv4Addr::LOCALHOST,
            mask: Ipv4Addr::new(255, 0, 0, 0),
            if_index: 0,
        };
        let target_a = SocketAddrV4::new(Ipv4Addr::new(198, 51, 100, 77), 41111);
        let target_b = SocketAddrV4::new(Ipv4Addr::new(198, 51, 100, 77), 42222);

        let (local_a, _) = ensure_persistent_wifi_relay(target_a, iface).expect("relay a");
        let (local_b, _) = ensure_persistent_wifi_relay(target_b, iface).expect("relay b");
        assert_ne!(local_a, local_b);

        // Rotating port on the same IP retires the stale relay on target_a.
        let stale = stop_stale_relays_for_ip(*target_b.ip(), target_b);
        assert_eq!(stale, vec![local_a.clone()]);
        assert!(!stop_persistent_wifi_relay(&local_a));

        // Direct stop by local loopback address stops target_b.
        assert!(stop_persistent_wifi_relay(&local_b));
        assert!(!stop_persistent_wifi_relay(&local_b));
    }
}
