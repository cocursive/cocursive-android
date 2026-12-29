// /crates/apk-policy-synthesizer/src/forge_client.rs
use crate::evolutionary_dsl::{
    AnchorRejectReason, CandidateEvaluation, CellEliteEntry, FailedHypothesis, PolicyInputs,
    PolicyProgram, RegimeCell, IMMUTABLE_ANCHOR_MIN_COSINE, MAX_VM_STEPS,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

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

/// Lightweight zero-dependency HTTP/1.1 Forge client for Android NDK & headless CLI workers.
#[derive(Clone, Debug)]
pub struct ForgeHttpClient {
    base_url: String,
    timeout: Duration,
    negotiated_schema: NegotiatedForgeSchema,
}

impl ForgeHttpClient {
    pub fn new(base_url: impl Into<String>) -> Self {
        let mut url = base_url.into().trim().trim_end_matches('/').to_string();
        if !url.starts_with("http://") {
            url = format!("http://{url}");
        }
        Self {
            base_url: url,
            timeout: Duration::from_millis(3500),
            negotiated_schema: NegotiatedForgeSchema::ChronoCanonical,
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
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
        // Ensure telemetry matches current_elite if top-level telemetry was omitted by an aliased server.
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

        let (status, body) = self.raw_request("POST", "/api/apk-forge/submit", Some(&payload_json))?;
        if status != 200 {
            return Err(format!(
                "POST /api/apk-forge/submit returned HTTP {status}: {body}"
            ));
        }

        serde_json::from_str(&body)
            .map_err(|e| format!("decode /api/apk-forge/submit response failed: {e}"))
    }

    fn raw_request(
        &self,
        method: &str,
        path: &str,
        json_body: Option<&str>,
    ) -> Result<(u16, String), String> {
        let stripped = self
            .base_url
            .strip_prefix("http://")
            .ok_or_else(|| "base_url must begin with http://".to_string())?;
        let (host_port, base_prefix) = match stripped.split_once('/') {
            Some((hp, rest)) => (hp, format!("/{}", rest.trim_end_matches('/'))),
            None => (stripped, String::new()),
        };
        let full_path = format!("{base_prefix}{path}");
        let connect_target = if host_port.contains(':') {
            host_port.to_string()
        } else {
            format!("{host_port}:80")
        };

        let addr: SocketAddr = connect_target
            .to_socket_addrs()
            .map_err(|e| format!("resolve {connect_target} failed: {e}"))?
            .next()
            .ok_or_else(|| format!("no IP address resolved for {connect_target}"))?;

        let mut stream = TcpStream::connect_timeout(&addr, self.timeout)
            .map_err(|e| format!("connect {addr} failed: {e}"))?;
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(self.timeout));
        let _ = stream.set_write_timeout(Some(self.timeout));

        let req = match json_body {
            Some(body) => format!(
                "{method} {full_path} HTTP/1.1\r\nHost: {host_port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
            None => format!(
                "{method} {full_path} HTTP/1.1\r\nHost: {host_port}\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
            ),
        };
        stream
            .write_all(req.as_bytes())
            .map_err(|e| format!("HTTP write failed: {e}"))?;

        let mut resp_bytes = Vec::with_capacity(4096);
        let mut chunk = [0u8; 2048];
        let mut header_end_idx: Option<usize> = None;
        let mut expected_content_len: Option<usize> = None;

        loop {
            let n = stream
                .read(&mut chunk)
                .map_err(|e| format!("HTTP read failed: {e}"))?;
            if n == 0 {
                break;
            }
            resp_bytes.extend_from_slice(&chunk[..n]);

            if header_end_idx.is_none() {
                if let Some(pos) = resp_bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                    let body_start = pos + 4;
                    header_end_idx = Some(body_start);
                    let hdr_txt = String::from_utf8_lossy(&resp_bytes[..pos]);
                    for line in hdr_txt.lines() {
                        if let Some((k, v)) = line.split_once(':') {
                            if k.trim().eq_ignore_ascii_case("content-length") {
                                expected_content_len = v.trim().parse::<usize>().ok();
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

        let decoded_body = if headers
            .to_ascii_lowercase()
            .contains("transfer-encoding: chunked")
        {
            decode_chunked_body(raw_body)
        } else {
            raw_body.to_string()
        };

        Ok((status_code, decoded_body))
    }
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
