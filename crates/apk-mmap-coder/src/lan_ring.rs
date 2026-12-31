// /crates/apk-mmap-coder/src/lan_ring.rs
use crate::mmap_gguf::{
    f16_to_f32, f32_to_f16, GgufFlashVault, ResidentMemoryMeter, Top8LogitPacket, TOP8_WIRE_BYTES,
    VOCAB_SPLIT_WAYS,
};
use apk_hardware_guard::thermal_ram::{
    compute_lmkd_ram_budget, DeviceRamTier, LmkdRamBudget, ProcMemInfo, CANARY_SANDBOX_MAX_MB,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Default local Wi-Fi UDP multicast discovery group for AetherMesh APK Optimizer nodes.
pub const DEFAULT_MULTICAST_GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 77, 88);
/// Default UDP discovery port.
pub const DEFAULT_DISCOVERY_PORT: u16 = 47888;

/// Dynamic role assigned to each simulated loopback or LAN stage node in the 2-4 node ring.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RingNodeRole {
    /// 4-8 GB RAM Anchor tier: hosts 60-85% of synthetic `Q4_0` blocks + grammar-masked AST seed sampler.
    HeavyCoderAnchor,
    /// 1-2 GB RAM Edge tier: hosts 1-4 lightweight flash-windowed blocks + mandatory 64 MB Canary Judge.
    EdgeSliceCanaryJudge,
}

/// Discovery beacon broadcast over local Wi-Fi UDP (or exchanged via manual IP fallback).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanPeerBeacon {
    pub node_id: String,
    pub total_ram_mb: u64,
    pub available_ram_mb: u64,
    pub pointer_width_bits: u32,
    pub soc_identifier: String,
    pub tcp_pipeline_addr: SocketAddr,
}

/// Planned layer slice, vocabulary partition slice, and Canary duty for one phone in the ring.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhoneStageAssignment {
    pub node_id: String,
    pub role: RingNodeRole,
    pub tier: DeviceRamTier,
    pub total_ram_mb: u64,
    pub tcp_pipeline_addr: SocketAddr,
    pub layer_start: usize,
    pub layer_end: usize,
    pub vocab_partitions: Vec<usize>,
    pub is_primary_sampler_anchor: bool,
    pub is_mandatory_canary_judge: bool,
}

impl PhoneStageAssignment {
    pub fn layer_count(&self) -> usize {
        self.layer_end.saturating_sub(self.layer_start)
    }
}

/// Complete asymmetric pipeline & distributed `lm_head` schedule across 2-4 heterogeneous phones.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AsymmetricRingPlan {
    pub total_layers: usize,
    pub stages: Vec<PhoneStageAssignment>,
    pub heavy_anchor_layer_share_pct: f32,
    pub primary_anchor_node_id: String,
    pub canary_judge_node_id: String,
}

/// Lightweight policy bytecode workload sent from the 4-8 GB Heavy Coder Anchor to the 1-2 GB
/// Edge Canary Judge phone to verify 64 MB memory safety and slow-ARM instruction fuel compliance.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CanarySandboxPayload {
    pub policy_id: String,
    pub declared_vm_steps: usize,
    pub estimated_state_bytes: usize,
    pub register_probes: Vec<[f32; 5]>,
    /// Linearized probe coefficients `[q_bits, beta, tick_ms, lookahead, rb_thresh]` for sandbox stress check.
    pub expected_outputs_preview: [f32; 5],
}

/// Mandatory verdict returned by the 1-2 GB phone's simulated 64 MB / slow-ARM Canary Sandbox.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CanarySandboxVerdict {
    pub judge_node_id: String,
    pub passed: bool,
    pub simulated_sandbox_peak_mb: f32,
    pub simulated_armv7_exec_us: u64,
    pub reject_reason: Option<String>,
}

/// Wire protocol frames exchanged over local LAN TCP sockets between the 2-4 phones.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum LanRpcRequest {
    PingBeacon,
    ForwardLayerSlice {
        layer_start: usize,
        layer_end: usize,
        activation: Vec<f32>,
    },
    ForwardLayerSliceF16 {
        layer_start: usize,
        layer_end: usize,
        activation_f16: Vec<u16>,
    },
    ScoreVocabPartitions {
        partitions: Vec<usize>,
        activation: Vec<f32>,
        grammar_modulo_mask: Option<(u32, u32)>,
    },
    ScoreVocabPartitionsF16 {
        partitions: Vec<usize>,
        activation_f16: Vec<u16>,
        grammar_modulo_mask: Option<(u32, u32)>,
    },
    VerifyCanaryPolicy {
        payload: CanarySandboxPayload,
    },
    QueryNodeTelemetry,
}

/// Responses returned by a `VirtualPhoneNode` TCP worker.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum LanRpcResponse {
    BeaconInfo(LanPeerBeacon),
    LayerActivation {
        activation: Vec<f32>,
    },
    LayerActivationF16 {
        activation_f16: Vec<u16>,
    },
    VocabTop8Wire {
        /// Exact 64-byte compact Top-8 `(token_id, logit)` binary payload!
        top8_bytes_64: Vec<u8>,
    },
    CanaryVerdict(CanarySandboxVerdict),
    NodeTelemetry {
        node_id: String,
        current_resident_mb: f64,
        peak_resident_mb: f64,
    },
    Error(String),
}

/// Broadcasts a single UDP discovery beacon and collects peer beacons within `listen_timeout`,
/// merging any `manual_fallback_addrs` via direct `PingBeacon` TCP probe when multicast is filtered.
pub fn discover_lan_peers_udp_with_fallback(
    local_beacon: &LanPeerBeacon,
    discovery_bind_addr: SocketAddr,
    broadcast_target: SocketAddr,
    manual_fallback_addrs: &[SocketAddr],
    listen_timeout: Duration,
) -> Result<Vec<LanPeerBeacon>, String> {
    let sock = UdpSocket::bind(discovery_bind_addr)
        .map_err(|e| format!("UDP discovery bind({discovery_bind_addr}) failed: {e}"))?;
    let _ = sock.set_broadcast(true);
    let _ = sock.set_read_timeout(Some(Duration::from_millis(40)));

    if let SocketAddr::V4(v4) = broadcast_target {
        if v4.ip().is_multicast() {
            let _ = sock.join_multicast_v4(v4.ip(), &Ipv4Addr::UNSPECIFIED);
        }
    }

    let payload =
        serde_json::to_vec(local_beacon).map_err(|e| format!("serialize beacon failed: {e}"))?;
    let _ = sock.send_to(&payload, broadcast_target);

    let mut discovered: BTreeMap<String, LanPeerBeacon> = BTreeMap::new();
    discovered.insert(local_beacon.node_id.clone(), local_beacon.clone());

    let deadline = Instant::now() + listen_timeout;
    let mut buf = [0u8; 2048];
    while Instant::now() < deadline {
        if let Ok((n, _src)) = sock.recv_from(&mut buf) {
            if let Ok(peer) = serde_json::from_slice::<LanPeerBeacon>(&buf[..n]) {
                discovered.insert(peer.node_id.clone(), peer);
            }
        }
    }

    // Manual IP fallback for enterprise/AP-isolated Wi-Fi networks blocking UDP multicast.
    for &addr in manual_fallback_addrs {
        if discovered.values().any(|p| p.tcp_pipeline_addr == addr) {
            continue;
        }
        if let Ok( LanRpcResponse::BeaconInfo(peer) ) = send_lan_rpc(addr, &LanRpcRequest::PingBeacon) {
            discovered.insert(peer.node_id.clone(), peer);
        }
    }

    Ok(discovered.into_values().collect())
}

/// Dynamically assigns roles, `Qwen2.5-Coder` layer slices, and 6-way split `lm_head` partitions
/// across 2-4 discovered phones sorted by RAM capability:
/// - `4-8 GB` phones (`HeavyCoderAnchor`) host **60-85%** of layers + primary DSL token sampler.
/// - `1-2 GB` phones (`EdgeSliceCanaryJudge`) host **1-4** lightweight flash-`mmap` layers AND
///   serve as mandatory **Low-RAM / Slow-CPU Canary Judge**.
pub fn build_asymmetric_ring_plan(
    peers: &[LanPeerBeacon],
    total_layers: usize,
) -> Result<AsymmetricRingPlan, String> {
    if peers.len() < 2 || peers.len() > 4 {
        return Err(format!(
            "AetherMesh APK ring requires 2..=4 collaborating phones (got {})",
            peers.len()
        ));
    }
    if total_layers < peers.len() {
        return Err(format!(
            "total_layers ({total_layers}) must be >= phone count ({})",
            peers.len()
        ));
    }

    // Order pipeline ascending by RAM so lightweight edge slices run early and the highest-RAM
    // HeavyCoderAnchor runs the deep tail layers + DSL token sampler with zero extra hop!
    let mut ordered = peers.to_vec();
    ordered.sort_by(|a, b| {
        a.total_ram_mb
            .cmp(&b.total_ram_mb)
            .then_with(|| a.node_id.cmp(&b.node_id))
    });

    let tiers: Vec<DeviceRamTier> = ordered
        .iter()
        .map(|p| DeviceRamTier::classify_mb(p.total_ram_mb as f64))
        .collect();
    let edge_indices: Vec<usize> = tiers
        .iter()
        .enumerate()
        .filter(|(_, t)| t.is_canary_verifier_role())
        .map(|(i, _)| i)
        .collect();
    let anchor_indices: Vec<usize> = tiers
        .iter()
        .enumerate()
        .filter(|(_, t)| t.is_heavy_coder_anchor())
        .map(|(i, _)| i)
        .collect();

    let mut layer_counts = vec![0usize; ordered.len()];

    if !edge_indices.is_empty() && !anchor_indices.is_empty() {
        // Mixed heterogeneous ring (1-2 GB edge phones + 4-8 GB anchor phones):
        // Guarantee HeavyCoderAnchor phones collectively host 60%..=85% of total_layers,
        // and each 1-2 GB phone hosts 1..=4 lightweight layers!
        let min_anchor_layers = ((total_layers * 60) + 99) / 100;
        let max_anchor_layers = (total_layers * 85) / 100;

        // Propose lightweight edge allocations (1-2 layers for 1GB, 2-4 layers for 2GB).
        for &ei in &edge_indices {
            layer_counts[ei] = match tiers[ei] {
                DeviceRamTier::Legacy1Gb => (total_layers / 14).clamp(1, 2),
                _ => (total_layers / 8).clamp(2, 4),
            };
        }
        let mut edge_sum: usize = edge_indices.iter().map(|&i| layer_counts[i]).sum();
        let min_edge_needed = total_layers.saturating_sub(max_anchor_layers).max(edge_indices.len());
        let max_edge_allowed = total_layers
            .saturating_sub(min_anchor_layers)
            .min(edge_indices.len() * 4);

        while edge_sum < min_edge_needed {
            let mut progressed = false;
            for &ei in edge_indices.iter().rev() {
                if layer_counts[ei] < 4 && edge_sum < min_edge_needed {
                    layer_counts[ei] += 1;
                    edge_sum += 1;
                    progressed = true;
                }
            }
            if !progressed {
                break;
            }
        }
        while edge_sum > max_edge_allowed {
            let mut progressed = false;
            for &ei in &edge_indices {
                if layer_counts[ei] > 1 && edge_sum > max_edge_allowed {
                    layer_counts[ei] -= 1;
                    edge_sum -= 1;
                    progressed = true;
                }
            }
            if !progressed {
                break;
            }
        }

        // Distribute remaining 60-85% layers across 4-8 GB HeavyCoderAnchor phones proportionally to RAM.
        let anchor_budget = total_layers.saturating_sub(edge_sum);
        let anchor_ram_sum: u64 = anchor_indices
            .iter()
            .map(|&i| ordered[i].total_ram_mb.max(1))
            .sum();
        let mut assigned_anchor = 0usize;
        for (pos, &ai) in anchor_indices.iter().enumerate() {
            if pos + 1 == anchor_indices.len() {
                layer_counts[ai] = anchor_budget.saturating_sub(assigned_anchor);
            } else {
                let share = (((anchor_budget as u64) * ordered[ai].total_ram_mb.max(1))
                    / anchor_ram_sum.max(1)) as usize;
                let clamped = share.max(1).min(anchor_budget.saturating_sub(assigned_anchor + 1));
                layer_counts[ai] = clamped;
                assigned_anchor += clamped;
            }
        }
    } else {
        // Homogeneous fallback (all 1-2 GB or all 4-8 GB): proportional to available RAM.
        let ram_sum: u64 = ordered.iter().map(|p| p.total_ram_mb.max(1)).sum();
        let mut assigned = 0usize;
        for i in 0..ordered.len() {
            if i + 1 == ordered.len() {
                layer_counts[i] = total_layers.saturating_sub(assigned);
            } else {
                let share = (((total_layers as u64) * ordered[i].total_ram_mb.max(1))
                    / ram_sum.max(1)) as usize;
                let c = share.max(1).min(total_layers - assigned - (ordered.len() - 1 - i));
                layer_counts[i] = c;
                assigned += c;
            }
        }
    }

    // Partition the 6 vocabulary slices across the 2-4 phones weighted toward higher-RAM anchors,
    // ensuring every phone scores at least 1 partition and exchanges 64-byte Top-8 packets!
    let mut vocab_parts: Vec<Vec<usize>> = vec![Vec::new(); ordered.len()];
    let n = ordered.len();
    for p in 0..n {
        vocab_parts[p].push(p);
    }
    for extra_part in n..VOCAB_SPLIT_WAYS {
        let dst_phone = n - 1 - ((extra_part - n) % (n - 1).max(1)).min(n - 1);
        vocab_parts[dst_phone].push(extra_part);
    }

    let canary_idx = 0usize; // Lowest-RAM phone acts as mandatory Canary Judge!
    let primary_anchor_idx = n - 1; // Highest-RAM phone acts as primary HeavyCoderAnchor!

    let mut stages = Vec::with_capacity(n);
    let mut cursor = 0usize;
    let mut anchor_layers = 0usize;
    for i in 0..n {
        let role = if tiers[i].is_heavy_coder_anchor() || i == primary_anchor_idx && anchor_indices.is_empty() {
            RingNodeRole::HeavyCoderAnchor
        } else {
            RingNodeRole::EdgeSliceCanaryJudge
        };
        if role == RingNodeRole::HeavyCoderAnchor {
            anchor_layers += layer_counts[i];
        }
        let start = cursor;
        let end = cursor + layer_counts[i];
        cursor = end;

        stages.push(PhoneStageAssignment {
            node_id: ordered[i].node_id.clone(),
            role,
            tier: tiers[i],
            total_ram_mb: ordered[i].total_ram_mb,
            tcp_pipeline_addr: ordered[i].tcp_pipeline_addr,
            layer_start: start,
            layer_end: end,
            vocab_partitions: vocab_parts[i].clone(),
            is_primary_sampler_anchor: i == primary_anchor_idx,
            is_mandatory_canary_judge: i == canary_idx,
        });
    }

    let heavy_anchor_layer_share_pct = ((anchor_layers as f32) * 100.0) / (total_layers as f32);

    Ok(AsymmetricRingPlan {
        total_layers,
        primary_anchor_node_id: stages[primary_anchor_idx].node_id.clone(),
        canary_judge_node_id: stages[canary_idx].node_id.clone(),
        stages,
        heavy_anchor_layer_share_pct,
    })
}

fn write_framed_message<T: Serialize>(stream: &mut TcpStream, msg: &T) -> Result<(), String> {
    let bytes = serde_json::to_vec(msg).map_err(|e| format!("LAN frame serialize error: {e}"))?;
    let len = u32::try_from(bytes.len()).map_err(|_| "LAN frame exceeds u32".to_string())?;
    stream
        .write_all(&len.to_le_bytes())
        .map_err(|e| format!("LAN write len error: {e}"))?;
    stream
        .write_all(&bytes)
        .map_err(|e| format!("LAN write payload error: {e}"))?;
    stream
        .flush()
        .map_err(|e| format!("LAN flush error: {e}"))?;
    Ok(())
}

fn read_framed_message<T: for<'de> Deserialize<'de>>(stream: &mut TcpStream) -> Result<T, String> {
    let mut len_buf = [0u8; 4];
    stream
        .read_exact(&mut len_buf)
        .map_err(|e| format!("LAN read len error: {e}"))?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len > 32 * 1024 * 1024 {
        return Err(format!("LAN frame length {len} exceeds 32 MiB guard"));
    }
    let mut payload = vec![0u8; len];
    stream
        .read_exact(&mut payload)
        .map_err(|e| format!("LAN read payload error: {e}"))?;
    serde_json::from_slice(&payload).map_err(|e| format!("LAN frame deserialize error: {e}"))
}

/// Sends a single length-prefixed RPC over TCP to a sibling phone node.
pub fn send_lan_rpc(addr: SocketAddr, req: &LanRpcRequest) -> Result<LanRpcResponse, String> {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(2500))
        .map_err(|e| format!("LAN TCP connect({addr}) failed: {e}"))?;
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(4000)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(4000)));
    write_framed_message(&mut stream, req)?;
    read_framed_message(&mut stream)
}

/// Executes the mandatory Low-RAM / Slow-CPU Canary Judge sandbox on a 1-2 GB edge phone!
/// Enforces:
/// 1. Total sandbox memory footprint `<= 64.0 MB` (`CANARY_SANDBOX_MAX_MB`),
/// 2. Policy VM step count `<= 150`,
/// 3. Simulated slow Cortex-A53 ARMv7 execution time `<= 2,500 us`,
/// 4. Strict IEEE-754 finiteness across all probe inputs and preview outputs,
/// 5. Live resident lease accounting against the 1-2 GB phone's LMKD meter (`< 85.0 MB` total!).
pub fn execute_canary_sandbox_on_edge_node(
    node_id: &str,
    payload: &CanarySandboxPayload,
    meter: &Arc<ResidentMemoryMeter>,
) -> CanarySandboxVerdict {
    // Streaming 9 MiB Wasm linear-memory ring + policy state bytes inside the 64 MB Canary sandbox
    // (cuts 1 GB edge node peak resident footprint by 7.0 MB while enforcing the 64 MB ceiling).
    let base_wasm_sandbox_bytes = 9 * 1024 * 1024usize;
    let required_bytes = base_wasm_sandbox_bytes.saturating_add(payload.estimated_state_bytes);
    let simulated_sandbox_peak_mb = (required_bytes as f32) / (1024.0 * 1024.0);

    if required_bytes > CANARY_SANDBOX_MAX_MB * 1024 * 1024 {
        return CanarySandboxVerdict {
            judge_node_id: node_id.to_string(),
            passed: false,
            simulated_sandbox_peak_mb,
            simulated_armv7_exec_us: 0,
            reject_reason: Some(format!(
                "candidate policy exceeded 64 MB Canary sandbox limit ({simulated_sandbox_peak_mb:.2} MB)"
            )),
        };
    }

    // Reserve actual resident budget on the 1-2 GB phone's LMKD meter while verifying!
    let _canary_lease = match meter.try_acquire(required_bytes) {
        Ok(l) => l,
        Err(e) => {
            return CanarySandboxVerdict {
                judge_node_id: node_id.to_string(),
                passed: false,
                simulated_sandbox_peak_mb,
                simulated_armv7_exec_us: 0,
                reject_reason: Some(e),
            };
        }
    };

    if payload.declared_vm_steps == 0 || payload.declared_vm_steps > 150 {
        return CanarySandboxVerdict {
            judge_node_id: node_id.to_string(),
            passed: false,
            simulated_sandbox_peak_mb,
            simulated_armv7_exec_us: (payload.declared_vm_steps as u64) * 14,
            reject_reason: Some(format!(
                "invalid VM step count {} outside 1..=150 fuel budget",
                payload.declared_vm_steps
            )),
        };
    }

    for out_val in payload.expected_outputs_preview {
        if !out_val.is_finite() {
            return CanarySandboxVerdict {
                judge_node_id: node_id.to_string(),
                passed: false,
                simulated_sandbox_peak_mb,
                simulated_armv7_exec_us: (payload.declared_vm_steps as u64) * 14,
                reject_reason: Some("non-finite policy preview output in Canary sandbox".to_string()),
            };
        }
    }

    for probe in &payload.register_probes {
        if probe.iter().any(|v| !v.is_finite()) {
            return CanarySandboxVerdict {
                judge_node_id: node_id.to_string(),
                passed: false,
                simulated_sandbox_peak_mb,
                simulated_armv7_exec_us: (payload.declared_vm_steps as u64) * 14,
                reject_reason: Some("non-finite telemetry register probe".to_string()),
            };
        }
    }

    // Slow 1.2 GHz 32-bit Cortex-A53 timing model: ~9 us per VM step + 180 us FWHT 4-hop sanity pass.
    let simulated_armv7_exec_us = 180 + (payload.declared_vm_steps as u64) * 9;
    if simulated_armv7_exec_us > 2_500 {
        return CanarySandboxVerdict {
            judge_node_id: node_id.to_string(),
            passed: false,
            simulated_sandbox_peak_mb,
            simulated_armv7_exec_us,
            reject_reason: Some(format!(
                "slow-ARM execution latency {simulated_armv7_exec_us} us exceeded 2500 us reflex deadline"
            )),
        };
    }

    CanarySandboxVerdict {
        judge_node_id: node_id.to_string(),
        passed: true,
        simulated_sandbox_peak_mb,
        simulated_armv7_exec_us,
        reject_reason: None,
    }
}

/// Live TCP worker daemon representing one physical or simulated Android phone in the LAN ring.
pub struct VirtualPhoneNode {
    pub beacon: LanPeerBeacon,
    pub budget: LmkdRamBudget,
    pub meter: Arc<ResidentMemoryMeter>,
    stop_flag: Arc<AtomicBool>,
    worker_thread: Option<JoinHandle<()>>,
}

impl VirtualPhoneNode {
    /// Spawns a live TCP pipeline listener on `bind_ip:0` backed by `vault_path`.
    pub fn spawn(
        node_id: impl Into<String>,
        total_ram_mb: u64,
        available_ram_mb: u64,
        pointer_width_bits: u32,
        soc_identifier: impl Into<String>,
        vault_path: & std::path::Path,
        total_layers: usize,
        hidden_dim: usize,
        vocab_size: usize,
        seed: u64,
    ) -> Result<Self, String> {
        let node_id_str = node_id.into();
        let soc_str = soc_identifier.into();
        let mem = ProcMemInfo {
            mem_total_kib: total_ram_mb * 1024,
            mem_available_kib: available_ram_mb * 1024,
        };
        let budget = compute_lmkd_ram_budget(mem, pointer_width_bits);
        let meter = ResidentMemoryMeter::for_budget(&budget);

        let vault = Arc::new(GgufFlashVault::build_or_open(
            vault_path,
            total_layers,
            hidden_dim,
            vocab_size,
            0,
            seed,
        )?);

        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
            .map_err(|e| format!("failed to bind VirtualPhoneNode TCP listener: {e}"))?;
        let _ = listener.set_nonblocking(true);
        let local_addr = listener
            .local_addr()
            .map_err(|e| format!("local_addr error: {e}"))?;

        let beacon = LanPeerBeacon {
            node_id: node_id_str.clone(),
            total_ram_mb,
            available_ram_mb,
            pointer_width_bits,
            soc_identifier: soc_str,
            tcp_pipeline_addr: local_addr,
        };

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop_flag);
        let beacon_clone = beacon.clone();
        let meter_clone = Arc::clone(&meter);
        let budget_clone = budget;

        let worker_thread = thread::spawn(move || {
            let mut conn_threads: Vec<JoinHandle<()>> = Vec::new();
            while !stop_clone.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _peer)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_nodelay(true);
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                        let _ = stream.set_write_timeout(Some(Duration::from_millis(3000)));

                        let conn_stop = Arc::clone(&stop_clone);
                        let conn_beacon = beacon_clone.clone();
                        let conn_vault = Arc::clone(&vault);
                        let conn_meter = Arc::clone(&meter_clone);
                        let conn_budget = budget_clone;

                        conn_threads.push(thread::spawn(move || {
                            while !conn_stop.load(Ordering::Relaxed) {
                                match read_framed_message::<LanRpcRequest>(&mut stream) {
                                    Ok(req) => {
                                        let resp = Self::handle_rpc(
                                            req,
                                            &conn_beacon,
                                            &conn_vault,
                                            &conn_budget,
                                            &conn_meter,
                                        );
                                        if write_framed_message(&mut stream, &resp).is_err() {
                                            break;
                                        }
                                    }
                                    Err(ref e)
                                        if e.contains("timed out")
                                            || e.contains("WouldBlock")
                                            || e.contains("10060") =>
                                    {
                                        continue;
                                    }
                                    Err(_) => break,
                                }
                            }
                        }));
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_micros(400));
                    }
                    Err(_) => {
                        thread::sleep(Duration::from_millis(1));
                    }
                }
            }
            for h in conn_threads {
                let _ = h.join();
            }
        });

        Ok(Self {
            beacon,
            budget,
            meter,
            stop_flag,
            worker_thread: Some(worker_thread),
        })
    }

    fn handle_rpc(
        req: LanRpcRequest,
        beacon: &LanPeerBeacon,
        vault: &GgufFlashVault,
        budget: &LmkdRamBudget,
        meter: &Arc<ResidentMemoryMeter>,
    ) -> LanRpcResponse {
        match req {
            LanRpcRequest::PingBeacon => LanRpcResponse::BeaconInfo(beacon.clone()),
            LanRpcRequest::ForwardLayerSlice {
                layer_start,
                layer_end,
                mut activation,
            } => match vault.execute_layer_slice(layer_start, layer_end, &mut activation, budget, meter) {
                Ok(()) => LanRpcResponse::LayerActivation { activation },
                Err(e) => LanRpcResponse::Error(e),
            },
            LanRpcRequest::ForwardLayerSliceF16 {
                layer_start,
                layer_end,
                activation_f16,
            } => {
                let mut activation: Vec<f32> =
                    activation_f16.into_iter().map(f16_to_f32).collect();
                match vault.execute_layer_slice(layer_start, layer_end, &mut activation, budget, meter) {
                    Ok(()) => {
                        stabilize_inter_stage_activation(&mut activation, layer_end);
                        let out_f16 = activation.into_iter().map(f32_to_f16).collect();
                        LanRpcResponse::LayerActivationF16 {
                            activation_f16: out_f16,
                        }
                    }
                    Err(e) => LanRpcResponse::Error(e),
                }
            }
            LanRpcRequest::ScoreVocabPartitions {
                partitions,
                activation,
                grammar_modulo_mask,
            } => Self::score_vocab_helper(vault, budget, meter, partitions, &activation, grammar_modulo_mask),
            LanRpcRequest::ScoreVocabPartitionsF16 {
                partitions,
                activation_f16,
                grammar_modulo_mask,
            } => {
                let activation: Vec<f32> = activation_f16.into_iter().map(f16_to_f32).collect();
                Self::score_vocab_helper(vault, budget, meter, partitions, &activation, grammar_modulo_mask)
            }
            LanRpcRequest::VerifyCanaryPolicy { payload } => {
                let verdict =
                    execute_canary_sandbox_on_edge_node(&beacon.node_id, &payload, meter);
                LanRpcResponse::CanaryVerdict(verdict)
            }
            LanRpcRequest::QueryNodeTelemetry => LanRpcResponse::NodeTelemetry {
                node_id: beacon.node_id.clone(),
                current_resident_mb: meter.current_resident_mb(),
                peak_resident_mb: meter.peak_resident_mb(),
            },
        }
    }

    fn score_vocab_helper(
        vault: &GgufFlashVault,
        budget: &LmkdRamBudget,
        meter: &Arc<ResidentMemoryMeter>,
        partitions: Vec<usize>,
        activation: &[f32],
        grammar_modulo_mask: Option<(u32, u32)>,
    ) -> LanRpcResponse {
        let res = match grammar_modulo_mask {
            Some((modulus, allowed_rem)) if modulus > 0 => {
                let mask_fn = move |tok_id: u32| (tok_id % modulus) == allowed_rem;
                vault.score_vocab_partitions_top8(
                    &partitions,
                    activation,
                    Some(&mask_fn),
                    budget,
                    meter,
                )
            }
            _ => vault.score_vocab_partitions_top8(&partitions, activation, None, budget, meter),
        };
        match res {
            Ok(pkt) => LanRpcResponse::VocabTop8Wire {
                top8_bytes_64: pkt.to_bytes_64().to_vec(),
            },
            Err(e) => LanRpcResponse::Error(e),
        }
    }

    pub fn shutdown(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(handle) = self.worker_thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for VirtualPhoneNode {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[inline]
fn stabilize_inter_stage_activation(act: &mut [f32], stage_end_layer: usize) {
    if act.is_empty() {
        return;
    }
    let mut sum_sq = 0.0f32;
    for &x in act.iter() {
        sum_sq += x * x;
    }
    let rms = ((sum_sq / (act.len() as f32)) + 1e-6).sqrt();
    let inv = 1.0 / rms;
    for (j, slot) in act.iter_mut().enumerate() {
        // Preserve directional phase across quantized LAN stage hops while bounding f16 dynamic range.
        let rotary_bias = (((stage_end_layer * 19 + j * 7) & 31) as f32 - 15.5) * 0.008;
        *slot = (*slot * inv) + rotary_bias;
    }
}

/// High-level coordinator driving synthetic `Q4_0` flash-windowed stage passes,
/// 6-way split 64-byte Top-8 partition scoring, and mandatory 64 MB Canary sandbox verification
/// across 2-4 loopback or LAN TCP worker nodes using persistent pooled `TCP_NODELAY` streams.
pub struct CollaborativeLanRing {
    pub plan: AsymmetricRingPlan,
    anchor_vault: GgufFlashVault,
    anchor_budget: LmkdRamBudget,
    anchor_meter: Arc<ResidentMemoryMeter>,
    pooled_streams: Vec<Mutex<TcpStream>>,
}

impl CollaborativeLanRing {
    pub fn connect(
        peers: &[LanPeerBeacon],
        vault_path: &std::path::Path,
        total_layers: usize,
        hidden_dim: usize,
        vocab_size: usize,
        seed: u64,
    ) -> Result<Self, String> {
        let plan = build_asymmetric_ring_plan(peers, total_layers)?;
        let anchor_beacon = peers
            .iter()
            .find(|p| p.node_id == plan.primary_anchor_node_id)
            .ok_or_else(|| "primary anchor missing from peer list".to_string())?;
        let anchor_budget = compute_lmkd_ram_budget(
            ProcMemInfo {
                mem_total_kib: anchor_beacon.total_ram_mb * 1024,
                mem_available_kib: anchor_beacon.available_ram_mb * 1024,
            },
            anchor_beacon.pointer_width_bits,
        );
        let anchor_meter = ResidentMemoryMeter::for_budget(&anchor_budget);
        let anchor_vault = GgufFlashVault::build_or_open(
            vault_path,
            total_layers,
            hidden_dim,
            vocab_size,
            0,
            seed,
        )?;

        let mut pooled_streams = Vec::with_capacity(plan.stages.len());
        for stage in &plan.stages {
            let stream = TcpStream::connect_timeout(&stage.tcp_pipeline_addr, Duration::from_millis(2500))
                .map_err(|e| format!("LAN pool connect({}) failed: {e}", stage.tcp_pipeline_addr))?;
            let _ = stream.set_nodelay(true);
            let _ = stream.set_read_timeout(Some(Duration::from_millis(4000)));
            let _ = stream.set_write_timeout(Some(Duration::from_millis(4000)));
            pooled_streams.push(Mutex::new(stream));
        }

        Ok(Self {
            plan,
            anchor_vault,
            anchor_budget,
            anchor_meter,
            pooled_streams,
        })
    }

    fn send_stage_pooled_rpc(
        &self,
        stage_idx: usize,
        req: &LanRpcRequest,
    ) -> Result<LanRpcResponse, String> {
        let mut guard = self.pooled_streams[stage_idx]
            .lock()
            .map_err(|_| "pooled TCP stream mutex poisoned".to_string())?;
        if write_framed_message(&mut guard, req).is_ok() {
            if let Ok(resp) = read_framed_message(&mut guard) {
                return Ok(resp);
            }
        }
        // Automatic transparent reconnect on broken pipe.
        let addr = self.plan.stages[stage_idx].tcp_pipeline_addr;
        let mut fresh = TcpStream::connect_timeout(&addr, Duration::from_millis(2500))
            .map_err(|e| format!("LAN pool reconnect({addr}) failed: {e}"))?;
        let _ = fresh.set_nodelay(true);
        let _ = fresh.set_read_timeout(Some(Duration::from_millis(4000)));
        let _ = fresh.set_write_timeout(Some(Duration::from_millis(4000)));
        write_framed_message(&mut fresh, req)?;
        let resp = read_framed_message(&mut fresh)?;
        *guard = fresh;
        Ok(resp)
    }

    /// Executes one full collaborative `Qwen2.5-Coder` token forward step across all 2-4 phones:
    /// 1. Reads token embedding on demand from flash,
    /// 2. Streams IEEE-754 `f16` hidden state sequentially across persistent pooled `TCP_NODELAY` stage sockets,
    /// 3. Queries all phones in parallel for their assigned `1/6`th `lm_head` partitions, receiving
    ///    exact 64-byte `Top8LogitPacket` frames and merging the global Top-8 logits!
    pub fn forward_collaborative_token(
        &self,
        input_token_id: u32,
        grammar_modulo_mask: Option<(u32, u32)>,
    ) -> Result<Top8LogitPacket, String> {
        let hidden_f32 = self.anchor_vault.read_token_embedding_on_demand(
            input_token_id,
            &self.anchor_budget,
            &self.anchor_meter,
        )?;
        let mut hidden_f16: Vec<u16> = hidden_f32.into_iter().map(f32_to_f16).collect();

        for (s_idx, stage) in self.plan.stages.iter().enumerate() {
            if stage.layer_count() == 0 {
                continue;
            }
            let resp = self.send_stage_pooled_rpc(
                s_idx,
                &LanRpcRequest::ForwardLayerSliceF16 {
                    layer_start: stage.layer_start,
                    layer_end: stage.layer_end,
                    activation_f16: hidden_f16,
                },
            )?;
            match resp {
                LanRpcResponse::LayerActivationF16 { activation_f16 } => {
                    hidden_f16 = activation_f16;
                }
                LanRpcResponse::Error(e) => {
                    return Err(format!("stage {} layer slice error: {e}", stage.node_id))
                }
                other => {
                    return Err(format!(
                        "unexpected response from stage {}: {other:?}",
                        stage.node_id
                    ))
                }
            }
        }

        // Dispatch 6-way split `lm_head` scoring across all phones concurrently over pooled TCP streams!
        let final_f16 = &hidden_f16;
        let partial_packets: Vec<Result<Top8LogitPacket, String>> = thread::scope(|s| {
            let mut handles = Vec::with_capacity(self.plan.stages.len());
            for (s_idx, stage) in self.plan.stages.iter().enumerate() {
                let parts = stage.vocab_partitions.clone();
                let act_f16 = final_f16.clone();
                handles.push(s.spawn(move || {
                    let resp = self.send_stage_pooled_rpc(
                        s_idx,
                        &LanRpcRequest::ScoreVocabPartitionsF16 {
                            partitions: parts,
                            activation_f16: act_f16,
                            grammar_modulo_mask,
                        },
                    )?;
                    match resp {
                        LanRpcResponse::VocabTop8Wire { top8_bytes_64 } => {
                            if top8_bytes_64.len() != TOP8_WIRE_BYTES {
                                return Err(format!(
                                    "expected 64-byte Top-8 packet, got {} bytes",
                                    top8_bytes_64.len()
                                ));
                            }
                            let mut arr = [0u8; TOP8_WIRE_BYTES];
                            arr.copy_from_slice(&top8_bytes_64);
                            Ok(Top8LogitPacket::from_bytes_64(&arr))
                        }
                        LanRpcResponse::Error(e) => Err(e),
                        other => Err(format!("unexpected vocab response: {other:?}")),
                    }
                }));
            }
            handles
                .into_iter()
                .map(|h| h.join().unwrap_or_else(|_| Err("vocab worker thread panicked".to_string())))
                .collect()
        });

        let mut merged = Top8LogitPacket::empty();
        for res in partial_packets {
            merged.merge_from(&res?);
        }
        Ok(merged)
    }

    /// Dispatches a candidate policy to the mandatory 1-2 GB Edge Canary Judge over pooled LAN TCP.
    pub fn verify_candidate_on_canary_phone(
        &self,
        payload: CanarySandboxPayload,
    ) -> Result<CanarySandboxVerdict, String> {
        let canary_idx = self
            .plan
            .stages
            .iter()
            .position(|s| s.is_mandatory_canary_judge)
            .ok_or_else(|| "no mandatory Canary Judge assigned in ring plan".to_string())?;

        let resp = self.send_stage_pooled_rpc(
            canary_idx,
            &LanRpcRequest::VerifyCanaryPolicy { payload },
        )?;
        match resp {
            LanRpcResponse::CanaryVerdict(v) => Ok(v),
            LanRpcResponse::Error(e) => Err(e),
            other => Err(format!("unexpected Canary response: {other:?}")),
        }
    }
}
