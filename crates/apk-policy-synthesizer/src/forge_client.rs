// /crates/apk-policy-synthesizer/src/forge_client.rs
use crate::evolutionary_dsl::{
    AnchorRejectReason, CandidateEvaluation, CellEliteEntry, FailedHypothesis, PolicyInputs,
    PolicyProgram, RegimeCell, IMMUTABLE_ANCHOR_MIN_COSINE, MAX_VM_STEPS,
};
use rustls::pki_types::ServerName;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// Default WAN-resilient socket connect/read/write timeout (8,000 ms).
pub const DEFAULT_FORGE_TIMEOUT_MS: u64 = 8_000;

fn default_min_cosine() -> f32 {
    IMMUTABLE_ANCHOR_MIN_COSINE
}

fn default_max_vm_steps() -> usize {
    MAX_VM_STEPS
}

/// Flexible wire schema for `GET /api/apk-forge/job` matching `aethermesh-chrono` while
/// supporting `weakest_regime` / `failed_hypotheses` aliases and inspectable raw JSON fields.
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
    #[serde(flatten)]
    pub extra_fields: BTreeMap<String, serde_json::Value>,
}

fn default_telemetry_fallback() -> PolicyInputs {
    RegimeCell::TranscontinentalMobile.canonical_inputs()
}

/// Outbound request body for `POST /api/apk-forge/submit`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApkForgeSubmitRequest {
    pub target_cell: RegimeCell,
    pub candidate: PolicyProgram,
}

/// Inbound response body from `POST /api/apk-forge/submit`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApkForgeSubmitResult {
    pub promoted: bool,
    #[serde(alias = "target_regime", alias = "regime")]
    pub target_cell: RegimeCell,
    pub evaluation: Option<CandidateEvaluation>,
    pub reject_reason: Option<AnchorRejectReason>,
    #[serde(default)]
    pub incumbent_tps: f32,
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

/// Native HTTPS (`rustls` + `webpki-roots`) and HTTP/1.1 Forge client for Android NDK & CLI nodes.
#[derive(Clone, Debug)]
pub struct ForgeHttpClient {
    base_url: String,
    timeout: Duration,
    negotiated_schema: NegotiatedForgeSchema,
}

impl ForgeHttpClient {
    pub fn new(base_url: impl Into<String>) -> Self {
        let raw = base_url.into();
        let url = normalize_forge_base_url(&raw);
        Self {
            base_url: url,
            timeout: Duration::from_millis(DEFAULT_FORGE_TIMEOUT_MS),
            negotiated_schema: NegotiatedForgeSchema::ChronoCanonical,
        }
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

    /// Pulls the current bottleneck regime job from `GET /api/apk-forge/job` and automatically
    /// negotiates wire field conventions from the raw JSON payload.
    pub fn fetch_job(&mut self) -> Result<ApkForgeJob, String> {
        let (status, body) = self.raw_request("GET", "/api/apk-forge/job", None)?;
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
        Ok(job)
    }

    /// Submits a locally Canary-verified & Anchor-verified winning `PolicyProgram` to
    /// `POST /api/apk-forge/submit`.
    pub fn submit_winning_policy(
        &self,
        target_cell: RegimeCell,
        candidate: &PolicyProgram,
    ) -> Result<ApkForgeSubmitResult, String> {
        let payload_json = match self.negotiated_schema {
            NegotiatedForgeSchema::ChronoCanonical => serde_json::to_string(&ApkForgeSubmitRequest {
                target_cell,
                candidate: candidate.clone(),
            })
            .map_err(|e| format!("serialize submit request error: {e}"))?,
            NegotiatedForgeSchema::RegimeAliased => serde_json::json!({
                "target_cell": target_cell,
                "target_regime": target_cell,
                "candidate": candidate,
            })
            .to_string(),
        };

        let (status, body) =
            self.raw_request("POST", "/api/apk-forge/submit", Some(&payload_json))?;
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
    ) -> Result<(u16, String), String> {
        let ep = parse_forge_endpoint(&self.base_url, path)?;
        let req = match json_body {
            Some(body) => format!(
                "{method} {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: AetherMesh-Optimizer/0.3.0\r\nAccept: application/json\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                ep.full_path,
                ep.host_header,
                body.len()
            ),
            None => format!(
                "{method} {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: AetherMesh-Optimizer/0.3.0\r\nAccept: application/json\r\nConnection: close\r\n\r\n",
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
                // Some TLS servers close the TCP socket after sending response payload without close_notify.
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
