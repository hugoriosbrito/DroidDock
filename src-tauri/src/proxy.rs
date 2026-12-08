//! Local HTTP/HTTPS intercepting proxy for the Network inspector.
//!
//! Binds to loopback only, keeps every byte of captured traffic on this
//! machine, and reports honest status when the device refuses to trust the
//! generated CA.
//!
//! Design notes (the module tests are the executable contract):
//! * one `std::thread` per accepted connection, all shared state in process
//!   wide `static`s (`Mutex<Option<Arc<ProxyRuntime>>>`);
//! * plain HTTP is forwarded origin-form with a reconstructed `Host` header,
//!   while the response is streamed back to the client and captured;
//! * `CONNECT` is answered with `200 Connection Established` and then a REAL
//!   TLS handshake is performed as the server (`rustls::ServerConnection`)
//!   with a leaf certificate minted on the fly by `rcgen`, signed by the
//!   local CA;
//! * the decrypted request is forwarded upstream over a second TLS connection
//!   (`rustls::ClientConnection` + `webpki_roots`), and the decrypted response
//!   is relayed back and captured;
//! * failures are reported as failures: an honest 502 with a `tlsError` field,
//!   never a fabricated 200.

use chrono::Local;
use rcgen::{
    BasicConstraints, Certificate, CertificateParams, DistinguishedName, DnType,
    ExtendedKeyUsagePurpose, IsCa, KeyPair, KeyUsagePurpose, SerialNumber,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use rustls::{
    ClientConfig, ClientConnection, RootCertStore, ServerConfig, ServerConnection, StreamOwned,
};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

#[allow(dead_code)] // kept for the sibling mcp module
pub(crate) const NOT_IMPLEMENTED: &str = "not implemented yet";

/// Bounded capture ring buffer: the inspector only ever keeps the tail.
const MAX_ENTRIES: usize = 500;
/// Bodies larger than this are truncated in the capture, with a marker.
const MAX_BODY: usize = 256 * 1024;
/// Request/response heads larger than this are refused instead of buffered.
const MAX_HEAD: usize = 64 * 1024;
/// Socket deadline so one stalled peer cannot wedge a worker thread forever.
const IO_TIMEOUT: Duration = Duration::from_secs(20);
/// Deadline for the upstream TCP connect.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// The CA identity is baked into the trust anchor users install, so it must
/// stay stable across runs.
const CA_COMMON_NAME: &str = "DroidDock Proxy CA";
const CA_ORGANIZATION: &str = "DroidDock";
/// Deterministic serial + validity so the certificate regenerated on the next
/// start is byte-identical to the one already installed on the device.
const CA_SERIAL: [u8; 16] = [
    0x4d, 0x49, 0x54, 0x4d, 0x44, 0x44, 0x4f, 0x43, 0x4b, 0x43, 0x41, 0x30, 0x30, 0x30, 0x30, 0x31,
];

// --------------------------------------------------------------- shared state

static RUNTIME: Mutex<Option<Arc<ProxyRuntime>>> = Mutex::new(None);
static CA_CACHE: Mutex<Option<Arc<Ca>>> = Mutex::new(None);
/// Serialises CA creation so the certificate written to disk is always the one
/// the caller reports and the device installs.
static CA_CREATE_LOCK: Mutex<()> = Mutex::new(());
static STATE_DIR_OVERRIDE: Mutex<Option<PathBuf>> = Mutex::new(None);
/// Extra roots the upstream client trusts; used by the tests so the local TLS
/// origin does not need a publicly trusted certificate.
static UPSTREAM_ROOTS: Mutex<Option<Arc<RootCertStore>>> = Mutex::new(None);
static UPSTREAM_CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
/// Serial whose device trust store really does contain the CA (only set after
/// a verified root install).
static INSTALLED_SERIAL: Mutex<Option<String>> = Mutex::new(None);
/// Captures survive `proxy_stop` on purpose: stopping the listener must not
/// throw away the evidence the user is still inspecting.
static CAPTURE: OnceLock<Arc<Mutex<VecDeque<Entry>>>> = OnceLock::new();
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// Process-wide capture ring buffer, shared by every run of the listener.
fn capture() -> Arc<Mutex<VecDeque<Entry>>> {
    CAPTURE
        .get_or_init(|| Arc::new(Mutex::new(VecDeque::new())))
        .clone()
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Local root CA: the certificate is exported freely, the key stays here.
struct Ca {
    path: PathBuf,
    cert_der: Vec<u8>,
    fingerprint: String,
    key: KeyPair,
    cert: Certificate,
}

struct ProxyRuntime {
    port: u16,
    stop: Arc<AtomicBool>,
    entries: Arc<Mutex<VecDeque<Entry>>>,
    certs: Arc<MitmCerts>,
    /// Joined by `proxy_stop` so the listening socket is really closed.
    accept_thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

#[derive(Clone, Default)]
struct CapturedBody {
    bytes: Vec<u8>,
    dropped: usize,
}

impl CapturedBody {
    fn from_bytes(data: &[u8]) -> Self {
        let mut body = Self::default();
        body.push(data);
        body
    }

    fn push(&mut self, data: &[u8]) {
        let room = MAX_BODY.saturating_sub(self.bytes.len());
        let take = room.min(data.len());
        self.bytes.extend_from_slice(&data[..take]);
        self.dropped += data.len() - take;
    }

    fn total(&self) -> usize {
        self.bytes.len() + self.dropped
    }
}

#[derive(Clone)]
struct Entry {
    id: u64,
    method: String,
    url: String,
    host: String,
    scheme: String,
    status: u16,
    status_text: String,
    request_headers: Vec<(String, String)>,
    response_headers: Vec<(String, String)>,
    request_body: CapturedBody,
    response_body: CapturedBody,
    request_bytes: u64,
    response_bytes: u64,
    https: bool,
    /// Transport/TLS failure. Honest: never set on a successful exchange.
    tls_error: Option<String>,
    started_at: String,
    duration_ms: u64,
    body_compressed: bool,
}

// -------------------------------------------------------------------- SHA-256

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// Hand written SHA-256 (ring is not exposed through rustls and no extra
/// dependency is allowed). Unit tested against the NIST vectors.
fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for block in msg.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[4 * i],
                block[4 * i + 1],
                block[4 * i + 2],
                block[4 * i + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d) = (h[0], h[1], h[2], h[3]);
        let (mut e, mut f, mut g, mut hh) = (h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0u8; 32];
    for i in 0..8 {
        out[4 * i..4 * i + 4].copy_from_slice(&h[i].to_be_bytes());
    }
    out
}

/// `AA:BB:CC:...` uppercase colon separated SHA-256, the form every OS shows
/// in a certificate details dialog.
fn fingerprint(der: &[u8]) -> String {
    sha256(der)
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

// ------------------------------------------------------------------------- MD5
// Needed for OpenSSL's `subject_hash_old`, the Android hashed cacert name.
// (`openssl x509 -subject_hash_old` produced the unit test vector below.)

const MD5_S: [u32; 64] = [
    7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9,
    14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15,
    21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
];

const MD5_K: [u32; 64] = [
    0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
    0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
    0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
    0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
    0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
    0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
    0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
    0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
];

fn md5(data: &[u8]) -> [u8; 16] {
    let mut state: [u32; 4] = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    for block in msg.chunks(64) {
        let mut m = [0u32; 16];
        for i in 0..16 {
            m[i] = u32::from_le_bytes([
                block[4 * i],
                block[4 * i + 1],
                block[4 * i + 2],
                block[4 * i + 3],
            ]);
        }
        let (mut a, mut b, mut c, mut d) = (state[0], state[1], state[2], state[3]);
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | ((!b) & d), i),
                1 => ((d & b) | ((!d) & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | (!d)), (7 * i) % 16),
            };
            let tmp = d;
            d = c;
            c = b;
            let sum = a.wrapping_add(f).wrapping_add(MD5_K[i]).wrapping_add(m[g]);
            b = b.wrapping_add(sum.rotate_left(MD5_S[i]));
            a = tmp;
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
    }

    let mut out = [0u8; 16];
    for i in 0..4 {
        out[4 * i..4 * i + 4].copy_from_slice(&state[i].to_le_bytes());
    }
    out
}

// --------------------------------------------------------------- X.509 helpers

/// Minimal DER TLV reader: returns (tag, contents_start, contents_end).
fn tlv(data: &[u8], pos: &mut usize) -> Option<(u8, usize, usize)> {
    let start = *pos;
    let tag = *data.get(start)?;
    let mut p = start + 1;
    let first = *data.get(p)?;
    p += 1;
    let len = if first & 0x80 == 0 {
        first as usize
    } else {
        let n = (first & 0x7f) as usize;
        if n == 0 || n > 4 {
            return None;
        }
        let mut value = 0usize;
        for _ in 0..n {
            value = (value << 8) | *data.get(p)? as usize;
            p += 1;
        }
        value
    };
    let end = p.checked_add(len)?;
    if end > data.len() {
        return None;
    }
    *pos = end;
    Some((tag, p, end))
}

/// DER of the `subject` field (the whole `Name` element) of a DER certificate.
/// OpenSSL hashes exactly these bytes for `subject_hash_old`, so the
/// extraction has to be byte exact — hence the hand rolled TLV reader.
fn x509_subject_der(cert_der: &[u8]) -> Option<Vec<u8>> {
    let mut pos = 0usize;
    let (tag, start, end) = tlv(cert_der, &mut pos)?;
    if tag != 0x30 {
        return None;
    }
    let outer = &cert_der[start..end];

    let mut p = 0usize;
    let (tag, start, end) = tlv(outer, &mut p)?;
    if tag != 0x30 {
        return None;
    }
    let tbs = &outer[start..end];

    let mut q = 0usize;
    let (tag, _, end) = tlv(tbs, &mut q)?;
    if tag != 0xa0 {
        q = 0; // v1 certificate without the [0] EXPLICIT version
    } else {
        q = end;
    }
    // serialNumber, signature, issuer, validity
    for _ in 0..4 {
        let (_, _, end) = tlv(tbs, &mut q)?;
        q = end;
    }
    let subject_start = q;
    let (_, _, subject_end) = tlv(tbs, &mut q)?;
    Some(tbs[subject_start..subject_end].to_vec())
}

/// OpenSSL `X509_NAME_hash_old`: MD5 over the DER of the subject name, read as
/// a little endian u32 and printed as `%08x` — i.e. the first four digest
/// bytes reversed, lowercased. This is the name Android expects under
/// `/system/etc/security/cacerts/<hash>.0`.
fn subject_hash_old(cert_der: &[u8]) -> Option<String> {
    let subject = x509_subject_der(cert_der)?;
    Some(subject_hash_old_from_name_der(&subject))
}

fn subject_hash_old_from_name_der(subject_der: &[u8]) -> String {
    let digest = md5(subject_der);
    let mut out = String::with_capacity(8);
    for byte in digest[..4].iter().rev() {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

// ------------------------------------------------------------------- CA life

/// Directory holding `ca.pem` / `ca.key.pem`. Never the bundled scrcpy folder.
fn state_dir() -> PathBuf {
    if let Some(dir) = lock(&STATE_DIR_OVERRIDE).clone() {
        return dir;
    }
    if let Ok(dir) = std::env::var("DROIDDOCK_PROXY_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    // A test run must never read or write the CA the user's app installed on a
    // device, so the suite gets a directory of its own instead of the real one.
    #[cfg(test)]
    let dir = std::env::temp_dir().join(format!("droiddock-test-ca-{}", std::process::id()));
    #[cfg(not(test))]
    let dir = std::env::var("LOCALAPPDATA")
        .ok()
        .filter(|local| !local.trim().is_empty())
        .map(|local| PathBuf::from(local).join("DroidDock").join("proxy"))
        .unwrap_or_else(|| std::env::temp_dir().join("DroidDock-proxy"));
    dir
}

/// Deterministic CA parameters: the same key on disk always yields the same
/// DER, so the fingerprint we report matches the file the device installed.
fn ca_params() -> CertificateParams {
    let mut params = CertificateParams::default();
    params.distinguished_name = DistinguishedName::new();
    params
        .distinguished_name
        .push(DnType::CommonName, CA_COMMON_NAME);
    params
        .distinguished_name
        .push(DnType::OrganizationName, CA_ORGANIZATION);
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![
        KeyUsagePurpose::DigitalSignature,
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::CrlSign,
    ];
    params.not_before = rcgen::date_time_ymd(2024, 1, 1);
    params.not_after = rcgen::date_time_ymd(2036, 1, 1);
    params.serial_number = Some(SerialNumber::from_slice(&CA_SERIAL));
    params.use_authority_key_identifier_extension = true;
    params
}

fn load_or_create_ca() -> Result<Ca, String> {
    // Serialised on purpose: two callers can reach the CA at the same moment (the
    // listener starting while an MCP tool asks for the certificate), and each of
    // them signs a certificate when the stored one does not match the key. Letting
    // them interleave would leave the file on disk carrying one signature while
    // the caller reported another, so the fingerprint the user sees could stop
    // matching the certificate the device installs.
    let _creating = lock(&CA_CREATE_LOCK);
    let dir = state_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("nao foi possivel criar {}: {e}", dir.display()))?;
    let cert_path = dir.join("ca.pem");
    let key_path = dir.join("ca.key.pem");

    let key = if key_path.exists() {
        let pem = fs::read_to_string(&key_path)
            .map_err(|e| format!("nao foi possivel ler {}: {e}", key_path.display()))?;
        KeyPair::from_pem(&pem)
            .map_err(|e| format!("chave da CA invalida em {}: {e}", key_path.display()))?
    } else {
        let key = KeyPair::generate().map_err(|e| format!("geracao da chave da CA: {e}"))?;
        fs::write(&key_path, key.serialize_pem())
            .map_err(|e| format!("nao foi possivel gravar {}: {e}", key_path.display()))?;
        key
    };

    let cert = ca_params()
        .self_signed(&key)
        .map_err(|e| format!("geracao do certificado da CA: {e}"))?;

    // The certificate stored on disk is the single identity of this CA: it is what
    // the device installs, what the fingerprint reports and what the MITM chain
    // carries. ECDSA signatures are randomised, so re-signing the same key with
    // the same parameters yields a different DER (and fingerprint) on every
    // launch; reloading the stored certificate keeps the CA the user trusted
    // stable across restarts. `cert` is kept only as the issuer for the leaf
    // certificates, and `signed_by` reads nothing but the subject, the key usages
    // and the key identifier from it, all derived from this same key.
    let existing = fs::read_to_string(&cert_path).ok();
    let cert_der = match existing.as_deref().and_then(cert_pem_der) {
        Some(der) if cert_der_matches_key(&der, &key) => der,
        _ => {
            fs::write(&cert_path, cert.pem())
                .map_err(|e| format!("nao foi possivel gravar {}: {e}", cert_path.display()))?;
            cert.der().to_vec()
        }
    };
    let fingerprint = fingerprint(&cert_der);

    Ok(Ca {
        path: cert_path,
        cert_der,
        fingerprint,
        key,
        cert,
    })
}

/// Decodes the DER bytes of a PEM certificate. Only `ca.pem` is ever read here, so
/// a foreign or truncated file simply yields `None` and the CA is regenerated.
fn cert_pem_der(pem: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    let mut body = String::new();
    let mut inside = false;
    for line in pem.lines() {
        if line.starts_with("-----BEGIN") {
            inside = true;
            continue;
        }
        if line.starts_with("-----END") {
            inside = false;
            continue;
        }
        if inside {
            body.push_str(line.trim());
        }
    }
    if body.is_empty() {
        return None;
    }
    base64::engine::general_purpose::STANDARD.decode(body).ok()
}

/// True when `der` is a certificate for the public half of `key`. A certificate
/// embeds its SubjectPublicKeyInfo verbatim, so a byte search is enough to tell
/// "this file belongs to my key" from "this file is stale".
fn cert_der_matches_key(der: &[u8], key: &KeyPair) -> bool {
    let spki = key.public_key_der();
    if spki.is_empty() || spki.len() > der.len() {
        return false;
    }
    der.windows(spki.len()).any(|window| window == spki.as_slice())
}

/// A stopped proxy closes its listener within one poll interval, and a client that
/// is still finishing a keep-alive request can hold the loopback port a moment
/// longer, so the bind is retried briefly instead of failing the Start that
/// follows a Stop. A port owned by another program still reports its real error.
fn bind_loopback(port: u16) -> Result<TcpListener, String> {
    let mut last = String::new();
    for attempt in 0..10u32 {
        match TcpListener::bind(("127.0.0.1", port)) {
            Ok(listener) => return Ok(listener),
            Err(err) => {
                last = err.to_string();
                if attempt < 9 {
                    std::thread::sleep(Duration::from_millis(120));
                }
            }
        }
    }
    Err(format!("nao foi possivel abrir 127.0.0.1:{port}: {last}"))
}

/// The CA is created on first use and then cached for the process lifetime.
fn ca() -> Result<Arc<Ca>, String> {
    if let Some(existing) = lock(&CA_CACHE).clone() {
        return Ok(existing);
    }
    let created = Arc::new(load_or_create_ca()?);
    *lock(&CA_CACHE) = Some(created.clone());
    Ok(created)
}

/// Only used by the tests, so they never touch `%LOCALAPPDATA%`.
#[allow(dead_code)] // test-only hook
pub(crate) fn set_state_dir_for_tests(dir: PathBuf) {
    *lock(&STATE_DIR_OVERRIDE) = Some(dir);
    *lock(&CA_CACHE) = None;
}

/// Only used by the tests: trust a locally generated TLS origin.
#[allow(dead_code)] // test-only hook
pub(crate) fn set_upstream_roots_for_tests(roots: RootCertStore) {
    *lock(&UPSTREAM_ROOTS) = Some(Arc::new(roots));
}

#[allow(dead_code)] // part of the module surface used by mcp.rs
pub(crate) fn ca_pem_path() -> Option<PathBuf> {
    if let Some(existing) = lock(&CA_CACHE).clone() {
        return Some(existing.path.clone());
    }
    let candidate = state_dir().join("ca.pem");
    candidate.exists().then_some(candidate)
}

/// Reads existing CA metadata from `CA_CACHE` or an already-generated `ca.pem` on disk
/// WITHOUT creating directories or generating ECDSA keys when `proxy_status` runs cold.
fn peek_existing_ca_info() -> (String, String) {
    if let Some(existing) = lock(&CA_CACHE).clone() {
        return (existing.path.display().to_string(), existing.fingerprint.clone());
    }
    let cert_path = state_dir().join("ca.pem");
    if let Ok(pem) = fs::read_to_string(&cert_path) {
        if let Some(der) = cert_pem_der(&pem) {
            return (cert_path.display().to_string(), fingerprint(&der));
        }
    }
    (String::new(), String::new())
}

// ------------------------------------------------------------------ rustls

static CRYPTO_PROVIDER: OnceLock<Arc<rustls::crypto::CryptoProvider>> = OnceLock::new();

fn crypto_provider() -> Arc<rustls::crypto::CryptoProvider> {
    CRYPTO_PROVIDER
        .get_or_init(|| Arc::new(rustls::crypto::ring::default_provider()))
        .clone()
}

fn upstream_client_config() -> Result<Arc<ClientConfig>, String> {
    if let Some(roots) = lock(&UPSTREAM_ROOTS).clone() {
        return build_client_config((*roots).clone());
    }
    if let Some(config) = UPSTREAM_CONFIG.get() {
        return Ok(config.clone());
    }
    let store = RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    let config = build_client_config(store)?;
    let _ = UPSTREAM_CONFIG.set(config.clone());
    Ok(config)
}

fn build_client_config(roots: RootCertStore) -> Result<Arc<ClientConfig>, String> {
    let config = ClientConfig::builder_with_provider(crypto_provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("versoes TLS do cliente: {e}"))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

fn build_server_config(resolver: Arc<dyn ResolvesServerCert>) -> Result<Arc<ServerConfig>, String> {
    let config = ServerConfig::builder_with_provider(crypto_provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("versoes TLS do servidor: {e}"))?
        .with_no_client_auth()
        .with_cert_resolver(resolver);
    Ok(Arc::new(config))
}

/// Per host leaf certificates & cached `Arc<ServerConfig>`, minted on the fly and signed by the local CA.
struct MitmCerts {
    ca: Arc<Ca>,
    cache: Mutex<HashMap<String, Arc<CertifiedKey>>>,
    server_configs: Mutex<HashMap<String, Arc<ServerConfig>>>,
}

impl MitmCerts {
    fn new(ca: Arc<Ca>) -> Self {
        Self {
            ca,
            cache: Mutex::new(HashMap::new()),
            server_configs: Mutex::new(HashMap::new()),
        }
    }

    fn server_config_for(self: &Arc<Self>, fallback_host: &str) -> Result<Arc<ServerConfig>, String> {
        if let Some(hit) = lock(&self.server_configs).get(fallback_host) {
            return Ok(hit.clone());
        }
        let resolver = Arc::new(MitmResolver::new(Arc::clone(self), fallback_host.to_owned()));
        let built = build_server_config(resolver)?;
        let mut guard = lock(&self.server_configs);
        if guard.len() >= 256 {
            guard.clear();
        }
        guard.insert(fallback_host.to_owned(), built.clone());
        Ok(built)
    }

    fn certified_key(&self, host: &str) -> Result<Arc<CertifiedKey>, String> {
        if let Some(hit) = lock(&self.cache).get(host) {
            return Ok(hit.clone());
        }
        let mut params = CertificateParams::new(vec![host.to_owned()])
            .map_err(|e| format!("SAN invalido para {host}: {e}"))?;
        params.distinguished_name = DistinguishedName::new();
        params.distinguished_name.push(DnType::CommonName, host);
        params.is_ca = IsCa::NoCa;
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        params.not_before = rcgen::date_time_ymd(2024, 1, 1);
        params.not_after = rcgen::date_time_ymd(2036, 1, 1);

        let key = KeyPair::generate().map_err(|e| format!("chave do certificado {host}: {e}"))?;
        let cert = params
            .signed_by(&key, &self.ca.cert, &self.ca.key)
            .map_err(|e| format!("assinatura do certificado {host}: {e}"))?;
        let signing = rustls::crypto::ring::sign::any_ecdsa_type(&PrivateKeyDer::Pkcs8(
            PrivatePkcs8KeyDer::from(key.serialize_der()),
        ))
        .map_err(|e| format!("chave de assinatura para {host}: {e}"))?;

        let chain = vec![cert.der().clone(), CertificateDer::from(self.ca.cert_der.clone())];
        let certified = Arc::new(CertifiedKey::new(chain, signing));
        let mut guard = lock(&self.cache);
        if guard.len() >= 512 {
            guard.clear();
        }
        guard.insert(host.to_owned(), certified.clone());
        Ok(certified)
    }
}

/// Serves the per-host certificate using SNI when present or the CONNECT authority host.
struct MitmResolver {
    certs: Arc<MitmCerts>,
    fallback: String,
}

impl MitmResolver {
    fn new(certs: Arc<MitmCerts>, fallback: String) -> Self {
        Self { certs, fallback }
    }
}

impl fmt::Debug for MitmResolver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MitmResolver")
            .field("fallback", &self.fallback)
            .finish()
    }
}

impl ResolvesServerCert for MitmResolver {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let host = hello.server_name().unwrap_or(self.fallback.as_str());
        match self.certs.certified_key(host) {
            Ok(key) => Some(key),
            Err(err) => {
                eprintln!("[proxy] certificado para {host}: {err}");
                None
            }
        }
    }
}

// -------------------------------------------------------------- HTTP parsing

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Framing {
    None,
    Length(u64),
    Chunked,
    Eof,
}

struct RequestHead {
    method: String,
    target: String,
    version: String,
    headers: Vec<(String, String)>,
    wire_len: u64,
}

impl RequestHead {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

fn header_of<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn read_line_bytes<R: BufRead + ?Sized>(reader: &mut R, buf: &mut Vec<u8>) -> Result<usize, String> {
    buf.clear();
    reader.read_until(b'\n', buf).map_err(|e| format!("falha de leitura: {e}"))
}

fn read_head<R: BufRead + ?Sized>(reader: &mut R) -> Result<Option<RequestHead>, String> {
    let mut buf = Vec::new();
    let mut wire = 0usize;
    loop {
        let read = read_line_bytes(reader, &mut buf)?;
        if read == 0 {
            return Ok(None);
        }
        wire += read;
        if wire > MAX_HEAD {
            return Err("cabecalho de requisicao maior que 64 KiB".to_owned());
        }
        let line = String::from_utf8_lossy(&buf).into_owned();
        let line = line.trim_end_matches(['\r', '\n']);
        if line.trim().is_empty() {
            continue; // tolerate stray CRLF between pipelined requests
        }
        let parts: Vec<&str> = line.split(' ').filter(|p| !p.is_empty()).collect();
        if parts.len() < 2 {
            return Err(format!("linha de requisicao invalida: {line}"));
        }
        let method = parts[0].to_owned();
        let target = parts[1].to_owned();
        let version = parts.get(2).copied().unwrap_or("HTTP/1.1").to_owned();

        let mut headers = Vec::new();
        loop {
            let read = read_line_bytes(reader, &mut buf)?;
            if read == 0 {
                break;
            }
            wire += read;
            if wire > MAX_HEAD {
                return Err("cabecalho de requisicao maior que 64 KiB".to_owned());
            }
            let raw = String::from_utf8_lossy(&buf).into_owned();
            let header_line = raw.trim_end_matches(['\r', '\n']);
            if header_line.is_empty() {
                break;
            }
            if let Some((name, value)) = header_line.split_once(':') {
                headers.push((name.trim().to_owned(), value.trim().to_owned()));
            }
        }
        return Ok(Some(RequestHead { method, target, version, headers, wire_len: wire as u64 }));
    }
}

fn read_response_head<R: BufRead + ?Sized>(
    reader: &mut R,
) -> Result<Option<(u16, String, Vec<(String, String)>)>, String> {
    let mut buf = Vec::new();
    let mut wire = 0usize;
    loop {
        let read = read_line_bytes(reader, &mut buf)?;
        if read == 0 {
            return Ok(None);
        }
        wire += read;
        if wire > MAX_HEAD {
            return Err("cabecalho de resposta maior que 64 KiB".to_owned());
        }
        let raw = String::from_utf8_lossy(&buf).into_owned();
        let line = raw.trim_end_matches(['\r', '\n']);
        if line.trim().is_empty() {
            continue;
        }
        let mut parts = line.splitn(3, ' ');
        let version = parts.next().unwrap_or("HTTP/1.1");
        if !version.to_ascii_uppercase().starts_with("HTTP/") {
            return Err(format!("status line invalida do upstream: {line}"));
        }
        let code: u16 = parts
            .next()
            .and_then(|c| c.trim().parse().ok())
            .ok_or_else(|| format!("status line invalida do upstream: {line}"))?;
        let reason_raw = parts.next().unwrap_or("").trim().to_owned();

        let mut headers = Vec::new();
        loop {
            let read = read_line_bytes(reader, &mut buf)?;
            if read == 0 {
                break;
            }
            wire += read;
            if wire > MAX_HEAD {
                return Err("cabecalho de resposta maior que 64 KiB".to_owned());
            }
            let raw = String::from_utf8_lossy(&buf).into_owned();
            let header_line = raw.trim_end_matches(['\r', '\n']);
            if header_line.is_empty() {
                break;
            }
            if let Some((name, value)) = header_line.split_once(':') {
                headers.push((name.trim().to_owned(), value.trim().to_owned()));
            }
        }

        if (100..200).contains(&code) {
            continue; // interim response, keep waiting for the real one
        }
        let reason = if reason_raw.is_empty() {
            status_reason(code).to_owned()
        } else {
            reason_raw
        };
        return Ok(Some((code, reason, headers)));
    }
}

fn status_reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        206 => "Partial Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        409 => "Conflict",
        410 => "Gone",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "",
    }
}

fn read_chunk_size<R: BufRead + ?Sized>(reader: &mut R) -> Result<Option<usize>, String> {
    let mut line = Vec::new();
    loop {
        let read = read_line_bytes(reader, &mut line)?;
        if read == 0 {
            return Err("corpo chunked interrompido".to_owned());
        }
        let raw = String::from_utf8_lossy(&line).into_owned();
        let text = raw.trim_end_matches(['\r', '\n']).trim();
        if text.is_empty() {
            continue;
        }
        let size_part = text.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_part, 16)
            .map_err(|_| format!("tamanho de chunk invalido: {text}"))?;
        if size == 0 {
            // consume optional trailers up to the final empty line
            loop {
                let read = read_line_bytes(reader, &mut line)?;
                if read == 0 {
                    break;
                }
                let raw = String::from_utf8_lossy(&line).into_owned();
                if raw.trim_end_matches(['\r', '\n']).is_empty() {
                    break;
                }
            }
            return Ok(None);
        }
        return Ok(Some(size));
    }
}

fn request_framing(head: &RequestHead) -> Framing {
    if let Some(te) = head.header("transfer-encoding") {
        if te.to_ascii_lowercase().contains("chunked") {
            return Framing::Chunked;
        }
    }
    if let Some(cl) = head.header("content-length") {
        if let Ok(n) = cl.trim().parse::<u64>() {
            return Framing::Length(n);
        }
    }
    Framing::None
}

fn response_framing(method: &str, status: u16, headers: &[(String, String)]) -> Framing {
    if method.eq_ignore_ascii_case("HEAD")
        || status == 204
        || status == 304
        || (100..200).contains(&status)
    {
        return Framing::None;
    }
    if let Some(te) = header_of(headers, "transfer-encoding") {
        if te.to_ascii_lowercase().contains("chunked") {
            return Framing::Chunked;
        }
    }
    if let Some(cl) = header_of(headers, "content-length") {
        if let Ok(n) = cl.trim().parse::<u64>() {
            return Framing::Length(n);
        }
    }
    Framing::Eof
}

fn wants_close(head: &RequestHead) -> bool {
    let connection = head.header("connection").map(|v| v.to_ascii_lowercase());
    if head.version.eq_ignore_ascii_case("HTTP/1.0") {
        return !connection.map(|v| v.contains("keep-alive")).unwrap_or(false);
    }
    connection.map(|v| v.contains("close")).unwrap_or(false)
}

// ------------------------------------------------------------- body streaming

/// Reads the request body from the client, forwards it upstream and captures a
/// bounded copy. Chunked bodies are decoded for the capture but re-framed on
/// the wire, so the upstream still receives a valid chunked body.
fn forward_request_body<C, U>(
    client: &mut C,
    up: &mut U,
    framing: &Framing,
) -> Result<(CapturedBody, u64), String>
where
    C: BufRead + ?Sized,
    U: Write + ?Sized,
{
    let mut body = CapturedBody::default();
    let mut wire = 0u64;
    let mut buf = [0u8; 16 * 1024];
    match framing {
        Framing::None => {}
        Framing::Length(total) => {
            let mut remaining = *total;
            while remaining > 0 {
                let want = remaining.min(buf.len() as u64) as usize;
                let read = client
                    .read(&mut buf[..want])
                    .map_err(|e| format!("corpo da requisicao: {e}"))?;
                if read == 0 {
                    return Err("cliente fechou antes de enviar o corpo completo".to_owned());
                }
                up.write_all(&buf[..read])
                    .map_err(|e| format!("envio do corpo ao upstream: {e}"))?;
                body.push(&buf[..read]);
                wire += read as u64;
                remaining -= read as u64;
            }
        }
        Framing::Chunked => loop {
            match read_chunk_size(client)? {
                None => {
                    up.write_all(b"0\r\n\r\n").map_err(|e| format!("fim do corpo chunked: {e}"))?;
                    wire += 5;
                    break;
                }
                Some(size) => {
                    let header = format!("{size:x}\r\n");
                    up.write_all(header.as_bytes())
                        .map_err(|e| format!("cabecalho de chunk: {e}"))?;
                    wire += header.len() as u64;
                    let mut remaining = size;
                    while remaining > 0 {
                        let want = remaining.min(buf.len());
                        client
                            .read_exact(&mut buf[..want])
                            .map_err(|e| format!("dados de chunk: {e}"))?;
                        up.write_all(&buf[..want]).map_err(|e| format!("envio de chunk: {e}"))?;
                        body.push(&buf[..want]);
                        wire += want as u64;
                        remaining -= want;
                    }
                    let mut crlf = [0u8; 2];
                    client.read_exact(&mut crlf).map_err(|e| format!("fim de chunk: {e}"))?;
                    up.write_all(b"\r\n").map_err(|e| format!("fim de chunk: {e}"))?;
                    wire += 2;
                }
            }
        },
        Framing::Eof => {
            // A request body can never be delimited by EOF; nothing to read.
        }
    }
    Ok((body, wire))
}

/// Streams the upstream response body to the client while capturing it.
fn relay_response_body<U, C>(
    up: &mut U,
    client: &mut C,
    framing: &Framing,
) -> Result<(CapturedBody, u64), String>
where
    U: BufRead + ?Sized,
    C: Write + ?Sized,
{
    let mut body = CapturedBody::default();
    let mut wire = 0u64;
    let mut buf = [0u8; 16 * 1024];
    match framing {
        Framing::None => {}
        Framing::Length(total) => {
            let mut remaining = *total;
            while remaining > 0 {
                let want = remaining.min(buf.len() as u64) as usize;
                let read = up.read(&mut buf[..want]).map_err(|e| format!("corpo da resposta: {e}"))?;
                if read == 0 {
                    return Err("upstream fechou antes do corpo completo".to_owned());
                }
                client
                    .write_all(&buf[..read])
                    .map_err(|e| format!("envio da resposta ao cliente: {e}"))?;
                body.push(&buf[..read]);
                wire += read as u64;
                remaining -= read as u64;
            }
        }
        Framing::Chunked => loop {
            match read_chunk_size(up)? {
                None => {
                    client
                        .write_all(b"0\r\n\r\n")
                        .map_err(|e| format!("fim do corpo chunked: {e}"))?;
                    wire += 5;
                    break;
                }
                Some(size) => {
                    let header = format!("{size:x}\r\n");
                    client
                        .write_all(header.as_bytes())
                        .map_err(|e| format!("cabecalho de chunk: {e}"))?;
                    wire += header.len() as u64;
                    let mut remaining = size;
                    while remaining > 0 {
                        let want = remaining.min(buf.len());
                        up.read_exact(&mut buf[..want])
                            .map_err(|e| format!("dados de chunk: {e}"))?;
                        client
                            .write_all(&buf[..want])
                            .map_err(|e| format!("envio de chunk: {e}"))?;
                        body.push(&buf[..want]);
                        wire += want as u64;
                        remaining -= want;
                    }
                    let mut crlf = [0u8; 2];
                    up.read_exact(&mut crlf).map_err(|e| format!("fim de chunk: {e}"))?;
                    client.write_all(b"\r\n").map_err(|e| format!("fim de chunk: {e}"))?;
                    wire += 2;
                }
            }
        },
        Framing::Eof => loop {
            let read = up.read(&mut buf).map_err(|e| format!("corpo da resposta: {e}"))?;
            if read == 0 {
                break;
            }
            client
                .write_all(&buf[..read])
                .map_err(|e| format!("envio da resposta ao cliente: {e}"))?;
            body.push(&buf[..read]);
            wire += read as u64;
        },
    }
    Ok((body, wire))
}

// ---------------------------------------------------------------- targeting

struct Target {
    scheme: String,
    host: String,
    port: u16,
    origin: String,
    url: String,
    https: bool,
}

fn split_absolute(target: &str) -> Option<(String, String)> {
    let lower = target.to_ascii_lowercase();
    for scheme in ["https://", "http://"] {
        if lower.starts_with(scheme) {
            return Some((
                scheme.trim_end_matches("://").to_owned(),
                target[scheme.len()..].to_owned(),
            ));
        }
    }
    None
}

fn split_authority(authority: &str, default_port: u16) -> (String, u16) {
    let value = authority.trim();
    if let Some(rest) = value.strip_prefix('[') {
        if let Some((host, tail)) = rest.split_once(']') {
            let port = tail
                .strip_prefix(':')
                .and_then(|p| p.trim().parse::<u16>().ok())
                .unwrap_or(default_port);
            return (host.to_owned(), port);
        }
    }
    match value.rsplit_once(':') {
        Some((host, port))
            if !host.contains(':')
                && !port.is_empty()
                && port.chars().all(|c| c.is_ascii_digit()) =>
        {
            (host.to_owned(), port.parse::<u16>().unwrap_or(default_port))
        }
        _ => (value.to_owned(), default_port),
    }
}

fn url_authority(host: &str, port: u16, scheme: &str) -> String {
    let default = if scheme == "https" { 443 } else { 80 };
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    if port == default {
        host
    } else {
        format!("{host}:{port}")
    }
}

fn resolve_target(
    head: &RequestHead,
    https: bool,
    tunnel_host: &str,
    tunnel_port: u16,
) -> Result<Target, String> {
    let target = head.target.trim();
    let (scheme, authority, origin) = if let Some((scheme, rest)) = split_absolute(target) {
        match rest.find('/') {
            Some(idx) => (scheme, rest[..idx].to_owned(), rest[idx..].to_owned()),
            None => {
                let origin = "/".to_owned();
                (scheme, rest, origin)
            }
        }
    } else {
        let scheme = if https { "https" } else { "http" }.to_owned();
        let authority = if https {
            format!("{tunnel_host}:{tunnel_port}")
        } else {
            match head.header("host") {
                Some(host) => host.to_owned(),
                None => {
                    return Err("requisicao HTTP sem cabecalho Host e sem alvo absoluto".to_owned())
                }
            }
        };
        let origin = if target.starts_with('/') {
            target.to_owned()
        } else {
            format!("/{target}")
        };
        (scheme, authority, origin)
    };

    let default_port = if scheme == "https" { 443 } else { 80 };
    let (host, port) = split_authority(&authority, default_port);
    if host.is_empty() {
        return Err(format!("alvo sem host: {}", head.target));
    }
    let url = format!("{}://{}{}", scheme, url_authority(&host, port, &scheme), origin);
    let https = scheme == "https";
    Ok(Target { scheme, host, port, origin, url, https })
}

fn build_forward_head(head: &RequestHead, target: &Target) -> Vec<u8> {
    let mut out = format!("{} {} HTTP/1.1\r\n", head.method, target.origin).into_bytes();
    let mut has_host = false;
    for (name, value) in &head.headers {
        let lower = name.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "proxy-connection"
                | "proxy-authorization"
                | "proxy-authenticate"
                | "connection"
                | "keep-alive"
                | "expect"
                | "upgrade"
        ) {
            continue;
        }
        if lower == "host" {
            has_host = true;
        }
        out.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
    }
    if !has_host {
        let authority = url_authority(&target.host, target.port, &target.scheme);
        out.extend_from_slice(format!("Host: {authority}\r\n").as_bytes());
    }
    // One upstream socket per request: ask the origin to close it so the
    // response framing (Content-Length / chunked / EOF) is always unambiguous.
    out.extend_from_slice(b"Connection: close\r\n\r\n");
    out
}

// ------------------------------------------------------------------ upstream

fn connect_tcp(host: &str, port: u16) -> Result<TcpStream, String> {
    let addrs = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("resolucao de {host}: {e}"))?
        .collect::<Vec<_>>();
    if addrs.is_empty() {
        return Err(format!("nenhum endereco encontrado para {host}"));
    }
    let mut last = String::new();
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
            Ok(socket) => {
                let _ = socket.set_read_timeout(Some(IO_TIMEOUT));
                let _ = socket.set_write_timeout(Some(IO_TIMEOUT));
                let _ = socket.set_nodelay(true);
                return Ok(socket);
            }
            Err(err) => last = format!("{addr}: {err}"),
        }
    }
    Err(last)
}

enum Upstream {
    Plain(BufferedSocket),
    Tls(StreamOwned<ClientConnection, TcpStream>),
}

fn connect_upstream(target: &Target) -> Result<Upstream, String> {
    let socket = connect_tcp(&target.host, target.port)?;
    if !target.https {
        return Ok(Upstream::Plain(
            BufferedSocket::new(socket).map_err(|e| format!("socket do upstream: {e}"))?,
        ));
    }
    let config = upstream_client_config()?;
    let name = ServerName::try_from(target.host.clone())
        .map_err(|e| format!("nome de servidor invalido '{}': {e}", target.host))?;
    let conn = ClientConnection::new(config, name)
        .map_err(|e| format!("cliente TLS para {}: {e}", target.host))?;
    let mut tls = StreamOwned::new(conn, socket);
    // Deterministic failure point: complete the upstream handshake now, so a
    // failure is captured honestly instead of half way through a response.
    tls.conn
        .complete_io(&mut tls.sock)
        .map_err(|e| format!("handshake TLS com {}:{} falhou: {e}", target.host, target.port))?;
    Ok(Upstream::Tls(tls))
}

struct Exchange {
    status: u16,
    status_text: String,
    response_headers: Vec<(String, String)>,
    response_body: CapturedBody,
    response_bytes: u64,
    request_body: CapturedBody,
    request_bytes: u64,
    error: Option<String>,
    close: bool,
}

fn exchange<C, U>(client: &mut C, up: &mut U, head: &RequestHead, out_head: &[u8]) -> Exchange
where
    C: BufRead + Write + ?Sized,
    U: BufRead + Write + ?Sized,
{
    let mut result = Exchange {
        status: 0,
        status_text: String::new(),
        response_headers: Vec::new(),
        response_body: CapturedBody::default(),
        response_bytes: 0,
        request_body: CapturedBody::default(),
        request_bytes: head.wire_len,
        error: None,
        close: true,
    };

    if let Err(err) = up.write_all(out_head) {
        result.error = Some(format!("envio do cabecalho ao upstream: {err}"));
        return result;
    }
    match forward_request_body(client, up, &request_framing(head)) {
        Ok((body, wire)) => {
            result.request_body = body;
            result.request_bytes += wire;
        }
        Err(err) => {
            result.error = Some(err);
            return result;
        }
    }
    if let Err(err) = up.flush() {
        result.error = Some(format!("flush para o upstream: {err}"));
        return result;
    }

    let (status, status_text, response_headers) = match read_response_head(up) {
        Ok(Some(value)) => value,
        Ok(None) => {
            result.error = Some("upstream fechou a conexao sem responder".to_owned());
            return result;
        }
        Err(err) => {
            result.error = Some(err);
            return result;
        }
    };
    result.status = status;
    result.status_text = status_text;
    result.response_headers = response_headers;

    let framing = response_framing(&head.method, status, &result.response_headers);
    let close = matches!(framing, Framing::Eof) || wants_close(head);
    result.close = close;

    let status_text = if result.status_text.trim().is_empty() {
        status_reason(status).to_owned()
    } else {
        result.status_text.clone()
    };
    let mut out = format!("HTTP/1.1 {status} {status_text}\r\n").into_bytes();
    for (name, value) in &result.response_headers {
        let lower = name.to_ascii_lowercase();
        if matches!(lower.as_str(), "connection" | "proxy-connection" | "keep-alive") {
            continue;
        }
        out.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
    }
    out.extend_from_slice(if close {
        b"Connection: close\r\n".as_slice()
    } else {
        b"Connection: keep-alive\r\n".as_slice()
    });
    out.extend_from_slice(b"\r\n");

    if let Err(err) = client.write_all(&out) {
        result.error = Some(format!("resposta ao cliente: {err}"));
        return result;
    }
    result.response_bytes = out.len() as u64;
    match relay_response_body(up, client, &framing) {
        Ok((body, wire)) => {
            result.response_body = body;
            result.response_bytes += wire;
            if let Err(err) = client.flush() {
                result.error = Some(format!("flush para o cliente: {err}"));
            }
        }
        Err(err) => result.error = Some(err),
    }
    result
}

fn is_compressed(headers: &[(String, String)]) -> bool {
    header_of(headers, "content-encoding")
        .map(|value| {
            let value = value.to_ascii_lowercase();
            !value.trim().is_empty() && value.trim() != "identity"
        })
        .unwrap_or(false)
}

fn write_gateway_error<C: Write + ?Sized>(client: &mut C, message: &str) -> Result<u64, String> {
    let body = format!("DroidDock: {message}\n");
    let head = format!(
        "HTTP/1.1 502 Bad Gateway\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    client.write_all(head.as_bytes()).map_err(|e| e.to_string())?;
    client.write_all(body.as_bytes()).map_err(|e| e.to_string())?;
    client.flush().map_err(|e| e.to_string())?;
    Ok((head.len() + body.len()) as u64)
}

fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::SeqCst)
}

fn push_entry(runtime: &ProxyRuntime, entry: Entry) {
    let mut entries = lock(&runtime.entries);
    entries.push_back(entry);
    while entries.len() > MAX_ENTRIES {
        entries.pop_front();
    }
}

fn error_entry(
    method: &str,
    url: String,
    host: &str,
    scheme: &str,
    message: &str,
) -> Entry {
    Entry {
        id: next_id(),
        method: method.to_owned(),
        url,
        host: host.to_owned(),
        scheme: scheme.to_owned(),
        status: 0,
        status_text: String::new(),
        request_headers: Vec::new(),
        response_headers: Vec::new(),
        request_body: CapturedBody::default(),
        response_body: CapturedBody::default(),
        request_bytes: 0,
        response_bytes: 0,
        https: scheme == "https",
        tls_error: Some(message.to_owned()),
        started_at: Local::now().to_rfc3339(),
        duration_ms: 0,
        body_compressed: false,
    }
}

// ------------------------------------------------------------------ serving

/// Handles one request (plus its body) on an already parsed stream. Returns
/// `Ok(true)` when the connection can be reused for another request.
fn serve_http<C: BufRead + Write + ?Sized>(
    runtime: &ProxyRuntime,
    client: &mut C,
    head: &RequestHead,
    https: bool,
    tunnel_host: &str,
    tunnel_port: u16,
) -> Result<bool, String> {
    let started = Instant::now();
    let started_at = Local::now().to_rfc3339();
    let target = match resolve_target(head, https, tunnel_host, tunnel_port) {
        Ok(target) => target,
        Err(err) => {
            let _ = write_gateway_error(client, &err);
            push_entry(
                runtime,
                error_entry(&head.method, head.target.clone(), tunnel_host, "http", &err),
            );
            return Ok(false);
        }
    };
    let out_head = build_forward_head(head, &target);

    let mut upstream = match connect_upstream(&target) {
        Ok(upstream) => upstream,
        Err(err) => {
            let detail = format!("nao foi possivel conectar em {}:{} ({err})", target.host, target.port);
            let bytes = write_gateway_error(client, &detail).unwrap_or(0);
            push_entry(
                runtime,
                Entry {
                    id: next_id(),
                    method: head.method.clone(),
                    url: target.url.clone(),
                    host: target.host.clone(),
                    scheme: target.scheme.clone(),
                    status: 502,
                    status_text: "Bad Gateway".to_owned(),
                    request_headers: head.headers.clone(),
                    response_headers: vec![
                        ("Content-Type".to_owned(), "text/plain; charset=utf-8".to_owned()),
                        ("Connection".to_owned(), "close".to_owned()),
                    ],
                    request_body: CapturedBody::default(),
                    response_body: CapturedBody::from_bytes(detail.as_bytes()),
                    request_bytes: head.wire_len,
                    response_bytes: bytes,
                    https: target.https,
                    tls_error: if target.https { Some(err) } else { None },
                    started_at,
                    duration_ms: started.elapsed().as_millis() as u64,
                    body_compressed: false,
                },
            );
            return Ok(false);
        }
    };

    let result = match &mut upstream {
        Upstream::Plain(stream) => exchange(client, stream, head, &out_head),
        Upstream::Tls(stream) => exchange(client, stream, head, &out_head),
    };

    let body_compressed = is_compressed(&result.response_headers)
        || head
            .header("content-encoding")
            .map(|value| !value.trim().is_empty() && !value.eq_ignore_ascii_case("identity"))
            .unwrap_or(false);
    let keep_alive = !result.close && result.error.is_none();
    push_entry(
        runtime,
        Entry {
            id: next_id(),
            method: head.method.clone(),
            url: target.url.clone(),
            host: target.host.clone(),
            scheme: target.scheme.clone(),
            status: result.status,
            status_text: result.status_text.clone(),
            request_headers: head.headers.clone(),
            response_headers: result.response_headers.clone(),
            request_body: result.request_body.clone(),
            response_body: result.response_body.clone(),
            request_bytes: result.request_bytes,
            response_bytes: result.response_bytes,
            https: target.https,
            tls_error: result.error.clone(),
            started_at,
            duration_ms: started.elapsed().as_millis() as u64,
            body_compressed,
        },
    );
    Ok(keep_alive)
}

/// `BufReader` alone is not writable, and one object has to carry both
/// directions of a connection: reads are buffered, writes go straight to a
/// clone of the same socket. Used for plain HTTP clients and plain upstreams.
struct BufferedSocket {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
}

impl BufferedSocket {
    fn new(socket: TcpStream) -> std::io::Result<Self> {
        let writer = socket.try_clone()?;
        Ok(Self { reader: BufReader::new(socket), writer })
    }

    fn buffered(&self) -> usize {
        self.reader.buffer().len()
    }

    fn into_socket(self) -> TcpStream {
        self.reader.into_inner()
    }
}

impl Read for BufferedSocket {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.reader.read(buf)
    }
}

impl BufRead for BufferedSocket {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        self.reader.fill_buf()
    }

    fn consume(&mut self, amount: usize) {
        self.reader.consume(amount)
    }
}

impl Write for BufferedSocket {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.writer.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.writer.flush()
    }
}

/// Plain HTTP: one client connection, possibly several requests.
fn serve_plain(runtime: &ProxyRuntime, mut client: BufferedSocket) -> Result<(), String> {
    loop {
        if runtime.stop.load(Ordering::SeqCst) {
            break;
        }
        let head = match read_head(&mut client) {
            Ok(Some(head)) => head,
            Ok(None) => break,
            Err(err) => {
                eprintln!("[proxy] {err}");
                break;
            }
        };
        if head.method.eq_ignore_ascii_case("CONNECT") {
            return handle_connect(runtime, head, client);
        }
        match serve_http(runtime, &mut client, &head, false, "", 0) {
            Ok(true) => continue,
            Ok(false) => break,
            Err(err) => {
                eprintln!("[proxy] http: {err}");
                break;
            }
        }
    }
    Ok(())
}

/// `CONNECT host:port`: answer 200 and then do a REAL TLS handshake as the
/// origin, using a leaf certificate minted on the fly for the requested host.
fn handle_connect(
    runtime: &ProxyRuntime,
    head: RequestHead,
    client: BufferedSocket,
) -> Result<(), String> {
    let (host, port) = split_authority(&head.target, 443);
    let url = format!("https://{}", url_authority(&host, port, "https"));

    if client.buffered() > 0 {
        let pending = client.buffered();
        let mut socket = client.into_socket();
        let message = format!("{pending} bytes enviados pelo cliente antes do handshake TLS");
        let _ = socket.write_all(
            b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
        let _ = socket.flush();
        push_entry(runtime, error_entry("CONNECT", url, &host, "https", &message));
        return Ok(());
    }

    let config = runtime.certs.server_config_for(&host)?;
    let connection =
        ServerConnection::new(config).map_err(|e| format!("configuracao TLS do servidor: {e}"))?;
    let mut socket = client.into_socket();
    socket
        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .map_err(|e| format!("resposta CONNECT: {e}"))?;
    socket.flush().map_err(|e| format!("resposta CONNECT: {e}"))?;

    let mut tls = StreamOwned::new(connection, socket);
    // Force the handshake so a failure (client that does not trust our CA,
    // unsupported group, plain HTTP on a CONNECT port) is captured instead of
    // producing a silently empty tunnel.
    if let Err(err) = tls.conn.complete_io(&mut tls.sock) {
        let message = format!("handshake TLS falhou para {host}:{port}: {err}");
        eprintln!("[proxy] {message}");
        push_entry(runtime, error_entry("CONNECT", url, &host, "https", &message));
        return Ok(());
    }
    let sni_host = tls
        .conn
        .server_name()
        .map(str::to_owned)
        .unwrap_or_else(|| host.clone());

    loop {
        if runtime.stop.load(Ordering::SeqCst) {
            break;
        }
        let request = match read_head(&mut tls) {
            Ok(Some(request)) => request,
            Ok(None) => break,
            Err(err) => {
                let message = format!("leitura TLS de {sni_host}: {err}");
                push_entry(runtime, error_entry("CONNECT", url.clone(), &host, "https", &message));
                break;
            }
        };
        match serve_http(runtime, &mut tls, &request, true, &sni_host, port) {
            Ok(true) => continue,
            Ok(false) => break,
            Err(err) => {
                eprintln!("[proxy] https {sni_host}: {err}");
                break;
            }
        }
    }

    let (mut connection, mut socket) = tls.into_parts();
    connection.send_close_notify();
    let _ = connection.complete_io(&mut socket);
    let _ = socket.shutdown(Shutdown::Both);
    Ok(())
}
fn serve_client(runtime: Arc<ProxyRuntime>, socket: TcpStream) {
    // Windows hands accepted sockets down in the listener's non-blocking mode;
    // the worker needs blocking sockets with deadlines instead.
    let _ = socket.set_nonblocking(false);
    let _ = socket.set_read_timeout(Some(IO_TIMEOUT));
    let _ = socket.set_write_timeout(Some(IO_TIMEOUT));
    let _ = socket.set_nodelay(true);
    match BufferedSocket::new(socket) {
        Ok(client) => {
            if let Err(err) = serve_plain(&runtime, client) {
                eprintln!("[proxy] conexao encerrada: {err}");
            }
        }
        Err(err) => eprintln!("[proxy] nao foi possivel preparar a conexao: {err}"),
    }
}

fn spawn_listener(
    runtime: Arc<ProxyRuntime>,
    listener: TcpListener,
) -> std::thread::JoinHandle<()> {
    let _ = listener.set_nonblocking(false);
    std::thread::spawn(move || {
        while !runtime.stop.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((socket, peer)) => {
                    if runtime.stop.load(Ordering::SeqCst) {
                        break;
                    }
                    if !peer.ip().is_loopback() {
                        continue;
                    }
                    let worker = runtime.clone();
                    std::thread::spawn(move || serve_client(worker, socket));
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(err) => {
                    if runtime.stop.load(Ordering::SeqCst) {
                        break;
                    }
                    eprintln!("[proxy] accept: {err}");
                    std::thread::sleep(Duration::from_millis(80));
                }
            }
        }
    })
}

// ------------------------------------------------------------------- reporting

fn body_text(body: &CapturedBody) -> String {
    if body.bytes.is_empty() && body.dropped == 0 {
        return String::new();
    }
    let mut out = match std::str::from_utf8(&body.bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => format!(
            "{}\n...<corpo nao-UTF-8: {} bytes exibidos de forma lossy>",
            String::from_utf8_lossy(&body.bytes),
            body.bytes.len()
        ),
    };
    if body.dropped > 0 {
        out.push_str(&format!("\n...<truncated {} bytes>", body.dropped));
    }
    out
}

fn headers_json(headers: &[(String, String)]) -> Vec<Value> {
    headers
        .iter()
        .map(|(name, value)| json!([name, value]))
        .collect()
}

fn entry_json(entry: &Entry) -> Value {
    json!({
        "id": entry.id,
        "method": entry.method,
        "url": entry.url,
        "host": entry.host,
        "scheme": entry.scheme,
        "status": entry.status,
        "statusText": entry.status_text,
        "requestHeaders": headers_json(&entry.request_headers),
        "responseHeaders": headers_json(&entry.response_headers),
        "requestBody": body_text(&entry.request_body),
        "responseBody": body_text(&entry.response_body),
        "requestBytes": entry.request_bytes,
        "responseBytes": entry.response_bytes,
        "https": entry.https,
        "tlsError": entry.tls_error,
        "startedAt": entry.started_at,
        "durationMs": entry.duration_ms,
        "bodyCompressed": entry.body_compressed,
    })
}

fn entry_summary_json(entry: &Entry) -> Value {
    json!({
        "id": entry.id,
        "method": entry.method,
        "url": entry.url,
        "host": entry.host,
        "scheme": entry.scheme,
        "status": entry.status,
        "statusText": entry.status_text,
        "requestBytes": entry.request_bytes,
        "responseBytes": entry.response_bytes,
        "https": entry.https,
        "tlsError": entry.tls_error,
        "startedAt": entry.started_at,
        "durationMs": entry.duration_ms,
        "bodyCompressed": entry.body_compressed,
    })
}

fn runtime() -> Option<Arc<ProxyRuntime>> {
    lock(&RUNTIME).clone()
}

fn entries_json(limit: usize) -> Vec<Value> {
    let capture = capture();
    let entries = lock(&capture);
    entries.iter().rev().take(limit).map(entry_json).collect()
}

fn entries_summary_json(since_id: u64, limit: usize) -> Vec<Value> {
    let capture = capture();
    let entries = lock(&capture);
    entries
        .iter()
        .rev()
        .filter(|entry| entry.id > since_id)
        .take(limit)
        .map(entry_summary_json)
        .collect()
}

fn entry_detail_json(id: u64) -> Option<Value> {
    let capture = capture();
    let entries = lock(&capture);
    entries.iter().find(|entry| entry.id == id).map(entry_json)
}

fn query_string_json(url: &str) -> Vec<Value> {
    let Some((_, query)) = url.split_once('?') else {
        return Vec::new();
    };
    let query = query.split('#').next().unwrap_or(query);
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| match pair.split_once('=') {
            Some((name, value)) => json!({"name": name, "value": value}),
            None => json!({"name": pair, "value": ""}),
        })
        .collect()
}

fn mime_of(headers: &[(String, String)], fallback: &str) -> String {
    header_of(headers, "content-type")
        .map(|value| value.split(';').next().unwrap_or(value).trim().to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| fallback.to_owned())
}

fn har_entry(entry: &Entry) -> Value {
    let mut request = json!({
        "method": entry.method,
        "url": entry.url,
        "httpVersion": "HTTP/1.1",
        "cookies": [],
        "headers": headers_json(&entry.request_headers),
        "queryString": query_string_json(&entry.url),
        "headersSize": -1,
        "bodySize": entry.request_body.total(),
    });
    if !entry.request_body.bytes.is_empty() {
        request["postData"] = json!({
            "mimeType": mime_of(&entry.request_headers, "application/octet-stream"),
            "text": body_text(&entry.request_body),
        });
    }
    let size = entry.response_body.total();
    json!({
        "startedDateTime": entry.started_at,
        "time": entry.duration_ms,
        "request": request,
        "response": {
            "status": entry.status,
            "statusText": entry.status_text,
            "httpVersion": "HTTP/1.1",
            "cookies": [],
            "headers": headers_json(&entry.response_headers),
            "content": {
                "size": size,
                "mimeType": mime_of(&entry.response_headers, "application/octet-stream"),
                "text": body_text(&entry.response_body),
            },
            "redirectURL": "",
            "headersSize": -1,
            "bodySize": size,
        },
        "cache": {},
        "timings": {"send": 0, "wait": entry.duration_ms, "receive": 0},
    })
}

fn build_har(entries: &[Entry]) -> Value {
    let items: Vec<Value> = entries.iter().map(har_entry).collect();
    json!({
        "log": {
            "version": "1.2",
            "creator": {"name": "DroidDock", "version": "0.2.0"},
            "entries": items,
        }
    })
}

fn shell_single_quote(value: &str) -> String {
    value.replace('\'', "'\\''")
}

fn build_curl(entry: &Entry, port: u16) -> String {
    let mut out = format!("curl -X {} '{}'", entry.method, shell_single_quote(&entry.url));
    for (name, value) in &entry.request_headers {
        let lower = name.to_ascii_lowercase();
        // curl sets Content-Length and Connection itself; Host and
        // Accept-Encoding are only reproduced when the capture had them.
        if matches!(lower.as_str(), "content-length" | "connection" | "proxy-connection") {
            continue;
        }
        out.push_str(&format!(" -H '{}: {}'", name, shell_single_quote(value)));
    }
    if !entry.request_body.bytes.is_empty() {
        out.push_str(&format!(" --data-raw '{}'", shell_single_quote(&body_text(&entry.request_body))));
    }
    // A captura so existe porque o trafego atravessou este proxy, entao o
    // comando copiado tem de atravessar o mesmo caminho. Em HTTPS o certificado
    // que o cliente viu e o da CA local, aceito apenas com `-k`. `port == 0`
    // significa proxy parado: nesse caso nao existe endpoint honesto a apontar.
    if port > 0 {
        out.push_str(&format!(" -x 'http://127.0.0.1:{port}' --proxy-insecure"));
        if entry.url.starts_with("https://") {
            out.push_str(" -k");
        }
    }
    out
}

/// Shared by every status-shaped command: never hides a failure, and NEVER
/// generates CA keys/files on disk when `ca.pem` does not exist yet.
fn status_value(note: Option<String>) -> Value {
    let (running, port) = match runtime() {
        Some(runtime) => (true, runtime.port),
        None => (false, 0),
    };
    let captured = {
        let capture = capture();
        let entries = lock(&capture);
        entries.len()
    };
    let (ca_path, ca_fingerprint) = peek_existing_ca_info();
    let note = match note {
        Some(note) => Some(note),
        None if running => {
            Some(format!("proxy ouvindo em 127.0.0.1:{port}; HTTP e HTTPS interceptados com a CA local"))
        }
        None => Some("proxy parado".to_owned()),
    };
    let mut value = json!({
        "running": running,
        "port": port,
        "captured": captured,
        "caPath": ca_path,
        "caFingerprint": ca_fingerprint,
        "note": note,
    });
    if let Some(serial) = lock(&INSTALLED_SERIAL).clone() {
        value["caInstalledSerial"] = json!(serial);
    }
    value
}

/// Shared with `mcp` so the MCP server can expose proxy state without
/// depending on private internals.
pub(crate) fn status_json() -> Value {
    status_value(None)
}

// ------------------------------------------------------------------ commands

#[tauri::command(async)]
pub(crate) fn proxy_start(port: u16) -> Result<Value, String> {
    if let Some(running) = runtime() {
        return Err(format!(
            "o proxy ja esta rodando em 127.0.0.1:{} — pare antes de iniciar de novo",
            running.port
        ));
    }
    let ca = ca()?;
    let listener = bind_loopback(port)?;
    let bound = listener
        .local_addr()
        .map_err(|e| format!("endereco do listener: {e}"))?
        .port();
    let runtime = Arc::new(ProxyRuntime {
        port: bound,
        stop: Arc::new(AtomicBool::new(false)),
        entries: capture(),
        certs: Arc::new(MitmCerts::new(ca)),
        accept_thread: Mutex::new(None),
    });
    let handle = spawn_listener(runtime.clone(), listener);
    *lock(&runtime.accept_thread) = Some(handle);
    *lock(&RUNTIME) = Some(runtime);
    Ok(status_value(Some(format!(
        "proxy ouvindo em 127.0.0.1:{bound}; HTTPS interceptado com a CA local"
    ))))
}

#[tauri::command(async)]
pub(crate) fn proxy_stop() -> Result<Value, String> {
    let stopped = match lock(&RUNTIME).take() {
        Some(runtime) => {
            runtime.stop.store(true, Ordering::SeqCst);
            // Wake the blocking `listener.accept()` immediately so the listening
            // socket is released before `proxy_stop` returns.
            let _ = TcpStream::connect_timeout(
                &std::net::SocketAddr::from(([127, 0, 0, 1], runtime.port)),
                Duration::from_millis(250),
            );
            let handle = lock(&runtime.accept_thread).take();
            if let Some(handle) = handle {
                let _ = handle.join();
            }
            Some(runtime.port)
        }
        None => None,
    };
    let note = match stopped {
        Some(port) => format!("proxy da porta {port} encerrado"),
        None => "o proxy ja estava parado".to_owned(),
    };
    Ok(status_value(Some(note)))
}

#[tauri::command(async)]
pub(crate) fn proxy_status() -> Result<Value, String> {
    Ok(status_value(None))
}

#[tauri::command(async)]
pub(crate) fn proxy_requests(limit: usize) -> Result<Vec<Value>, String> {
    Ok(entries_json(limit))
}

#[tauri::command(async)]
pub(crate) fn proxy_requests_summary(
    since_id: Option<u64>,
    limit: Option<usize>,
) -> Result<Vec<Value>, String> {
    let cap = limit.unwrap_or(300).clamp(1, MAX_ENTRIES);
    Ok(entries_summary_json(since_id.unwrap_or(0), cap))
}

#[tauri::command(async)]
pub(crate) fn proxy_request_detail(id: u64) -> Result<Option<Value>, String> {
    Ok(entry_detail_json(id))
}

#[tauri::command(async)]
pub(crate) fn proxy_clear() -> Result<Value, String> {
    let cleared = {
        let capture = capture();
        let mut entries = lock(&capture);
        let count = entries.len();
        entries.clear();
        count
    };
    Ok(status_value(Some(format!("{cleared} entradas descartadas"))))
}

#[tauri::command(async)]
pub(crate) fn proxy_export_har(path: String) -> Result<String, String> {
    let entries: Vec<Entry> = {
        let capture = capture();
        let entries = lock(&capture);
        entries.iter().cloned().collect()
    };
    let target = if path.trim().is_empty() {
        match rfd::FileDialog::new()
            .set_title("Exportar capturas de rede (HAR)")
            .set_file_name("droiddock.har")
            .add_filter("Arquivo HAR", &["har"])
            .save_file()
        {
            Some(chosen) => chosen,
            None => return Err("exportacao cancelada pelo usuario".to_owned()),
        }
    } else {
        PathBuf::from(path.trim())
    };
    let har = build_har(&entries);
    let text = serde_json::to_string_pretty(&har).map_err(|e| format!("serializacao do HAR: {e}"))?;
    fs::write(&target, text).map_err(|e| format!("nao foi possivel gravar {}: {e}", target.display()))?;
    Ok(fs::canonicalize(&target).unwrap_or(target).display().to_string())
}

#[tauri::command(async)]
pub(crate) fn proxy_curl(id: u64) -> Result<String, String> {
    let entry = {
        let capture = capture();
        let entries = lock(&capture);
        entries.iter().find(|entry| entry.id == id).cloned()
    };
    match entry {
        Some(entry) => Ok(build_curl(&entry, runtime().map(|rt| rt.port).unwrap_or(0))),
        None => Err(format!("nenhuma requisicao capturada com id {id}")),
    }
}

#[tauri::command(async)]
pub(crate) fn proxy_install_ca(
    serial: String,
    state: tauri::State<'_, crate::AppState>,
) -> Result<Value, String> {
    install_ca(&serial, &state)
}

// ---------------------------------------------------------- CA installation

fn adb_result(state: &crate::AppState, args: &[&str], timeout: Duration) -> Result<String, String> {
    crate::run_adb_with_timeout(state, args, timeout)
}

fn ca_result(ok: bool, detail: String, ca: &Ca, action: Option<&str>) -> Value {
    let mut value = json!({
        "ok": ok,
        "detail": detail,
        "caPath": ca.path.display().to_string(),
        "fingerprint": ca.fingerprint,
    });
    if let Some(action) = action {
        value["action"] = json!(action);
    }
    value
}

const PLAY_IMAGE_ACTION: &str = "instalar uma imagem sem Google Play (por exemplo system-images;android-35;google_apis;x86_64) com root/--writable-system";
const MANUAL_ACTION: &str = "Configuracoes > Seguranca e privacidade > Criptografia e credenciais > Instalar um certificado > CA certificate > escolher droiddock-ca.crt (confirmacao manual necessaria no aparelho)";

pub(crate) fn install_ca(serial: &str, state: &crate::AppState) -> Result<Value, String> {
    let ca = ca()?;
    let qemu = adb_result(state, &["-s", serial, "shell", "getprop ro.kernel.qemu"], Duration::from_secs(20))
        .unwrap_or_default();
    let is_emulator = serial.starts_with("emulator-") || qemu.trim() == "1";

    if is_emulator {
        match adb_result(state, &["-s", serial, "root"], Duration::from_secs(40)) {
            Ok(output) => {
                let lower = output.to_ascii_lowercase();
                let rooted = lower.contains("restarting adbd as root")
                    || lower.contains("adbd is already running as root")
                    || lower.contains("restarting adbd as root");
                if lower.contains("cannot run as root") {
                    // Google Play images: honest refusal, with the real adb output.
                    return Ok(ca_result(false, output.trim().to_owned(), &ca, Some(PLAY_IMAGE_ACTION)));
                }
                if !rooted {
                    return Ok(ca_result(
                        false,
                        format!("resposta inesperada de 'adb -s {serial} root': {}", output.trim()),
                        &ca,
                        Some(PLAY_IMAGE_ACTION),
                    ));
                }
                let _ = adb_result(state, &["-s", serial, "wait-for-device"], Duration::from_secs(30));
                let id = adb_result(state, &["-s", serial, "shell", "id"], Duration::from_secs(20)).unwrap_or_default();
                if !id.contains("uid=0") {
                    return Ok(ca_result(
                        false,
                        format!("'adb -s {serial} root' respondeu '{}', mas 'adb shell id' retornou '{}'", output.trim(), id.trim()),
                        &ca,
                        Some(PLAY_IMAGE_ACTION),
                    ));
                }
                return root_install(serial, state, &ca, &output);
            }
            Err(err) => {
                return Ok(ca_result(false, err, &ca, Some(PLAY_IMAGE_ACTION)));
            }
        }
    }

    // Physical device or non-root image: copy the certificate only.
    match adb_result(
        state,
        &["-s", serial, "push", &ca.path.display().to_string(), "/sdcard/Download/droiddock-ca.crt"],
        Duration::from_secs(60),
    ) {
        Ok(output) => Ok(ca_result(
            true,
            format!(
                "certificado copiado para o dispositivo; instalacao manual necessaria — adb: {}",
                output.trim()
            ),
            &ca,
            Some(MANUAL_ACTION),
        )),
        Err(err) => Ok(ca_result(false, err, &ca, Some("conectar e autorizar a depuracao USB do dispositivo"))),
    }
}

fn root_install(
    serial: &str,
    state: &crate::AppState,
    ca: &Ca,
    root_output: &str,
) -> Result<Value, String> {
    let remount = adb_result(state, &["-s", serial, "remount"], Duration::from_secs(60));
    let remount_text = match &remount {
        Ok(output) => output.trim().to_owned(),
        Err(err) => err.trim().to_owned(),
    };
    let remount_ok = remount.is_ok() && remount_text.to_ascii_lowercase().contains("succeed");
    if !remount_ok {
        return Ok(ca_result(
            false,
            format!("adb root: {} | adb remount: {remount_text}", root_output.trim()),
            ca,
            Some("usar uma imagem com root/--writable-system (adb remount precisa gravar /system)"),
        ));
    }

    let Some(hash) = subject_hash_old(&ca.cert_der) else {
        return Err("nao foi possivel calcular o nome hashed do certificado".to_owned());
    };
    let remote = format!("/system/etc/security/cacerts/{hash}.0");
    let mut steps = vec![format!("adb -s {serial} root -> {}", root_output.trim())];
    steps.push(format!("adb -s {serial} remount -> {remount_text}"));

    let push = adb_result(
        state,
        &["-s", serial, "push", &ca.path.display().to_string(), remote.as_str()],
        Duration::from_secs(60),
    );
    match push {
        Ok(output) => steps.push(format!("adb push {} {} -> {}", ca.path.display(), remote, output.trim())),
        Err(err) => {
            steps.push(format!("adb push {remote} -> {err}"));
            return Ok(ca_result(false, steps.join(" | "), ca, Some(PLAY_IMAGE_ACTION)));
        }
    }

    let chmod = adb_result(state, &["-s", serial, "shell", "chmod", "644", remote.as_str()], Duration::from_secs(20));
    steps.push(format!("adb shell chmod 644 {remote} -> {}", chmod.clone().unwrap_or_else(|e| e)));
    let listing = adb_result(state, &["-s", serial, "shell", "ls", "-l", remote.as_str()], Duration::from_secs(20));
    let listing_text = match &listing {
        Ok(output) => output.trim().to_owned(),
        Err(err) => err.trim().to_owned(),
    };
    steps.push(format!("adb shell ls -l {remote} -> {listing_text}"));
    if !listing_text.contains(&format!("{hash}.0")) {
        return Ok(ca_result(
            false,
            steps.join(" | "),
            ca,
            Some("o arquivo nao apareceu em /system/etc/security/cacerts; verifique --writable-system"),
        ));
    }

    let stop = adb_result(state, &["-s", serial, "shell", "stop"], Duration::from_secs(60));
    steps.push(format!("adb shell stop -> {}", stop.clone().unwrap_or_else(|e| e)));
    let start = adb_result(state, &["-s", serial, "shell", "start"], Duration::from_secs(90));
    steps.push(format!("adb shell start -> {}", start.clone().unwrap_or_else(|e| e)));

    if let Err(err) = start {
        steps.push(format!("o framework nao reiniciou: {err}"));
        return Ok(ca_result(
            false,
            steps.join(" | "),
            ca,
            Some("reiniciar o emulador/dispositivo manualmente para carregar a CA"),
        ));
    }

    *lock(&INSTALLED_SERIAL) = Some(serial.to_owned());
    Ok(ca_result(
        true,
        format!("CA instalada no trust store do sistema como {remote} (hash {hash}.0) — {}", steps.join(" | ")),
        ca,
        None,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use std::net::TcpStream;
    use std::thread;
    use std::time::Duration as StdDuration;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn unhex(text: &str) -> Vec<u8> {
        (0..text.len() / 2)
            .map(|i| u8::from_str_radix(&text[2 * i..2 * i + 2], 16).unwrap())
            .collect()
    }

    fn temp_dir(name: &str) -> PathBuf {
        let suffix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let dir = std::env::temp_dir().join(format!("droiddock-proxy-{name}-{suffix}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// `STATE_DIR_OVERRIDE` is process-global, so the tests that point it at a
    /// throwaway directory must not overlap: one test would otherwise load its CA
    /// from — or delete — the directory another test is still writing to, which
    /// showed up as `os error 3` on the certificate written after the key.
    static STATE_DIR_LOCK: Mutex<()> = Mutex::new(());

    /// Points the global state directory at a fresh throwaway directory and keeps
    /// the lock for the caller's whole test, returning `(guard, dir)`.
    fn exclusive_state_dir(name: &str) -> (MutexGuard<'static, ()>, PathBuf) {
        let guard = lock(&STATE_DIR_LOCK);
        let dir = temp_dir(name);
        set_state_dir_for_tests(dir.clone());
        (guard, dir)
    }

    fn pem_to_der(pem: &str) -> Vec<u8> {
        let mut body = String::new();
        let mut inside = false;
        for line in pem.lines() {
            if line.starts_with("-----BEGIN") {
                inside = true;
                continue;
            }
            if line.starts_with("-----END") {
                inside = false;
                continue;
            }
            if inside {
                body.push_str(line.trim());
            }
        }
        base64::engine::general_purpose::STANDARD
            .decode(body)
            .expect("PEM base64 valido")
    }

    fn sample_entry() -> Entry {
        Entry {
            id: 7,
            method: "POST".to_owned(),
            url: "https://api.example.com/v1/items?page=2".to_owned(),
            host: "api.example.com".to_owned(),
            scheme: "https".to_owned(),
            status: 201,
            status_text: "Created".to_owned(),
            request_headers: vec![
                ("Host".to_owned(), "api.example.com".to_owned()),
                ("Accept-Encoding".to_owned(), "gzip".to_owned()),
                ("Content-Length".to_owned(), "11".to_owned()),
                ("Connection".to_owned(), "keep-alive".to_owned()),
                ("User-Agent".to_owned(), "DroidDock/0.2".to_owned()),
                ("Content-Type".to_owned(), "application/json".to_owned()),
                ("X-Quote".to_owned(), "it's".to_owned()),
            ],
            response_headers: vec![
                ("Content-Type".to_owned(), "application/json; charset=utf-8".to_owned()),
                ("Content-Encoding".to_owned(), "gzip".to_owned()),
            ],
            request_body: CapturedBody::from_bytes(b"{\"a\":\"it's\"}"),
            response_body: CapturedBody::from_bytes(b"{\"ok\":true}"),
            request_bytes: 200,
            response_bytes: 300,
            https: true,
            tls_error: None,
            started_at: "2026-01-02T03:04:05+00:00".to_owned(),
            duration_ms: 42,
            body_compressed: true,
        }
    }

    #[test]
    fn sha256_matches_the_nist_vectors() {
        assert_eq!(
            hex(&sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex(&sha256(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn md5_matches_the_rfc_1321_vectors() {
        assert_eq!(hex(&md5(b"")), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(hex(&md5(b"abc")), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            hex(&md5(b"message digest")),
            "f96b697d7cb7938d525a2f31aaf161d0"
        );
    }

    #[test]
    fn fingerprint_is_colon_separated_uppercase_sha256() {
        assert_eq!(
            fingerprint(b"abc"),
            "BA:78:16:BF:8F:01:CF:EA:41:41:40:DE:5D:AE:22:23:B0:03:61:A3:96:17:7A:9C:B4:10:FF:61:F2:00:15:AD"
        );
    }

    /// Real vector: `openssl x509 -subject_hash_old` on a certificate whose
    /// subject DER is the blob below prints `f06e4e98`.
    #[test]
    fn subject_hash_old_matches_openssl() {
        let subject_der = unhex(
            "3031311b301906035504030c1244726f6964446f636b2050726f7879204341\
             31123010060355040a0c0944726f6964446f636b",
        );
        assert_eq!(subject_hash_old_from_name_der(&subject_der), "f06e4e98");
        // and the digest itself is a plain MD5 of those bytes
        assert_eq!(hex(&md5(&subject_der)), "984e6ef0f54d94cef9d1d00d5ee610ac");
    }

    #[test]
    fn subject_der_is_extracted_from_a_generated_certificate() {
        let params = ca_params();
        let key = KeyPair::generate().unwrap();
        let cert = params.self_signed(&key).unwrap();
        let subject = x509_subject_der(cert.der()).expect("subject da CA");
        assert_eq!(subject[0], 0x30, "o subject e um SEQUENCE DER");
        assert!(
            subject.windows(CA_COMMON_NAME.len()).any(|w| w == CA_COMMON_NAME.as_bytes()),
            "o CN precisa aparecer no DER do subject"
        );
        let hash = subject_hash_old(cert.der()).expect("hash");
        assert_eq!(hash.len(), 8);
        assert!(hash.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
    }

    #[test]
    fn oversized_bodies_are_truncated_with_a_marker() {
        let mut body = CapturedBody::default();
        body.push(&vec![b'a'; MAX_BODY + 1234]);
        assert_eq!(body.total(), MAX_BODY + 1234);
        let text = body_text(&body);
        assert!(text.ends_with("...<truncated 1234 bytes>"), "rodape: {}", &text[text.len() - 40..]);

        let binary = CapturedBody::from_bytes(&[0xff, 0xfe, 0x00]);
        assert!(body_text(&binary).contains("nao-UTF-8"));
        assert_eq!(body_text(&CapturedBody::default()), "");
    }

    #[test]
    fn curl_reproduces_the_request() {
        let entry = sample_entry();
        let curl = build_curl(&entry, 8791);
        assert!(curl.starts_with("curl -X POST 'https://api.example.com/v1/items?page=2'"));
        assert!(curl.contains("-H 'User-Agent: DroidDock/0.2'"));
        assert!(curl.contains("-H 'Host: api.example.com'"));
        assert!(curl.contains("-H 'Accept-Encoding: gzip'"));
        assert!(curl.contains("-H 'X-Quote: it'\\''s'"), "escape de aspa simples: {curl}");
        assert!(!curl.contains("Content-Length"), "curl preenche Content-Length: {curl}");
        assert!(!curl.contains("Connection:"), "curl preenche Connection: {curl}");
        assert!(curl.contains("--data-raw '{\"a\":\"it'\\''s\"}'"), "corpo: {curl}");

        let mut get = sample_entry();
        get.method = "GET".to_owned();
        get.request_body = CapturedBody::default();
        get.request_headers.retain(|(name, _)| !name.eq_ignore_ascii_case("Host") && !name.eq_ignore_ascii_case("Accept-Encoding"));
        let curl = build_curl(&get, 8791);
        assert!(curl.starts_with("curl -X GET 'https://api.example.com/v1/items?page=2'"));
        assert!(!curl.contains("--data-raw"));
        assert!(!curl.contains("Host"), "sem Host capturado nada e inventado: {curl}");
        assert!(!curl.contains("Accept-Encoding"));

        // O comando copiado so reproduz a captura se voltar pelo proxy local: em
        // HTTPS o certificado que o cliente viu e o da CA local, aceito apenas
        // com `-k`. `port == 0` (proxy parado) nao inventa endpoint nenhum.
        let post = build_curl(&entry, 8791);
        assert!(post.contains("-x 'http://127.0.0.1:8791'"), "proxy no POST: {post}");
        assert!(post.contains("--proxy-insecure"), "CA local exige proxy inseguro: {post}");
        assert!(post.contains(" -k"), "HTTPS exige -k: {post}");
        assert!(curl.contains("-x 'http://127.0.0.1:8791'"), "proxy no GET: {curl}");
        assert!(!build_curl(&get, 0).contains(" -x "), "proxy parado nao vira endpoint ficticio");
    }

    #[test]
    fn har_export_is_a_valid_har_12_document() {
        let entries = vec![sample_entry(), sample_entry()];
        let har = build_har(&entries);
        let text = serde_json::to_string(&har).unwrap();
        let parsed: Value = serde_json::from_str(&text).expect("JSON valido");
        assert_eq!(parsed["log"]["version"], "1.2");
        assert_eq!(parsed["log"]["creator"]["name"], "DroidDock");
        assert_eq!(parsed["log"]["creator"]["version"], "0.2.0");
        let items = parsed["log"]["entries"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        for item in items {
            for key in ["startedDateTime", "time", "request", "response", "cache", "timings"] {
                assert!(item.get(key).is_some(), "campo HAR ausente: {key}");
            }
            assert_eq!(item["request"]["method"], "POST");
            assert_eq!(item["request"]["httpVersion"], "HTTP/1.1");
            assert_eq!(item["request"]["headersSize"], -1);
            assert_eq!(item["request"]["cookies"], json!([]));
            assert_eq!(item["request"]["queryString"][0]["name"], "page");
            assert_eq!(item["request"]["queryString"][0]["value"], "2");
            assert_eq!(item["request"]["postData"]["mimeType"], "application/json");
            assert!(item["request"]["postData"]["text"].as_str().unwrap().contains("it's"));
            assert_eq!(item["response"]["status"], 201);
            assert_eq!(item["response"]["statusText"], "Created");
            assert_eq!(item["response"]["content"]["mimeType"], "application/json");
            assert_eq!(item["response"]["content"]["size"], 11);
            assert_eq!(item["response"]["redirectURL"], "");
            assert_eq!(item["response"]["bodySize"], 11);
            assert_eq!(item["timings"]["wait"], 42);
            assert_eq!(item["timings"]["send"], 0);
        }
    }

    /// Local TLS origin: answers a deterministic plaintext HTTP/1.1 response
    /// inside TLS so the proxy has something real to intercept.
    struct OriginServer {
        port: u16,
        cert_der: Vec<u8>,
    }

    impl OriginServer {
        fn start() -> Self {
            let mut params = CertificateParams::new(vec!["localhost".to_owned()]).unwrap();
            params.distinguished_name = DistinguishedName::new();
            params.distinguished_name.push(DnType::CommonName, "localhost");
            params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
            params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
            params.not_before = rcgen::date_time_ymd(2024, 1, 1);
            params.not_after = rcgen::date_time_ymd(2036, 1, 1);
            let key = KeyPair::generate().unwrap();
            let cert = params.self_signed(&key).unwrap();
            let cert_der = cert.der().to_vec();
            let config = ServerConfig::builder_with_provider(crypto_provider())
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(
                    vec![cert.der().clone()],
                    PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
                )
                .unwrap();
            let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let port = listener.local_addr().unwrap().port();
            thread::spawn(move || {
                if let Ok((socket, _peer)) = listener.accept() {
                    let connection = ServerConnection::new(Arc::new(config)).unwrap();
                    let mut tls = StreamOwned::new(connection, socket);
                    let _ = read_head(&mut tls);
                    let body = "probe-ok-4242";
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = tls.write_all(response.as_bytes());
                    let _ = tls.flush();
                    let (mut connection, mut socket) = tls.into_parts();
                    connection.send_close_notify();
                    let _ = connection.complete_io(&mut socket);
                    let _ = socket.shutdown(Shutdown::Both);
                }
            });
            Self { port, cert_der }
        }
    }

    /// The acceptance contract: a real CONNECT + TLS request through the proxy
    /// is decrypted, forwarded to a real TLS origin and captured decrypted.
    #[test]
    fn intercepts_https_and_captures_the_decrypted_exchange() {
        let (_state_guard, dir) = exclusive_state_dir("mitm");
        let origin = OriginServer::start();
        let mut upstream_roots = RootCertStore::empty();
        upstream_roots
            .add(CertificateDer::from(origin.cert_der.clone()))
            .expect("certificado da origem local");
        set_upstream_roots_for_tests(upstream_roots);
        let status = proxy_start(0).expect("proxy iniciado");
        assert_eq!(status["running"], true);
        let proxy_port = status["port"].as_u64().unwrap() as u16;
        let ca_path = ca_pem_path().expect("ca.pem gerada");
        assert!(ca_path.starts_with(&dir), "a CA vazou para {}", ca_path.display());
        assert!(ca_path.exists());
        assert!(dir.join("ca.key.pem").exists());
        let mut client_roots = RootCertStore::empty();
        client_roots
            .add(CertificateDer::from(pem_to_der(&fs::read_to_string(&ca_path).unwrap())))
            .expect("a CA do proxy e um certificado valido");
        let config = ClientConfig::builder_with_provider(crypto_provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(client_roots)
            .with_no_client_auth();
        let token = "droiddock-probe-token";
        let mut socket = TcpStream::connect(("127.0.0.1", proxy_port)).expect("conectar no proxy");
        socket
            .set_read_timeout(Some(StdDuration::from_secs(20)))
            .unwrap();
        let authority = format!("localhost:{}", origin.port);
        write!(socket, "CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n").unwrap();
        socket.flush().unwrap();
        let mut connect_head = Vec::new();
        while !connect_head.ends_with(b"\r\n\r\n") {
            let mut byte = [0u8; 1];
            match socket.read(&mut byte) {
                Ok(0) => break,
                Ok(_) => connect_head.push(byte[0]),
                Err(err) => panic!("resposta do CONNECT: {err}"),
            }
        }
        let connect_head = String::from_utf8_lossy(&connect_head).into_owned();
        assert!(connect_head.starts_with("HTTP/1.1 200"), "CONNECT respondeu: {connect_head}");
        let connection =
            ClientConnection::new(Arc::new(config), ServerName::try_from("localhost").unwrap())
                .unwrap();
        let mut tls = StreamOwned::new(connection, socket);
        write!(
            tls,
            "GET /probe HTTP/1.1\r\nHost: localhost\r\nX-DroidDock-Probe: {token}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        tls.flush().unwrap();
        let mut response = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            match tls.read(&mut buf) {
                Ok(0) => break,
                Ok(read) => response.extend_from_slice(&buf[..read]),
                Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => break,
                Err(err) => panic!("leitura TLS atraves do proxy: {err}"),
            }
        }
        let text = String::from_utf8_lossy(&response).into_owned();
        assert!(text.starts_with("HTTP/1.1 200 OK"), "resposta decifrada: {text}");
        assert!(text.contains("probe-ok-4242"), "corpo decifrado: {text}");
        let (mut connection, mut socket) = tls.into_parts();
        connection.send_close_notify();
        let _ = connection.complete_io(&mut socket);
        let _ = socket.shutdown(Shutdown::Both);
        let mut captured = None;
        for _ in 0..200 {
            captured = entries_json(10).into_iter().find(|entry| {
                entry["url"]
                    .as_str()
                    .map(|url| url.contains("/probe"))
                    .unwrap_or(false)
            });
            if captured.is_some() {
                break;
            }
            thread::sleep(StdDuration::from_millis(25));
        }
        let entry = captured.expect("captura da requisicao /probe");
        // request line: method + absolute target (the schema carries no raw line)
        assert_eq!(entry["method"], "GET");
        assert_eq!(entry["url"], format!("https://localhost:{}/probe", origin.port));
        assert_eq!(entry["host"], "localhost");
        assert_eq!(entry["scheme"], "https");
        assert_eq!(entry["https"], true);
        assert_eq!(entry["status"], 200);
        assert_eq!(entry["statusText"], "OK");
        assert!(entry["tlsError"].is_null(), "tlsError inesperado: {}", entry["tlsError"]);
        assert_eq!(entry["requestBody"], "");
        assert!(!entry["startedAt"].as_str().unwrap().is_empty());
        assert!(entry["durationMs"].as_u64().is_some());
        assert_eq!(entry["bodyCompressed"], false);
        let request_headers = entry["requestHeaders"].as_array().unwrap();
        assert!(
            request_headers.iter().any(|header| {
                header[0].as_str().unwrap().eq_ignore_ascii_case("x-droiddock-probe")
                    && header[1].as_str().unwrap() == token
            }),
            "cabecalho customizado ausente em {request_headers:?}"
        );
        assert!(
            entry["responseBody"].as_str().unwrap().contains("probe-ok-4242"),
            "corpo capturado: {}",
            entry["responseBody"]
        );
        let response_headers = entry["responseHeaders"].as_array().unwrap();
        assert!(response_headers
            .iter()
            .any(|header| header[0].as_str().unwrap().eq_ignore_ascii_case("content-type")));
        let all_entries = entries_json(10);
        let stopped = proxy_stop().expect("proxy parado");
        assert_eq!(stopped["running"], false);
        assert_eq!(stopped["captured"], 1, "entradas capturadas: {all_entries:?}");
        fs::remove_dir_all(&dir).ok();
    }

    /// The certificate file is the identity of this CA: the user installs it on a
    /// device, the UI reports its fingerprint and the MITM chain carries it, so a
    /// reload must not mint a new one (ECDSA signatures are randomised, which made
    /// every launch produce a different certificate for the same key).
    #[test]
    fn ca_identity_survives_a_reload() {
        let (_state_guard, dir) = exclusive_state_dir("ca-reload");
        let first = load_or_create_ca().expect("primeira CA");
        let second = load_or_create_ca().expect("CA recarregada");
        assert_eq!(first.fingerprint, second.fingerprint);
        assert_eq!(first.cert_der, second.cert_der);
        let on_disk = fs::read_to_string(&first.path).expect("ca.pem no disco");
        assert_eq!(
            pem_to_der(&on_disk),
            first.cert_der,
            "o fingerprint relatado tem de ser o do certificado que o aparelho instala"
        );
        fs::remove_dir_all(&dir).ok();
    }

    /// A `ca.pem` that does not belong to `ca.key.pem` (rotated, truncated or
    /// copied from somewhere else) must be replaced instead of advertised.
    #[test]
    fn ca_is_regenerated_when_the_stored_certificate_is_foreign() {
        let (_state_guard, dir) = exclusive_state_dir("ca-foreign");
        let first = load_or_create_ca().expect("primeira CA");
        let foreign = "-----BEGIN CERTIFICATE-----\nQUJD\n-----END CERTIFICATE-----\n";
        fs::write(dir.join("ca.pem"), foreign).expect("ca.pem estranha");
        let second = load_or_create_ca().expect("CA regenerada");
        assert_ne!(second.fingerprint, first.fingerprint);
        let on_disk = fs::read_to_string(dir.join("ca.pem")).expect("ca.pem no disco");
        assert_ne!(on_disk, foreign);
        assert_eq!(pem_to_der(&on_disk), second.cert_der);
        fs::remove_dir_all(&dir).ok();
    }

    /// Stop followed by Start on the same port is a normal user gesture, so the
    /// listening socket has to be gone by the time `proxy_stop` returns.
    #[test]
    fn stop_releases_the_port_before_returning() {
        let (_state_guard, dir) = exclusive_state_dir("proxy-restart");
        let first = proxy_start(0).expect("primeiro start");
        let port = first["port"].as_u64().expect("porta") as u16;
        proxy_stop().expect("stop");
        match TcpListener::bind(("127.0.0.1", port)) {
            Ok(probe) => drop(probe),
            Err(err) => panic!("a porta {port} continuou presa depois do stop: {err}"),
        }
        let second = proxy_start(port).expect("reinicio imediato na mesma porta");
        assert_eq!(second["port"].as_u64().expect("porta") as u16, port);
        proxy_stop().expect("stop final");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn status_does_not_generate_ca_when_cold_and_summary_omits_bodies() {
        let (_state_guard, dir) = exclusive_state_dir("lazy-ca");
        let cold = proxy_status().expect("cold status");
        assert_eq!(cold["running"], false);
        assert_eq!(cold["caPath"], "");
        assert_eq!(cold["caFingerprint"], "");
        assert!(!dir.join("ca.pem").exists(), "proxy_status must not mint ca.pem");
        assert!(!dir.join("ca.key.pem").exists(), "proxy_status must not mint ca.key.pem");

        let mut sample = sample_entry();
        sample.id = 999_001;
        {
            let cap = capture();
            lock(&cap).push_back(sample);
        }
        let summaries = proxy_requests_summary(Some(999_000), Some(10)).expect("summaries");
        assert!(summaries.iter().any(|s| s["id"] == 999_001));
        let item = summaries.iter().find(|s| s["id"] == 999_001).unwrap();
        assert!(item.get("requestBody").is_none());
        assert!(item.get("responseBody").is_none());
        assert!(item.get("requestHeaders").is_none());

        let detail = proxy_request_detail(999_001).expect("detail").expect("found");
        assert_eq!(detail["responseBody"], "{\"ok\":true}");
        let _ = proxy_clear();
        fs::remove_dir_all(&dir).ok();
    }
}
