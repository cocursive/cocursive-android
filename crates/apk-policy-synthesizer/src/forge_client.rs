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
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// Default WAN-resilient socket connect/read/write timeout (8,000 ms).
pub const DEFAULT_FORGE_TIMEOUT_MS: u64 = 8_000;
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
    RegimeCell::TranscontinentalMobile.canonical_inputs()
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
    if lower == "localhost" || lower.ends_with(".localhost") || lower.ends_with(".local") {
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

/// Normalizes a Forge server URL:
/// - Preserves explicit `https://` or `http://` prefixes (stripping trailing `/`),
/// - Defaults bare domain names (e.g. `cocursive.com`) to `https://`,
/// - Defaults bare private/localhost IPs (`127.0.0.1`, `192.168.x.x`, `10.x.x.x`, `localhost`)
///   or bare endpoints with non-443 custom ports (`domain:8080`, `192.168.1.5:8080`) to `http://`.
pub fn normalize_forge_base_url(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return "https://cocursive.com".to_string();
    }
    if trimmed.len() >= 8 && trimmed[..8].eq_ignore_ascii_case("https://") {
        return format!("https://{}", trimmed[8..].trim_end_matches('/'));
    }
    if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("http://") {
        return format!("http://{}", trimmed[7..].trim_end_matches('/'));
    }

    let authority = trimmed.split('/').next().unwrap_or(trimmed);
    let scheme = match split_authority_host_port(authority) {
        Ok((host_only, _, Some(port))) => {
            if port == 443 && !is_private_or_localhost_host(&host_only) {
                "https"
            } else {
                "http"
            }
        }
        Ok((host_only, _, None)) => {
            if is_private_or_localhost_host(&host_only) {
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

/// Native HTTPS (`rustls` + `webpki-roots`) and HTTP/1.1 Forge & Miner Ledger client.
#[derive(Clone)]
pub struct ForgeHttpClient {
    base_url: String,
    timeout: Duration,
    negotiated_schema: NegotiatedForgeSchema,
    worker_token: Option<String>,
    last_job_id: Option<String>,
    last_job_nonce: Option<String>,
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

        let mut job: ApkForgeJob = serde_json::from_value(raw_val)
            .map_err(|e| format!("schema decode error on /api/apk-forge/job: {e}"))?;
        if job.extra_fields.contains_key("use_elite_telemetry") {
            job.telemetry = job.current_elite.telemetry;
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

    fn connect_tcp(&self, host: &str, port: u16) -> Result<TcpStream, String> {
        let addrs: Vec<SocketAddr> = (host, port)
            .to_socket_addrs()
            .map_err(|e| format!("resolve {host}:{port} failed: {e}"))?
            .collect();
        if addrs.is_empty() {
            return Err(format!("no IP address resolved for {host}:{port}"));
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

    fn raw_request(
        &self,
        method: &str,
        path: &str,
        json_body: Option<&str>,
        include_auth: bool,
    ) -> Result<(u16, String), String> {
        let ep = parse_forge_endpoint(&self.base_url, path)?;
        let auth_header_line = if include_auth {
            match self.worker_token.as_deref() {
                Some(tok) => format!("Authorization: Bearer {tok}\r\n"),
                None => String::new(),
            }
        } else {
            String::new()
        };

        let req = match json_body {
            Some(body) => format!(
                "{method} {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: AetherMesh-Optimizer/0.4.0\r\n{auth_header_line}Accept: application/json\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                ep.full_path,
                ep.host_header,
                body.len()
            ),
            None => format!(
                "{method} {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: AetherMesh-Optimizer/0.4.0\r\n{auth_header_line}Accept: application/json\r\nConnection: close\r\n\r\n",
                ep.full_path,
                ep.host_header
            ),
        };

        let mut tcp_stream = self.connect_tcp(&ep.host, ep.port)?;

        if ep.is_https {
            let tls_cfg = shared_tls_config()?;
            let server_name = ServerName::try_from(ep.host.clone())
                .map_err(|e| format!("invalid TLS SNI server name '{}': {e}", ep.host))?;
            let tls_conn = rustls::ClientConnection::new(tls_cfg, server_name)
                .map_err(|e| format!("TLS session init failed for {}: {e}", ep.host))?;
            let mut tls_stream = rustls::StreamOwned::new(tls_conn, tcp_stream);
            exchange_http11_over_stream(&mut tls_stream, req.as_bytes())
        } else {
            exchange_http11_over_stream(&mut tcp_stream, req.as_bytes())
        }
    }
}

fn exchange_http11_over_stream<S: Read + Write>(
    stream: &mut S,
    req_bytes: &[u8],
) -> Result<(u16, String), String> {
    stream
        .write_all(req_bytes)
        .map_err(|e| format!("HTTP write failed: {e}"))?;
    stream
        .flush()
        .map_err(|e| format!("HTTP flush failed: {e}"))?;

    let mut resp_bytes = Vec::with_capacity(4096);
    let mut chunk = [0u8; 2048];
    let mut header_end_idx: Option<usize> = None;
    let mut expected_content_len: Option<usize> = None;
    let mut is_chunked = false;

    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                resp_bytes.extend_from_slice(&chunk[..n]);
            }
            Err(e)
                if e.kind() == ErrorKind::UnexpectedEof
                    && header_end_idx.is_some()
                    && expected_content_len.is_none() =>
            {
                break;
            }
            Err(e) => return Err(format!("HTTP read failed: {e}")),
        }

        if header_end_idx.is_none() {
            if let Some(pos) = resp_bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                let body_start = pos + 4;
                header_end_idx = Some(body_start);
                let hdr_txt = String::from_utf8_lossy(&resp_bytes[..pos]);
                for line in hdr_txt.lines() {
                    if let Some((k, v)) = line.split_once(':') {
                        if k.trim().eq_ignore_ascii_case("content-length") {
                            expected_content_len = v.trim().parse::<usize>().ok();
                        } else if k.trim().eq_ignore_ascii_case("transfer-encoding")
                            && v.to_ascii_lowercase().contains("chunked")
                        {
                            is_chunked = true;
                        }
                    }
                }
            }
        }

        if let (Some(body_start), Some(clen)) = (header_end_idx, expected_content_len) {
            if resp_bytes.len() >= body_start + clen {
                resp_bytes.truncate(body_start + clen);
                break;
            }
        } else if let Some(body_start) = header_end_idx {
            if is_chunked && chunked_payload_complete(&resp_bytes[body_start..]) {
                break;
            }
        }
    }

    let resp_str = String::from_utf8_lossy(&resp_bytes).into_owned();
    let (headers, raw_body) = resp_str
        .split_once("\r\n\r\n")
        .ok_or_else(|| "malformed HTTP response missing header separator".to_string())?;
    let status_code = headers
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .ok_or_else(|| "malformed HTTP status line".to_string())?;

    let decoded_body = if is_chunked
        || headers
            .to_ascii_lowercase()
            .contains("transfer-encoding: chunked")
    {
        decode_chunked_body(raw_body)
    } else {
        raw_body.to_string()
    };

    Ok((status_code, decoded_body))
}

fn chunked_payload_complete(body: &[u8]) -> bool {
    body.ends_with(b"0\r\n\r\n")
}

fn decode_chunked_body(mut input: &str) -> String {
    let mut out = String::new();
    while let Some((len_hex, rest)) = input.split_once("\r\n") {
        let trimmed = len_hex.split(';').next().unwrap_or("").trim();
        let Ok(chunk_len) = usize::from_str_radix(trimmed, 16) else {
            break;
        };
        if chunk_len == 0 || rest.len() < chunk_len {
            break;
        }
        out.push_str(&rest[..chunk_len]);
        let after = &rest[chunk_len..];
        input = after.strip_prefix("\r\n").unwrap_or(after);
    }
    if out.is_empty() {
        input.to_string()
    } else {
        out
    }
}
