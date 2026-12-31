// /crates/apk-policy-synthesizer/src/forge_client.rs
use crate::evolutionary_dsl::{
    AnchorRejectReason, CandidateEvaluation, CellEliteEntry, FailedHypothesis, PolicyInputs,
    PolicyProgram, RegimeCell, IMMUTABLE_ANCHOR_MIN_COSINE, MAX_VM_STEPS,
};
use rustls::pki_types::ServerName;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// Default WAN-resilient socket connect/read/write timeout (8,000 ms).
pub const DEFAULT_FORGE_TIMEOUT_MS: u64 = 8_000;
/// Strict upper bound (256 KiB) on inbound HTTP/1.1 response headers + body in JNI/NDK memory.
pub const MAX_HTTP_RESPONSE_BYTES: usize = 256 * 1024;
/// Canonical HTTP `User-Agent` header identifying native Android NDK Forge miners.
pub const FORGE_USER_AGENT: &str = concat!("CoCursive-Android-NDK/", env!("CARGO_PKG_VERSION"));
/// CoCursive Compute Token symbol (`Ŧ`, Unicode U+0166).
pub const COMPUTE_TOKEN_SYMBOL: &str = "\u{0166}";
/// Micro-token fixed-point denominator (`1 Ŧ = 1_000_000` micro-tokens).
pub const MICRO_TOKENS_PER_UNIT: u64 = 1_000_000;

fn default_min_cosine() -> f32 {
    IMMUTABLE_ANCHOR_MIN_COSINE
}

fn default_max_vm_steps() -> usize {
    MAX_VM_STEPS
}

fn default_token_symbol() -> String {
    COMPUTE_TOKEN_SYMBOL.to_string()
}

/// Masks a sensitive `ccw_...` worker bearer token for safe debug/UI logging (`ccw_****...`).
/// Never returns the raw secret token.
pub fn mask_worker_token(token: &str) -> String {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if trimmed.starts_with("ccw_") {
        if chars.len() > 8 {
            let tail: String = chars[chars.len() - 4..].iter().collect();
            format!("ccw_****{tail}")
        } else {
            "ccw_****".to_string()
        }
    } else if chars.len() > 6 {
        let head: String = chars[..3].iter().collect();
        let tail: String = chars[chars.len() - 2..].iter().collect();
        format!("{head}****{tail}")
    } else {
        "****".to_string()
    }
}

fn sanitize_bearer_token(raw: Option<String>) -> Option<String> {
    let t = raw?;
    let clean: String = t
        .trim()
        .chars()
        .filter(|c| *c != '\r' && *c != '\n' && *c != '\0')
        .collect();
    if clean.is_empty() {
        None
    } else {
        Some(clean)
    }
}

/// Request payload for `POST /api/miner/pair/claim`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MinerPairClaimRequest {
    pub pairing_code: String,
    pub device_name: String,
    pub platform: String,
}

/// Response payload from `POST /api/miner/pair/claim` (`200 OK`).
/// Custom `Debug` masks `worker_token` to prevent accidental plaintext log leakage.
#[derive(Clone, Serialize, Deserialize)]
pub struct MinerPairClaimResponse {
    pub worker_token: String,
    pub account_handle: String,
    pub device_id: String,
    #[serde(default, alias = "device_label")]
    pub label: String,
    #[serde(flatten)]
    pub extra_fields: BTreeMap<String, serde_json::Value>,
}

impl fmt::Debug for MinerPairClaimResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MinerPairClaimResponse")
            .field("worker_token", &mask_worker_token(&self.worker_token))
            .field("account_handle", &self.account_handle)
            .field("device_id", &self.device_id)
            .field("label", &self.label)
            .finish()
    }
}

/// Response payload from `GET /api/miner/worker/status` (`200 OK`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MinerWorkerStatus {
    pub account_handle: String,
    pub device_id: String,
    #[serde(default, alias = "label")]
    pub device_label: String,
    #[serde(default)]
    pub account_balance_micro: u64,
    #[serde(default)]
    pub device_earned_micro: u64,
    #[serde(default)]
    pub verified_batches: u64,
    #[serde(default)]
    pub promotions_won: u64,
    #[serde(default = "default_token_symbol")]
    pub display_symbol: String,
    #[serde(flatten)]
    pub extra_fields: BTreeMap<String, serde_json::Value>,
}

/// Flexible wire schema for `GET /api/apk-forge/job` matching `aethermesh-chrono` while
/// supporting `weakest_regime` / `failed_hypotheses` aliases, Proof-of-Useful-Compute
/// `job_id` + `job_nonce` challenges, and inspectable raw JSON fields.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApkForgeJob {
    #[serde(alias = "weakest_regime", alias = "target_regime", alias = "regime")]
    pub weakest_cell: RegimeCell,
    #[serde(default = "default_telemetry_fallback")]
    pub telemetry: PolicyInputs,
    pub current_elite: CellEliteEntry,
    #[serde(default = "default_min_cosine")]
    pub immutable_anchor_min_cosine: f32,
    #[serde(default = "default_max_vm_steps")]
    pub max_vm_steps: usize,
    #[serde(alias = "failed_hypotheses", default)]
    pub recent_failed_hypotheses: Vec<FailedHypothesis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_nonce: Option<String>,
    #[serde(flatten)]
    pub extra_fields: BTreeMap<String, serde_json::Value>,
}

fn default_telemetry_fallback() -> PolicyInputs {
    PolicyInputs::zero()
}

impl ApkForgeJob {
    /// Returns live `job.telemetry` when finite and strictly positive (`> 0`), falling back
    /// cleanly to `self.weakest_cell.canonical_inputs()` when telemetry is absent or invalid.
    pub fn effective_telemetry(&self) -> PolicyInputs {
        if self.telemetry.is_valid_live() {
            self.telemetry
        } else if self.current_elite.telemetry.is_valid_live() {
            self.current_elite.telemetry
        } else {
            self.weakest_cell.canonical_inputs()
        }
    }
}

/// Verified open-source APK update notification descriptor (strictly HTTPS `cocursive.com` / `github.com`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifiedApkUpdate {
    pub version_code: u32,
    pub version_name: String,
    pub download_url: String,
    pub github_release_url: Option<String>,
    pub sha256: String,
    pub sha256_short: String,
    pub notes: String,
}

#[derive(Clone, Debug, Deserialize)]
struct RawApkVersionManifest {
    version_code: u32,
    version_name: String,
    #[serde(default)]
    download_url: Option<String>,
    #[serde(default)]
    github_release_url: Option<String>,
    #[serde(default)]
    sha256: Option<String>,
    #[serde(default)]
    notes: Option<String>,
}

/// Verifies that an update URL uses `https://` without userinfo spoofing or path traversal
/// and targets `cocursive.com` (or `*.cocursive.com`) or `https://github.com/cocursive/...`.
pub fn is_trusted_update_https_url(raw_url: &str) -> bool {
    let trimmed = raw_url.trim();
    if trimmed.len() < 10
        || trimmed
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return false;
    }
    if !trimmed[..8].eq_ignore_ascii_case("https://") {
        return false;
    }
    let after_scheme = &trimmed[8..];
    let authority_end = after_scheme
        .find(|c| matches!(c, '/' | '?' | '#'))
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..authority_end];
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let Ok((host_only, _, _)) = split_authority_host_port(authority) else {
        return false;
    };
    let host = host_only.trim().to_ascii_lowercase();
    let tail = &after_scheme[authority_end..];
    let path_end = tail.find(|c| matches!(c, '?' | '#')).unwrap_or(tail.len());
    let path = &tail[..path_end];
    let path_lower = path.to_ascii_lowercase();
    if path_lower.contains("%2e")
        || path_lower.contains("%2f")
        || path_lower.contains("%5c")
        || path.split('/').any(|seg| seg == "..")
    {
        return false;
    }

    if host == "cocursive.com" || host.ends_with(".cocursive.com") {
        return true;
    }
    if host == "github.com" {
        if let Some(after_org) = path_lower.strip_prefix("/cocursive/") {
            return !after_org.trim_matches('/').is_empty();
        }
    }
    false
}

/// Formats a 64-character hex SHA-256 digest as `first8...last8` for compact mobile banners.
pub fn format_sha256_short(sha256: &str) -> String {
    let clean = sha256.trim();
    if clean.len() >= 20 {
        format!("{}...{}", &clean[..8], &clean[clean.len() - 8..])
    } else {
        clean.to_string()
    }
}

/// Parses and validates the JSON payload from `https://cocursive.com/api/apk/version`
/// (or `/apk-version.json`). Rejects untrusted URLs, non-HTTPS schemes, and malformed SHA-256
/// hashes; returns `Ok(Some(...))` only when `version_code > current_version_code`.
pub fn parse_apk_update_manifest(
    raw_json: &str,
    current_version_code: u32,
) -> Result<Option<VerifiedApkUpdate>, String> {
    let raw: RawApkVersionManifest = serde_json::from_str(raw_json)
        .map_err(|e| format!("invalid update manifest JSON: {e}"))?;
    if raw.version_code == 0 {
        return Err("version_code must be > 0".to_string());
    }

    let clean_name: String = raw
        .version_name
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(32)
        .collect();
    if clean_name.is_empty() {
        return Err("version_name cannot be empty".to_string());
    }

    let download_url = raw
        .download_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("https://cocursive.com/AetherMesh-Optimizer.apk")
        .to_string();
    if !is_trusted_update_https_url(&download_url) {
        return Err(format!(
            "untrusted or non-HTTPS download_url '{download_url}'"
        ));
    }

    let github_release_url = match raw
        .github_release_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(gh) => {
            if !is_trusted_update_https_url(gh) {
                return Err(format!("untrusted or non-HTTPS github_release_url '{gh}'"));
            }
            Some(gh.to_string())
        }
        None => None,
    };

    let sha256_raw = raw.sha256.unwrap_or_default();
    let sha_first_token = sha256_raw
        .trim()
        .strip_prefix("sha256:")
        .unwrap_or(sha256_raw.trim())
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if sha_first_token.len() != 64
        || !sha_first_token.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err("sha256 is required and must be a valid 64-character hex digest".to_string());
    }

    let notes: String = raw
        .notes
        .unwrap_or_default()
        .trim()
        .chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .take(280)
        .collect();

    if raw.version_code <= current_version_code {
        return Ok(None);
    }

    let sha256_short = format_sha256_short(&sha_first_token);
    Ok(Some(VerifiedApkUpdate {
        version_code: raw.version_code,
        version_name: clean_name,
        download_url,
        github_release_url,
        sha256: sha_first_token,
        sha256_short,
        notes,
    }))
}

/// Outbound request body for `POST /api/apk-forge/submit`.
/// Echoes `job_id` and `job_nonce` when issued by `GET /api/apk-forge/job` while omitting
/// them when `None` for 100% backward compatibility with legacy servers.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApkForgeSubmitRequest {
    pub target_cell: RegimeCell,
    pub candidate: PolicyProgram,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_nonce: Option<String>,
}

/// Inbound response body from `POST /api/apk-forge/submit`, including optional CoCursive
/// Compute Token (`Ŧ`) micro-token reward and updated account balance fields.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApkForgeSubmitResult {
    pub promoted: bool,
    #[serde(alias = "target_regime", alias = "regime")]
    pub target_cell: RegimeCell,
    pub evaluation: Option<CandidateEvaluation>,
    pub reject_reason: Option<AnchorRejectReason>,
    #[serde(default)]
    pub incumbent_tps: f32,
    #[serde(default)]
    pub reward_minted_micro: Option<u64>,
    #[serde(default)]
    pub account_balance_micro: Option<u64>,
    #[serde(default)]
    pub device_earned_micro: Option<u64>,
    #[serde(flatten)]
    pub extra_fields: BTreeMap<String, serde_json::Value>,
}

/// Negotiated schema dialect learned from inspecting `GET /api/apk-forge/job` raw JSON keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NegotiatedForgeSchema {
    /// Standard `aethermesh-chrono` schema (`target_cell` + `candidate`).
    ChronoCanonical,
    /// Aliased schema where server emitted `weakest_regime` instead of `weakest_cell`.
    RegimeAliased,
}

/// Parsed HTTP/HTTPS endpoint components including clean default-port `Host` header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedForgeEndpoint {
    pub is_https: bool,
    pub host: String,
    pub port: u16,
    pub host_header: String,
    pub full_path: String,
}

static SHARED_TLS_CONFIG: OnceLock<Result<Arc<rustls::ClientConfig>, String>> = OnceLock::new();

#[allow(deprecated)]
fn shared_tls_config() -> Result<Arc<rustls::ClientConfig>, String> {
    SHARED_TLS_CONFIG
        .get_or_init(|| {
            let mut root_store = rustls::RootCertStore::empty();
            root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            let provider = Arc::new(rustls::crypto::ring::default_provider());
            let config = rustls::ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .map_err(|e| format!("rustls protocol init failed: {e}"))?
                .with_root_certificates(root_store)
                .with_no_client_auth();
            Ok(Arc::new(config))
        })
        .clone()
}

fn split_authority_host_port(authority: &str) -> Result<(String, String, Option<u16>), String> {
    let auth = authority.trim();
    if auth.is_empty() {
        return Err("empty host authority in Forge URL".to_string());
    }

    if let Some(rest) = auth.strip_prefix('[') {
        let (ipv6_host, after_bracket) = rest
            .split_once(']')
            .ok_or_else(|| format!("unclosed IPv6 bracket in authority '{auth}'"))?;
        let bracketed = format!("[{ipv6_host}]");
        if after_bracket.is_empty() {
            return Ok((ipv6_host.to_string(), bracketed, None));
        }
        if let Some(port_str) = after_bracket.strip_prefix(':') {
            let port = port_str
                .parse::<u16>()
                .map_err(|_| format!("invalid port '{port_str}' in '{auth}'"))?;
            return Ok((ipv6_host.to_string(), bracketed, Some(port)));
        }
        return Err(format!("invalid trailing characters in authority '{auth}'"));
    }

    if let Some((h, p)) = auth.rsplit_once(':') {
        if !h.contains(':') && !h.is_empty() {
            let port = p
                .parse::<u16>()
                .map_err(|_| format!("invalid port '{p}' in '{auth}'"))?;
            return Ok((h.to_string(), h.to_string(), Some(port)));
        }
    }

    Ok((auth.to_string(), auth.to_string(), None))
}

fn is_private_or_localhost_host(host: &str) -> bool {
    let lower = host.trim().to_ascii_lowercase();
    if lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower.ends_with(".test")
        || lower.ends_with(".internal")
    {
        return true;
    }
    if let Ok(ip4) = lower.parse::<Ipv4Addr>() {
        return ip4.is_loopback()
            || ip4.is_private()
            || ip4.is_link_local()
            || ip4.is_unspecified();
    }
    let unbracketed = lower
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(&lower);
    if let Ok(ip6) = unbracketed.parse::<Ipv6Addr>() {
        let seg0 = ip6.segments()[0];
        return ip6.is_loopback()
            || ip6.is_unspecified()
            || (seg0 & 0xfe00) == 0xfc00
            || (seg0 & 0xffc0) == 0xfe80;
    }
    false
}

/// Returns `true` ONLY for strict host-local loopback endpoints permitted to carry
/// `Authorization: Bearer ccw_...` over cleartext `http://` (`127.0.0.1`, `::1`, `localhost`).
/// Note: `10.0.2.2` is intentionally excluded because it is routable on `10.0.0.0/8` Wi-Fi LANs.
pub fn is_loopback_bearer_allowed_host(host: &str) -> bool {
    let lower = host.trim().to_ascii_lowercase();
    if lower == "localhost" || lower == "127.0.0.1" {
        return true;
    }
    let unbracketed = lower
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(&lower);
    if let Ok(ip6) = unbracketed.parse::<Ipv6Addr>() {
        return ip6.is_loopback();
    }
    false
}

/// Returns `true` if `Authorization: Bearer` (or pairing token issuance) may be transmitted to `ep`:
/// - Always allowed over TLS (`https://`),
/// - Over plaintext `http://`, strictly restricted to host loopback (`127.0.0.1`, `localhost`, `::1`).
pub fn endpoint_allows_bearer_token(ep: &ParsedForgeEndpoint) -> bool {
    ep.is_https || is_loopback_bearer_allowed_host(&ep.host)
}

/// Mirrors Android's `res/xml/network_security_config.xml` for native POSIX sockets:
/// requires `https://` for every non-loopback host (`127.0.0.1`, `localhost`, `::1` only for `http://`).
pub fn endpoint_allowed_by_android_network_policy(ep: &ParsedForgeEndpoint) -> bool {
    ep.is_https || is_loopback_bearer_allowed_host(&ep.host)
}

/// Normalizes a Forge server URL:
/// - Defaults every non-loopback host (including bare RFC1918 LAN IPs such as `10.0.2.2` or
///   `192.168.x.x` and public domains) to `https://`,
/// - Defaults bare loopback (`127.0.0.1`, `::1`, `localhost`) to `http://`,
/// - Upgrades accidental `http://` on public hosts to `https://`, preserving explicit `http://`
///   only on local/RFC1918 endpoints (subject to `endpoint_allows_bearer_token` and Android
///   `network_security_config.xml` enforcement).
pub fn normalize_forge_base_url(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return "https://cocursive.com".to_string();
    }
    if trimmed.len() >= 8 && trimmed[..8].eq_ignore_ascii_case("https://") {
        return format!("https://{}", trimmed[8..].trim_end_matches('/'));
    }
    if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("http://") {
        let rest = trimmed[7..].trim_end_matches('/');
        let authority = rest.split('/').next().unwrap_or(rest);
        let is_local = split_authority_host_port(authority)
            .map(|(host_only, _, _)| is_private_or_localhost_host(&host_only))
            .unwrap_or(false);
        return if is_local {
            format!("http://{rest}")
        } else {
            format!("https://{rest}")
        };
    }

    let authority = trimmed.split('/').next().unwrap_or(trimmed);
    let scheme = match split_authority_host_port(authority) {
        Ok((host_only, _, _)) => {
            if is_loopback_bearer_allowed_host(&host_only) {
                "http"
            } else {
                "https"
            }
        }
        Err(_) => "https",
    };

    format!("{scheme}://{trimmed}")
}

/// Parses a normalized `http://` or `https://` base URL and request path into host, port,
/// RFC-compliant `Host` header (omitting `:443` and `:80` on default ports), and request target.
pub fn parse_forge_endpoint(
    base_url: &str,
    request_path: &str,
) -> Result<ParsedForgeEndpoint, String> {
    let (is_https, stripped) = if let Some(rest) = base_url.strip_prefix("https://") {
        (true, rest)
    } else if let Some(rest) = base_url.strip_prefix("http://") {
        (false, rest)
    } else {
        return Err(format!(
            "base_url '{base_url}' must begin with https:// or http://"
        ));
    };

    let (authority, base_prefix) = match stripped.split_once('/') {
        Some((auth, rest)) => {
            let clean_rest = rest.trim_end_matches('/');
            let prefix = if clean_rest.is_empty() {
                String::new()
            } else {
                format!("/{clean_rest}")
            };
            (auth, prefix)
        }
        None => (stripped, String::new()),
    };

    let (host, header_host, explicit_port) = split_authority_host_port(authority)?;
    let default_port = if is_https { 443u16 } else { 80u16 };
    let port = explicit_port.unwrap_or(default_port);

    let host_header = if port == default_port {
        header_host
    } else {
        format!("{header_host}:{port}")
    };

    let norm_req_path = if request_path.starts_with('/') {
        request_path.to_string()
    } else {
        format!("/{request_path}")
    };
    let full_path = format!("{base_prefix}{norm_req_path}");

    Ok(ParsedForgeEndpoint {
        is_https,
        host,
        port,
        host_header,
        full_path,
    })
}

enum ForgeTransport {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl ForgeTransport {
    fn set_io_timeouts(&self, timeout: Duration) {
        let tcp = match self {
            ForgeTransport::Plain(s) => s,
            ForgeTransport::Tls(tls) => tls.get_ref(),
        };
        let _ = tcp.set_read_timeout(Some(timeout));
        let _ = tcp.set_write_timeout(Some(timeout));
    }
}

impl Read for ForgeTransport {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            ForgeTransport::Plain(s) => s.read(buf),
            ForgeTransport::Tls(tls) => tls.read(buf),
        }
    }
}

impl Write for ForgeTransport {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            ForgeTransport::Plain(s) => s.write(buf),
            ForgeTransport::Tls(tls) => tls.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            ForgeTransport::Plain(s) => s.flush(),
            ForgeTransport::Tls(tls) => tls.flush(),
        }
    }
}

struct PooledForgeConn {
    is_https: bool,
    host: String,
    port: u16,
    transport: ForgeTransport,
}

/// Native HTTPS (`rustls` + `webpki-roots`) and HTTP/1.1 Keep-Alive Forge & Miner Ledger client.
#[derive(Clone)]
pub struct ForgeHttpClient {
    base_url: String,
    timeout: Duration,
    negotiated_schema: NegotiatedForgeSchema,
    worker_token: Option<String>,
    last_job_id: Option<String>,
    last_job_nonce: Option<String>,
    pooled_conn: Arc<Mutex<Option<PooledForgeConn>>>,
}

impl fmt::Debug for ForgeHttpClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let masked = self
            .worker_token
            .as_deref()
            .map(mask_worker_token);
        f.debug_struct("ForgeHttpClient")
            .field("base_url", &self.base_url)
            .field("timeout", &self.timeout)
            .field("negotiated_schema", &self.negotiated_schema)
            .field("worker_token_masked", &masked)
            .field("last_job_id", &self.last_job_id)
            .field("has_pooled_conn", &self.has_pooled_connection())
            .finish()
    }
}

impl ForgeHttpClient {
    pub fn new(base_url: impl Into<String>) -> Self {
        let raw = base_url.into();
        let url = normalize_forge_base_url(&raw);
        Self {
            base_url: url,
            timeout: Duration::from_millis(DEFAULT_FORGE_TIMEOUT_MS),
            negotiated_schema: NegotiatedForgeSchema::ChronoCanonical,
            worker_token: None,
            last_job_id: None,
            last_job_nonce: None,
            pooled_conn: Arc::new(Mutex::new(None)),
        }
    }

    pub fn has_pooled_connection(&self) -> bool {
        self.pooled_conn
            .lock()
            .map(|guard| guard.is_some())
            .unwrap_or(false)
    }

    pub fn close_pooled_connection(&self) {
        if let Ok(mut guard) = self.pooled_conn.lock() {
            let _ = guard.take();
        }
    }

    pub fn with_worker_token(mut self, worker_token: Option<String>) -> Self {
        self.worker_token = sanitize_bearer_token(worker_token);
        self
    }

    pub fn set_worker_token(&mut self, worker_token: Option<String>) {
        self.worker_token = sanitize_bearer_token(worker_token);
    }

    pub fn has_worker_token(&self) -> bool {
        self.worker_token.is_some()
    }

    pub fn masked_worker_token(&self) -> Option<String> {
        self.worker_token.as_deref().map(mask_worker_token)
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    pub fn negotiated_schema(&self) -> NegotiatedForgeSchema {
        self.negotiated_schema
    }

    /// Synchronizes negotiated schema and challenge state learned during an unlocked step
    /// back into the persistent client without clobbering concurrent `worker_token` updates.
    pub fn sync_session_from(&mut self, active: &ForgeHttpClient) {
        if self.base_url == active.base_url {
            self.negotiated_schema = active.negotiated_schema;
            self.last_job_id = active.last_job_id.clone();
            self.last_job_nonce = active.last_job_nonce.clone();
        }
    }

    /// Claims a 6-character user pairing code via `POST /api/miner/pair/claim`, returning the
    /// issued `ccw_...` worker token, `cc1_...` account handle, and `dev_...` device ID.
    pub fn claim_pairing_code(
        &self,
        pairing_code: &str,
        device_name: &str,
        platform: &str,
    ) -> Result<MinerPairClaimResponse, String> {
        let clean_code = pairing_code.trim().to_ascii_uppercase();
        if clean_code.is_empty() {
            return Err("pairing_code cannot be empty".to_string());
        }
        let ep = parse_forge_endpoint(&self.base_url, "/api/miner/pair/claim")?;
        if !endpoint_allows_bearer_token(&ep) {
            return Err(format!(
                "refusing to claim worker_token over non-loopback cleartext HTTP endpoint '{}'",
                self.base_url
            ));
        }
        let req_payload = MinerPairClaimRequest {
            pairing_code: clean_code,
            device_name: device_name.trim().to_string(),
            platform: platform.trim().to_string(),
        };
        let body_json = serde_json::to_string(&req_payload)
            .map_err(|e| format!("serialize pair claim error: {e}"))?;

        let (status, resp_body) =
            self.raw_request("POST", "/api/miner/pair/claim", Some(&body_json), false)?;
        if status != 200 {
            return Err(format!(
                "POST /api/miner/pair/claim returned HTTP {status}: {resp_body}"
            ));
        }

        serde_json::from_str(&resp_body)
            .map_err(|e| format!("decode /api/miner/pair/claim response failed: {e}"))
    }

    /// Fetches live CoCursive Compute Token (`Ŧ`) account & per-device balance via
    /// `GET /api/miner/worker/status` authenticated with `Authorization: Bearer <worker_token>`.
    pub fn fetch_worker_status(&self) -> Result<MinerWorkerStatus, String> {
        if self.worker_token.is_none() {
            return Err("worker_token is required for GET /api/miner/worker/status".to_string());
        }
        let ep = parse_forge_endpoint(&self.base_url, "/api/miner/worker/status")?;
        if !endpoint_allows_bearer_token(&ep) {
            return Err(format!(
                "refusing to transmit Authorization: Bearer token over non-loopback cleartext HTTP endpoint '{}'",
                self.base_url
            ));
        }
        let (status, resp_body) =
            self.raw_request("GET", "/api/miner/worker/status", None, true)?;
        if status != 200 {
            return Err(format!(
                "GET /api/miner/worker/status returned HTTP {status}: {resp_body}"
            ));
        }

        serde_json::from_str(&resp_body)
            .map_err(|e| format!("decode /api/miner/worker/status response failed: {e}"))
    }

    /// Pulls the current bottleneck regime job from `GET /api/apk-forge/job`, preserving any
    /// additive Proof-of-Useful-Compute `job_id` and `job_nonce` fields for subsequent submission.
    pub fn fetch_job(&mut self) -> Result<ApkForgeJob, String> {
        let (status, body) = self.raw_request("GET", "/api/apk-forge/job", None, true)?;
        if status != 200 {
            return Err(format!(
                "GET /api/apk-forge/job returned HTTP {status}: {body}"
            ));
        }

        let raw_val: serde_json::Value = serde_json::from_str(&body)
            .map_err(|e| format!("invalid JSON from /api/apk-forge/job: {e}"))?;
        if raw_val.get("weakest_regime").is_some() && raw_val.get("weakest_cell").is_none() {
            self.negotiated_schema = NegotiatedForgeSchema::RegimeAliased;
        } else {
            self.negotiated_schema = NegotiatedForgeSchema::ChronoCanonical;
        }

        let has_wire_telemetry = raw_val
            .get("telemetry")
            .map(|v| !v.is_null())
            .unwrap_or(false);
        let mut job: ApkForgeJob = serde_json::from_value(raw_val)
            .map_err(|e| format!("schema decode error on /api/apk-forge/job: {e}"))?;
        if job.extra_fields.contains_key("use_elite_telemetry") {
            job.telemetry = job.current_elite.telemetry;
        } else if !has_wire_telemetry {
            job.telemetry = PolicyInputs::zero();
        }

        self.last_job_id = job.job_id.clone();
        self.last_job_nonce = job.job_nonce.clone();
        Ok(job)
    }

    /// Submits a locally Canary-verified & Anchor-verified `PolicyProgram` to
    /// `POST /api/apk-forge/submit`, automatically echoing the latest `job_id` and `job_nonce`
    /// received from `fetch_job` when present.
    pub fn submit_winning_policy(
        &self,
        target_cell: RegimeCell,
        candidate: &PolicyProgram,
    ) -> Result<ApkForgeSubmitResult, String> {
        self.submit_policy_with_challenge(
            target_cell,
            candidate,
            self.last_job_id.clone(),
            self.last_job_nonce.clone(),
        )
    }

    /// Submits a locally verified `PolicyProgram` to `POST /api/apk-forge/submit` with explicit
    /// optional Proof-of-Useful-Compute `job_id` and `job_nonce` challenge fields.
    pub fn submit_policy_with_challenge(
        &self,
        target_cell: RegimeCell,
        candidate: &PolicyProgram,
        job_id: Option<String>,
        job_nonce: Option<String>,
    ) -> Result<ApkForgeSubmitResult, String> {
        let payload_json = match self.negotiated_schema {
            NegotiatedForgeSchema::ChronoCanonical => serde_json::to_string(&ApkForgeSubmitRequest {
                target_cell,
                candidate: candidate.clone(),
                job_id,
                job_nonce,
            })
            .map_err(|e| format!("serialize submit request error: {e}"))?,
            NegotiatedForgeSchema::RegimeAliased => {
                let mut obj = serde_json::Map::new();
                obj.insert(
                    "target_cell".to_string(),
                    serde_json::to_value(target_cell).unwrap_or(serde_json::Value::Null),
                );
                obj.insert(
                    "target_regime".to_string(),
                    serde_json::to_value(target_cell).unwrap_or(serde_json::Value::Null),
                );
                obj.insert(
                    "candidate".to_string(),
                    serde_json::to_value(candidate).unwrap_or(serde_json::Value::Null),
                );
                if let Some(jid) = job_id {
                    obj.insert("job_id".to_string(), serde_json::Value::String(jid));
                }
                if let Some(jnonce) = job_nonce {
                    obj.insert("job_nonce".to_string(), serde_json::Value::String(jnonce));
                }
                serde_json::Value::Object(obj).to_string()
            }
        };

        let (status, body) =
            self.raw_request("POST", "/api/apk-forge/submit", Some(&payload_json), true)?;
        if status != 200 {
            return Err(format!(
                "POST /api/apk-forge/submit returned HTTP {status}: {body}"
            ));
        }

        serde_json::from_str(&body)
            .map_err(|e| format!("decode /api/apk-forge/submit response failed: {e}"))
    }

    fn connect_tcp(&self, host: &str, port: u16, require_loopback_ip: bool) -> Result<TcpStream, String> {
        let addrs: Vec<SocketAddr> = (host, port)
            .to_socket_addrs()
            .map_err(|e| format!("resolve {host}:{port} failed: {e}"))?
            .filter(|a| !require_loopback_ip || a.ip().is_loopback())
            .collect();
        if addrs.is_empty() {
            return Err(if require_loopback_ip {
                format!("refusing cleartext connection: {host}:{port} did not resolve to a loopback IP")
            } else {
                format!("no IP address resolved for {host}:{port}")
            });
        }

        let mut last_err = String::new();
        for addr in addrs {
            match TcpStream::connect_timeout(&addr, self.timeout) {
                Ok(stream) => {
                    let _ = stream.set_nodelay(true);
                    let _ = stream.set_read_timeout(Some(self.timeout));
                    let _ = stream.set_write_timeout(Some(self.timeout));
                    return Ok(stream);
                }
                Err(e) => {
                    last_err = format!("connect {addr} failed: {e}");
                }
            }
        }
        Err(last_err)
    }

    /// Builds an outbound HTTP/1.1 request frame, automatically suppressing `Authorization: Bearer`
    /// on any non-loopback cleartext `http://` endpoint so `ccw_...` secrets never traverse
    /// unencrypted non-loopback links.
    pub fn build_http11_request(
        &self,
        ep: &ParsedForgeEndpoint,
        method: &str,
        json_body: Option<&str>,
        include_auth: bool,
    ) -> String {
        let auth_header_line = if include_auth && endpoint_allows_bearer_token(ep) {
            match self.worker_token.as_deref() {
                Some(tok) => format!("Authorization: Bearer {tok}\r\n"),
                None => String::new(),
            }
        } else {
            String::new()
        };

        match json_body {
            Some(body) => format!(
                "{method} {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: {FORGE_USER_AGENT}\r\n{auth_header_line}Accept: application/json\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{body}",
                ep.full_path,
                ep.host_header,
                body.len()
            ),
            None => format!(
                "{method} {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: {FORGE_USER_AGENT}\r\n{auth_header_line}Accept: application/json\r\nConnection: keep-alive\r\n\r\n",
                ep.full_path,
                ep.host_header
            ),
        }
    }

    fn take_pooled_conn(&self, ep: &ParsedForgeEndpoint) -> Option<ForgeTransport> {
        let mut guard = self.pooled_conn.lock().ok()?;
        let cached = guard.take()?;
        if cached.is_https == ep.is_https
            && cached.host.eq_ignore_ascii_case(&ep.host)
            && cached.port == ep.port
        {
            cached.transport.set_io_timeouts(self.timeout);
            Some(cached.transport)
        } else {
            None
        }
    }

    fn put_pooled_conn(&self, ep: &ParsedForgeEndpoint, transport: ForgeTransport) {
        if let Ok(mut guard) = self.pooled_conn.lock() {
            *guard = Some(PooledForgeConn {
                is_https: ep.is_https,
                host: ep.host.clone(),
                port: ep.port,
                transport,
            });
        }
    }

    fn connect_transport(&self, ep: &ParsedForgeEndpoint) -> Result<ForgeTransport, String> {
        #[cfg(target_os = "android")]
        if !endpoint_allowed_by_android_network_policy(ep) {
            return Err(format!(
                "cleartext HTTP to non-loopback host '{}' is blocked by Android network security policy; use https://",
                ep.host
            ));
        }
        let require_loopback_ip = !ep.is_https && is_loopback_bearer_allowed_host(&ep.host);
        let tcp_stream = self.connect_tcp(&ep.host, ep.port, require_loopback_ip)?;
        if ep.is_https {
            let tls_cfg = shared_tls_config()?;
            let server_name = ServerName::try_from(ep.host.clone())
                .map_err(|e| format!("invalid TLS SNI server name '{}': {e}", ep.host))?;
            let tls_conn = rustls::ClientConnection::new(tls_cfg, server_name)
                .map_err(|e| format!("TLS session init failed for {}: {e}", ep.host))?;
            let tls_stream = rustls::StreamOwned::new(tls_conn, tcp_stream);
            Ok(ForgeTransport::Tls(Box::new(tls_stream)))
        } else {
            Ok(ForgeTransport::Plain(tcp_stream))
        }
    }

    fn raw_request(
        &self,
        method: &str,
        path: &str,
        json_body: Option<&str>,
        include_auth: bool,
    ) -> Result<(u16, String), String> {
        let ep = parse_forge_endpoint(&self.base_url, path)?;
        let req = self.build_http11_request(&ep, method, json_body, include_auth);

        // Attempt to reuse an idle HTTP/1.1 Keep-Alive connection first, falling back to 1
        // transparent reconnect retry if the peer/Caddy closed the idle socket.
        if let Some(mut pooled) = self.take_pooled_conn(&ep) {
            match exchange_http11_keepalive(&mut pooled, req.as_bytes()) {
                Ok((status, body, can_reuse)) => {
                    if can_reuse {
                        self.put_pooled_conn(&ep, pooled);
                    }
                    return Ok((status, body));
                }
                Err(KeepAliveExchangeError::StaleIdleConnection(_)) => {
                    // Peer closed idle keep-alive socket before sending any response headers;
                    // drop `pooled` and transparently reconnect once below.
                }
                Err(KeepAliveExchangeError::Fatal(err)) => {
                    return Err(err);
                }
            }
        }

        let mut fresh = self.connect_transport(&ep)?;
        let (status, body, can_reuse) = exchange_http11_keepalive(&mut fresh, req.as_bytes())
            .map_err(|e| e.into_message())?;
        if can_reuse {
            self.put_pooled_conn(&ep, fresh);
        }
        Ok((status, body))
    }
}

#[derive(Debug)]
enum KeepAliveExchangeError {
    StaleIdleConnection(String),
    Fatal(String),
}

impl KeepAliveExchangeError {
    fn into_message(self) -> String {
        match self {
            KeepAliveExchangeError::StaleIdleConnection(m)
            | KeepAliveExchangeError::Fatal(m) => m,
        }
    }
}

#[cfg(test)]
pub(crate) fn exchange_http11_over_stream<S: Read + Write>(
    stream: &mut S,
    req_bytes: &[u8],
) -> Result<(u16, String), String> {
    exchange_http11_keepalive(stream, req_bytes)
        .map(|(status, body, _)| (status, body))
        .map_err(|e| e.into_message())
}

fn exchange_http11_keepalive<S: Read + Write>(
    stream: &mut S,
    req_bytes: &[u8],
) -> Result<(u16, String, bool), KeepAliveExchangeError> {
    stream
        .write_all(req_bytes)
        .map_err(|e| KeepAliveExchangeError::StaleIdleConnection(format!("HTTP write failed: {e}")))?;
    stream
        .flush()
        .map_err(|e| KeepAliveExchangeError::StaleIdleConnection(format!("HTTP flush failed: {e}")))?;

    let mut resp_bytes = Vec::with_capacity(4096);
    let mut chunk = [0u8; 2048];
    let mut header_end_idx: Option<usize> = None;
    let mut expected_content_len: Option<usize> = None;
    let mut is_chunked = false;
    let mut is_http11 = false;
    let mut server_sent_conn_close = false;
    let mut saw_eof = false;
    let mut exact_end_idx: Option<usize> = None;

    loop {
        match stream.read(&mut chunk) {
            Ok(0) => {
                saw_eof = true;
                break;
            }
            Ok(n) => {
                if resp_bytes.len().saturating_add(n) > MAX_HTTP_RESPONSE_BYTES {
                    return Err(KeepAliveExchangeError::Fatal(format!(
                        "HTTP response exceeded MAX_HTTP_RESPONSE_BYTES ({} bytes)",
                        MAX_HTTP_RESPONSE_BYTES
                    )));
                }
                resp_bytes.extend_from_slice(&chunk[..n]);
            }
            Err(e)
                if e.kind() == ErrorKind::UnexpectedEof
                    && header_end_idx.is_some()
                    && expected_content_len.is_none() =>
            {
                saw_eof = true;
                break;
            }
            Err(e) => {
                let msg = format!("HTTP read failed: {e}");
                return if resp_bytes.is_empty() {
                    Err(KeepAliveExchangeError::StaleIdleConnection(msg))
                } else {
                    Err(KeepAliveExchangeError::Fatal(msg))
                };
            }
        }

        if header_end_idx.is_none() {
            if let Some(pos) = resp_bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                let body_start = pos + 4;
                header_end_idx = Some(body_start);
                let hdr_txt = String::from_utf8_lossy(&resp_bytes[..pos]);
                let mut lines = hdr_txt.lines();
                if let Some(status_line) = lines.next() {
                    is_http11 = status_line
                        .trim_start()
                        .get(..8)
                        .map(|p| p.eq_ignore_ascii_case("HTTP/1.1"))
                        .unwrap_or(false);
                }
                for line in lines {
                    if let Some((k, v)) = line.split_once(':') {
                        let key = k.trim();
                        if key.eq_ignore_ascii_case("content-length") {
                            let raw_clen = v.trim();
                            let parsed_u64 = raw_clen.parse::<u64>().map_err(|_| {
                                KeepAliveExchangeError::Fatal(format!(
                                    "invalid HTTP Content-Length header '{raw_clen}'"
                                ))
                            })?;
                            let total_needed = (body_start as u64).saturating_add(parsed_u64);
                            if parsed_u64 > (MAX_HTTP_RESPONSE_BYTES as u64)
                                || total_needed > (MAX_HTTP_RESPONSE_BYTES as u64)
                            {
                                return Err(KeepAliveExchangeError::Fatal(format!(
                                    "HTTP Content-Length ({parsed_u64} bytes) exceeds MAX_HTTP_RESPONSE_BYTES ({} bytes)",
                                    MAX_HTTP_RESPONSE_BYTES
                                )));
                            }
                            expected_content_len = Some(parsed_u64 as usize);
                        } else if key.eq_ignore_ascii_case("transfer-encoding")
                            && v.to_ascii_lowercase().contains("chunked")
                        {
                            is_chunked = true;
                        } else if key.eq_ignore_ascii_case("connection") {
                            if v.split(',')
                                .any(|tok| tok.trim().eq_ignore_ascii_case("close"))
                            {
                                server_sent_conn_close = true;
                            }
                        }
                    }
                }
            }
        }

        if let (Some(body_start), Some(clen)) = (header_end_idx, expected_content_len) {
            if resp_bytes.len() >= body_start + clen {
                exact_end_idx = Some(body_start + clen);
                break;
            }
        } else if let Some(body_start) = header_end_idx {
            if is_chunked {
                if let Some(chunk_end_rel) =
                    find_chunked_body_end(&resp_bytes[body_start..]).map_err(KeepAliveExchangeError::Fatal)?
                {
                    exact_end_idx = Some(body_start + chunk_end_rel);
                    break;
                }
            }
        }
    }

    if resp_bytes.is_empty() {
        return Err(KeepAliveExchangeError::StaleIdleConnection(
            "HTTP keep-alive socket closed by peer before response headers".to_string(),
        ));
    }

    let had_extra_trailing_bytes = exact_end_idx
        .map(|end| resp_bytes.len() > end)
        .unwrap_or(false);
    if let Some(end) = exact_end_idx {
        resp_bytes.truncate(end);
    }

    let Some(body_start) = header_end_idx else {
        return Err(KeepAliveExchangeError::Fatal(
            "malformed HTTP response missing header separator".to_string(),
        ));
    };

    let header_end = body_start - 4;
    let headers_str = String::from_utf8_lossy(&resp_bytes[..header_end]);
    let status_code = headers_str
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .ok_or_else(|| {
            KeepAliveExchangeError::Fatal("malformed HTTP status line".to_string())
        })?;

    let raw_body_bytes = &resp_bytes[body_start..];
    let decoded_body_bytes = if is_chunked
        || headers_str
            .to_ascii_lowercase()
            .contains("transfer-encoding: chunked")
    {
        decode_chunked_body_bytes(raw_body_bytes).map_err(KeepAliveExchangeError::Fatal)?
    } else {
        if let Some(clen) = expected_content_len {
            if raw_body_bytes.len() < clen {
                return Err(KeepAliveExchangeError::Fatal(format!(
                    "truncated HTTP response body ({} < {clen} bytes)",
                    raw_body_bytes.len()
                )));
            }
        }
        let effective_len = expected_content_len.unwrap_or(raw_body_bytes.len());
        if effective_len > MAX_HTTP_RESPONSE_BYTES {
            return Err(KeepAliveExchangeError::Fatal(format!(
                "HTTP response body exceeded MAX_HTTP_RESPONSE_BYTES ({} bytes)",
                MAX_HTTP_RESPONSE_BYTES
            )));
        }
        raw_body_bytes[..effective_len].to_vec()
    };

    let decoded_body = match String::from_utf8(decoded_body_bytes) {
        Ok(valid) => valid,
        Err(err) => String::from_utf8_lossy(err.as_bytes()).into_owned(),
    };

    let can_reuse = is_http11
        && !server_sent_conn_close
        && !saw_eof
        && exact_end_idx.is_some()
        && !had_extra_trailing_bytes;

    Ok((status_code, decoded_body, can_reuse))
}

fn find_chunked_body_end(body: &[u8]) -> Result<Option<usize>, String> {
    let mut cursor = 0usize;
    let mut total_decoded = 0usize;
    while cursor < body.len() {
        let Some(rel_eol) = body[cursor..].windows(2).position(|w| w == b"\r\n") else {
            return Ok(None);
        };
        let line_end = cursor + rel_eol;
        let line_str = core::str::from_utf8(&body[cursor..line_end])
            .map_err(|_| "non-ASCII HTTP chunk header".to_string())?;
        let hex_part = line_str.split(';').next().unwrap_or("").trim();
        if hex_part.is_empty() {
            return Err("empty HTTP chunk length header".to_string());
        }
        let chunk_len = usize::from_str_radix(hex_part, 16)
            .map_err(|_| format!("malformed HTTP chunked length '{hex_part}'"))?;
        total_decoded = total_decoded
            .checked_add(chunk_len)
            .ok_or_else(|| "HTTP chunked length overflow".to_string())?;
        if chunk_len > MAX_HTTP_RESPONSE_BYTES || total_decoded > MAX_HTTP_RESPONSE_BYTES {
            return Err(format!(
                "HTTP chunked body exceeded MAX_HTTP_RESPONSE_BYTES ({} bytes)",
                MAX_HTTP_RESPONSE_BYTES
            ));
        }
        let data_start = line_end + 2;
        if chunk_len == 0 {
            if body.len() >= data_start + 2 && &body[data_start..data_start + 2] == b"\r\n" {
                return Ok(Some(data_start + 2));
            }
            if let Some(tr_end) = body[data_start..].windows(4).position(|w| w == b"\r\n\r\n") {
                return Ok(Some(data_start + tr_end + 4));
            }
            return Ok(None);
        }
        let next_chunk = data_start
            .checked_add(chunk_len)
            .and_then(|end| end.checked_add(2))
            .ok_or_else(|| "HTTP chunk frame offset overflow".to_string())?;
        if body.len() < next_chunk {
            return Ok(None);
        }
        if &body[data_start + chunk_len..next_chunk] != b"\r\n" {
            return Err("malformed HTTP chunk frame missing trailing CRLF".to_string());
        }
        cursor = next_chunk;
    }
    Ok(None)
}

/// Reassembles HTTP/1.1 `Transfer-Encoding: chunked` payloads strictly on raw wire bytes (`&[u8]`)
/// *before* UTF-8 decoding so multi-byte codepoints (e.g. `Ŧ` `0xC5 0xA6` or 4-byte UTF-8)
/// split mid-character across chunk boundaries never panic or corrupt into `U+FFFD`.
pub(crate) fn decode_chunked_body_bytes(input: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(input.len().min(MAX_HTTP_RESPONSE_BYTES));
    let mut cursor = 0usize;
    let mut saw_terminal_chunk = false;

    while cursor < input.len() {
        let Some(rel_eol) = input[cursor..].windows(2).position(|w| w == b"\r\n") else {
            return Err("truncated HTTP chunked header missing CRLF".to_string());
        };
        let line_end = cursor + rel_eol;
        let line_str = core::str::from_utf8(&input[cursor..line_end])
            .map_err(|_| "non-ASCII HTTP chunk length line".to_string())?;
        let trimmed = line_str.split(';').next().unwrap_or("").trim();
        if trimmed.is_empty() {
            return Err("empty HTTP chunk length header".to_string());
        }
        let chunk_len = usize::from_str_radix(trimmed, 16)
            .map_err(|_| format!("malformed HTTP chunked length '{trimmed}'"))?;
        if chunk_len > MAX_HTTP_RESPONSE_BYTES
            || out.len().saturating_add(chunk_len) > MAX_HTTP_RESPONSE_BYTES
        {
            return Err(format!(
                "HTTP chunked body exceeded MAX_HTTP_RESPONSE_BYTES ({} bytes)",
                MAX_HTTP_RESPONSE_BYTES
            ));
        }

        let data_start = line_end + 2;
        if chunk_len == 0 {
            if input.len() >= data_start + 2 && &input[data_start..data_start + 2] == b"\r\n" {
                saw_terminal_chunk = true;
                break;
            }
            if input[data_start..].windows(4).any(|w| w == b"\r\n\r\n") {
                saw_terminal_chunk = true;
                break;
            }
            return Err("truncated HTTP chunked trailer missing final CRLF".to_string());
        }

        let data_end = data_start
            .checked_add(chunk_len)
            .ok_or_else(|| "HTTP chunk data offset overflow".to_string())?;
        let next_chunk = data_end
            .checked_add(2)
            .ok_or_else(|| "HTTP chunk CRLF offset overflow".to_string())?;
        if input.len() < next_chunk {
            return Err("truncated HTTP chunked response body".to_string());
        }
        if &input[data_end..next_chunk] != b"\r\n" {
            return Err("malformed HTTP chunk frame missing trailing CRLF".to_string());
        }
        out.extend_from_slice(&input[data_start..data_end]);
        cursor = next_chunk;
    }

    if !saw_terminal_chunk {
        return Err("truncated HTTP chunked response missing terminating 0-chunk".to_string());
    }
    Ok(out)
}
