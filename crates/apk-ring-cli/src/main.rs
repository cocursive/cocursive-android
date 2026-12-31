// /crates/apk-ring-cli/src/main.rs
use apk_hardware_guard::thermal_ram::LEGACY_1GB_SPEC_MAX_MB;
use apk_mmap_coder::lan_ring::{
    discover_lan_peers_udp_with_fallback, CollaborativeLanRing, LanPeerBeacon, VirtualPhoneNode,
};
use apk_mmap_coder::mmap_gguf::QWEN25_VOCAB_SIZE;
use apk_policy_synthesizer::evolutionary_dsl::{
    evaluate_local_anchor_guard, AnchorRejectReason, CellEliteEntry,
    CollaborativePolicySynthesizer, FailedHypothesis, PolicyInputs, PolicyProgram, RegimeCell,
    IMMUTABLE_ANCHOR_MIN_COSINE, MAX_VM_STEPS, RING_BENCHMARK_SEED,
};
use apk_policy_synthesizer::forge_client::{ApkForgeSubmitRequest, ForgeHttpClient};
use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const RING_BENCH_PROPOSALS: usize = 100;
const RING_MODEL_LAYERS: usize = 20;
const RING_HIDDEN_DIM: usize = 64;

/// Immutable multi-device judge report emitted by `--bench-ring` (`seed = 0xA9C0_2026`).
#[derive(Clone, Debug)]
pub struct RingBenchmarkReport {
    pub seed: u64,
    pub peak_1gb_ram_mb: f64,
    pub peak_2gb_ram_mb: f64,
    pub peak_4gb_ram_mb: f64,
    pub peak_8gb_ram_mb: f64,
    pub heavy_anchor_layer_pct: f32,
    pub avg_lan_wire_bytes_per_proposal: usize,
    pub total_ring_elapsed_ms: f64,
    pub validated_elites_found: usize,
    pub total_proposals: usize,
    pub archive_promotions: usize,
    pub best_transcontinental_550ms_tps: f32,
    pub best_wan_300_800_envelope_tps: f32,
    pub best_constrained_upload_tps: f32,
    pub mean_four_regime_tps: f32,
    pub transcontinental_anchor_cosine: f32,
}

struct FourPhoneCluster {
    phone_1gb: VirtualPhoneNode,
    phone_2gb: VirtualPhoneNode,
    phone_4gb: VirtualPhoneNode,
    phone_8gb: VirtualPhoneNode,
    peers: Vec<LanPeerBeacon>,
    vault_path: PathBuf,
}

impl FourPhoneCluster {
    fn spawn_virtual_ring(vault_dir: &Path, seed: u64) -> Result<Self, String> {
        let _ = std::fs::create_dir_all(vault_dir);
        let vault_path = vault_dir.join("synthetic_151k_ring_judge.bin");

        let phone_1gb = VirtualPhoneNode::spawn(
            "phone-1gb-armv7",
            1024,
            240,
            32,
            "MediaTek MT6737M",
            &vault_path,
            RING_MODEL_LAYERS,
            RING_HIDDEN_DIM,
            QWEN25_VOCAB_SIZE,
            seed,
        )?;
        let phone_2gb = VirtualPhoneNode::spawn(
            "phone-2gb-edge",
            2048,
            620,
            64,
            "Qualcomm MSM8937",
            &vault_path,
            RING_MODEL_LAYERS,
            RING_HIDDEN_DIM,
            QWEN25_VOCAB_SIZE,
            seed,
        )?;
        let phone_4gb = VirtualPhoneNode::spawn(
            "phone-4gb-anchor",
            4096,
            1950,
            64,
            "Qualcomm Snapdragon 778G",
            &vault_path,
            RING_MODEL_LAYERS,
            RING_HIDDEN_DIM,
            QWEN25_VOCAB_SIZE,
            seed,
        )?;
        let phone_8gb = VirtualPhoneNode::spawn(
            "phone-8gb-prime",
            8192,
            4800,
            64,
            "Qualcomm Snapdragon 8 Gen 2",
            &vault_path,
            RING_MODEL_LAYERS,
            RING_HIDDEN_DIM,
            QWEN25_VOCAB_SIZE,
            seed,
        )?;

        let fallback_addrs = vec![
            phone_1gb.beacon.tcp_pipeline_addr,
            phone_2gb.beacon.tcp_pipeline_addr,
            phone_4gb.beacon.tcp_pipeline_addr,
        ];
        let bind_udp = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0));
        let peers = discover_lan_peers_udp_with_fallback(
            &phone_8gb.beacon,
            bind_udp,
            bind_udp,
            &fallback_addrs,
            Duration::from_millis(10),
        )?;

        Ok(Self {
            phone_1gb,
            phone_2gb,
            phone_4gb,
            phone_8gb,
            peers,
            vault_path,
        })
    }

    fn shutdown_all(&mut self) {
        self.phone_1gb.shutdown();
        self.phone_2gb.shutdown();
        self.phone_4gb.shutdown();
        self.phone_8gb.shutdown();
    }
}

fn wan_stress_probes() -> [(RegimeCell, PolicyInputs, f32); 3] {
    [
        (
            RegimeCell::TranscontinentalMobile,
            PolicyInputs {
                rtt_ms: 300.0,
                jitter_ms: 55.0,
                upload_mbps: 20.0,
                free_ram_mb: 512.0,
                ema_accept_rate: 0.74,
            },
            0.25,
        ),
        (
            RegimeCell::TranscontinentalMobile,
            RegimeCell::TranscontinentalMobile.canonical_inputs(),
            0.50,
        ),
        (
            RegimeCell::TranscontinentalMobile,
            PolicyInputs {
                rtt_ms: 800.0,
                jitter_ms: 145.0,
                upload_mbps: 14.0,
                free_ram_mb: 384.0,
                ema_accept_rate: 0.70,
            },
            0.25,
        ),
    ]
}

fn evaluate_wan_300_800_envelope(program: &PolicyProgram) -> Result<f32, AnchorRejectReason> {
    let mut weighted_tps = 0.0f32;
    for (cell, inputs, weight) in wan_stress_probes() {
        match evaluate_local_anchor_guard(program, cell, &inputs) {
            Ok(ev) => {
                if ev.vm_steps > MAX_VM_STEPS {
                    return Err(AnchorRejectReason::FuelExhausted {
                        executed_steps: ev.vm_steps,
                        limit: MAX_VM_STEPS,
                    });
                }
                weighted_tps += weight * ev.effective_tokens_per_sec;
            }
            Err((reason, _, _)) => return Err(reason),
        }
    }

    // Also verify ConstrainedUpload survival (`6.0 Mbps` severe uplink squeeze) under 0.965 Anchor Guard.
    let squeeze_inputs = PolicyInputs {
        rtt_ms: 240.0,
        jitter_ms: 55.0,
        upload_mbps: 6.0,
        free_ram_mb: 256.0,
        ema_accept_rate: 0.68,
    };
    match evaluate_local_anchor_guard(program, RegimeCell::ConstrainedUpload, &squeeze_inputs) {
        Ok(ev) if ev.vm_steps <= MAX_VM_STEPS && ev.anchor_cosine >= IMMUTABLE_ANCHOR_MIN_COSINE => {
            Ok(weighted_tps)
        }
        Ok(ev) => Err(AnchorRejectReason::FuelExhausted {
            executed_steps: ev.vm_steps,
            limit: MAX_VM_STEPS,
        }),
        Err((reason, _, _)) => Err(reason),
    }
}

/// Runs the deterministic 4-phone heterogeneous LAN ring benchmark (`seed = 0xA9C0_2026`).
/// NOTE: Locked as READ-ONLY after Milestone M3 commits!
pub fn run_immutable_four_phone_ring_judge() -> Result<RingBenchmarkReport, String> {
    let vault_dir = std::env::temp_dir().join("aethermesh_apk_immutable_judge");
    let mut cluster = FourPhoneCluster::spawn_virtual_ring(&vault_dir, RING_BENCHMARK_SEED)?;
    let ring = CollaborativeLanRing::connect(
        &cluster.peers,
        &cluster.vault_path,
        RING_MODEL_LAYERS,
        RING_HIDDEN_DIM,
        QWEN25_VOCAB_SIZE,
        RING_BENCHMARK_SEED,
    )?;

    // Establish G0 baseline scores across all 4 network regimes + 300-800ms WAN envelope.
    let g0 = PolicyProgram::baseline_g0();
    let mut g0_tps = [0.0f32; 4];
    let mut best_cell_tps = [0.0f32; 4];
    let mut best_cell_cos = [0.0f32; 4];
    for (idx, cell) in RegimeCell::ALL.into_iter().enumerate() {
        let ev = evaluate_local_anchor_guard(&g0, cell, &cell.canonical_inputs())
            .map_err(|e| format!("G0 baseline failed on {:?}: {:?}", cell, e))?;
        g0_tps[idx] = ev.effective_tokens_per_sec;
        best_cell_tps[idx] = ev.effective_tokens_per_sec;
        best_cell_cos[idx] = ev.anchor_cosine;
    }
    let g0_wan_envelope = evaluate_wan_300_800_envelope(&g0)
        .map_err(|e| format!("G0 failed WAN 300-800ms envelope: {e:?}"))?;
    let mut best_wan_envelope = g0_wan_envelope;

    // Challenging Elite Reference Bars per regime cell (tok/s) & 300-800ms WAN envelope bar,
    // calibrated to high-throughput ChronoMesh RGO elites rather than naive G0 stopgap settings.
    let elite_target_tps_bars = [
        49.5f32, // LocalLanFiber (8ms, 250Mbps)
        43.5f32, // RegionalCellular (48ms, 32Mbps)
        29.5f32, // TranscontinentalMobile (550ms, 95ms jitter, 18Mbps)
        34.0f32, // ConstrainedUpload (210ms, 8.5Mbps)
    ];
    let elite_wan_envelope_bar = (g0_wan_envelope * 2.35).max(26.0);

    let mut synth = CollaborativePolicySynthesizer::new(RING_BENCHMARK_SEED);
    let mut unique_elite_signatures: BTreeSet<(u8, u8, i32, i32, usize, i32, i32)> =
        BTreeSet::new();
    let mut validated_elites_found = 0usize;
    let mut archive_promotions = 0usize;
    let mut total_wire_bytes = 0usize;

    let t0 = Instant::now();
    for _ in 0..RING_BENCH_PROPOSALS {
        let bundle = synth.propose_next_with_ring(&ring, None)?;
        total_wire_bytes += bundle.lan_wire_bytes_used;

        // 1. Mandatory 1 GB Canary Judge check!
        if !bundle.canary_verdict.passed
            || bundle.canary_verdict.judge_node_id != "phone-1gb-armv7"
            || bundle.canary_verdict.simulated_sandbox_peak_mb > 64.0
        {
            continue;
        }

        let target_cell = bundle.target_cell;
        let c_idx = target_cell as usize;
        let canonical = target_cell.canonical_inputs();

        // 2. Canonical Anchor Guard (`cosine >= 0.965`) + `<= 150`-fuel Policy VM evaluation!
        let eval = match evaluate_local_anchor_guard(&bundle.program, target_cell, &canonical) {
            Ok(ev) if ev.vm_steps <= MAX_VM_STEPS && ev.anchor_cosine >= IMMUTABLE_ANCHOR_MIN_COSINE => {
                ev
            }
            Ok(ev) => {
                synth.ingest_failed_hypotheses(&[FailedHypothesis {
                    policy_id: bundle.program.policy_id.clone(),
                    target_cell,
                    reason: AnchorRejectReason::FuelExhausted {
                        executed_steps: ev.vm_steps,
                        limit: MAX_VM_STEPS,
                    },
                    measured_cosine: Some(ev.anchor_cosine),
                    measured_tps: Some(ev.effective_tokens_per_sec),
                    vm_steps: ev.vm_steps,
                }]);
                continue;
            }
            Err((reason, steps, cos)) => {
                synth.ingest_failed_hypotheses(&[FailedHypothesis {
                    policy_id: bundle.program.policy_id.clone(),
                    target_cell,
                    reason,
                    measured_cosine: cos,
                    measured_tps: None,
                    vm_steps: steps,
                }]);
                continue;
            }
        };

        // 3. Cross-regime 300-800 ms TranscontinentalMobile + ConstrainedUpload robustness check!
        let Ok(wan_env_tps) = evaluate_wan_300_800_envelope(&bundle.program) else {
            continue;
        };

        // Also evaluate canonical TranscontinentalMobile score for every surviving multi-regime policy
        // so cross-regime policies discovered on other cells can still update global WAN records!
        if let Ok(wan_550_ev) = evaluate_local_anchor_guard(
            &bundle.program,
            RegimeCell::TranscontinentalMobile,
            &RegimeCell::TranscontinentalMobile.canonical_inputs(),
        ) {
            let wan_idx = RegimeCell::TranscontinentalMobile as usize;
            if wan_550_ev.effective_tokens_per_sec > best_cell_tps[wan_idx] {
                best_cell_tps[wan_idx] = wan_550_ev.effective_tokens_per_sec;
                best_cell_cos[wan_idx] = wan_550_ev.anchor_cosine;
            }
        }
        if wan_env_tps > best_wan_envelope {
            best_wan_envelope = wan_env_tps;
        }

        // Update progressive MAP-Elites cell archive.
        if eval.effective_tokens_per_sec > best_cell_tps[c_idx] {
            best_cell_tps[c_idx] = eval.effective_tokens_per_sec;
            best_cell_cos[c_idx] = eval.anchor_cosine;
            archive_promotions += 1;
        } else {
            synth.ingest_failed_hypotheses(&[FailedHypothesis {
                policy_id: bundle.program.policy_id.clone(),
                target_cell,
                reason: AnchorRejectReason::DidNotBeatElite {
                    candidate_tps: eval.effective_tokens_per_sec,
                    current_elite_tps: best_cell_tps[c_idx],
                },
                measured_cosine: Some(eval.anchor_cosine),
                measured_tps: Some(eval.effective_tokens_per_sec),
                vm_steps: eval.vm_steps,
            }]);
        }

        // 4. Elite Discovery Efficiency Gate (deduplicated distinct behavioral phenotypes).
        let required_cell_tps = elite_target_tps_bars[c_idx].max(g0_tps[c_idx] * 1.18);
        let wan_robust_ok = wan_env_tps >= elite_wan_envelope_bar;
        if eval.effective_tokens_per_sec >= required_cell_tps && wan_robust_ok {
            let probe_800 = bundle
                .program
                .evaluate(&wan_stress_probes()[2].1)
                .map(|(o, _)| (o.tick_ms / 6.0).round() as i32)
                .unwrap_or(0);
            let phenotype_sig = (
                c_idx as u8,
                eval.outputs.quant_bits,
                (eval.outputs.error_beta * 40.0).round() as i32,
                (eval.outputs.tick_ms / 5.0).round() as i32,
                eval.outputs.lookahead_nodes,
                (eval.outputs.rollback_threshold * 400.0).round() as i32,
                probe_800,
            );
            if unique_elite_signatures.insert(phenotype_sig) {
                validated_elites_found += 1;
            }
        }
    }
    let total_ring_elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let peak_1gb_ram_mb = cluster.phone_1gb.meter.peak_resident_mb();
    let peak_2gb_ram_mb = cluster.phone_2gb.meter.peak_resident_mb();
    let peak_4gb_ram_mb = cluster.phone_4gb.meter.peak_resident_mb();
    let peak_8gb_ram_mb = cluster.phone_8gb.meter.peak_resident_mb();

    cluster.shutdown_all();

    if peak_1gb_ram_mb > LEGACY_1GB_SPEC_MAX_MB {
        return Err(format!(
            "HARD LMKD INVARIANT VIOLATION: 1GB phone peak resident RAM {peak_1gb_ram_mb:.2} MB > 85.0 MB!"
        ));
    }

    let mean_four_regime_tps = best_cell_tps.iter().sum::<f32>() / 4.0;
    let wan_idx = RegimeCell::TranscontinentalMobile as usize;
    let up_idx = RegimeCell::ConstrainedUpload as usize;

    Ok(RingBenchmarkReport {
        seed: RING_BENCHMARK_SEED,
        peak_1gb_ram_mb,
        peak_2gb_ram_mb,
        peak_4gb_ram_mb,
        peak_8gb_ram_mb,
        heavy_anchor_layer_pct: ring.plan.heavy_anchor_layer_share_pct,
        avg_lan_wire_bytes_per_proposal: total_wire_bytes / RING_BENCH_PROPOSALS,
        total_ring_elapsed_ms,
        validated_elites_found,
        total_proposals: RING_BENCH_PROPOSALS,
        archive_promotions,
        best_transcontinental_550ms_tps: best_cell_tps[wan_idx],
        best_wan_300_800_envelope_tps: best_wan_envelope,
        best_constrained_upload_tps: best_cell_tps[up_idx],
        mean_four_regime_tps,
        transcontinental_anchor_cosine: best_cell_cos[wan_idx],
    })
}

fn print_ring_benchmark_report(r: &RingBenchmarkReport) {
    println!(
        "AETHERMESH-ANDROID-LAB // SYNTHETIC 4-NODE LOOPBACK RING BENCHMARK (seed=0x{:08X}, 1GB+2GB+4GB+8GB sim, 151,936-row synthetic Q4_0)",
        r.seed
    );
    println!("{}", "-".repeat(104));
    println!(
        "1GB Phone Peak Resident RAM : {:>7.2} MB  (Hard LMKD Ceiling <= 85.00 MB) [PASS]",
        r.peak_1gb_ram_mb
    );
    println!(
        "Sibling Node Peak RAM       : 2GB={:.2} MB | 4GB={:.2} MB | 8GB={:.2} MB | 4-8GB Layer Share={:.1}%",
        r.peak_2gb_ram_mb, r.peak_4gb_ram_mb, r.peak_8gb_ram_mb, r.heavy_anchor_layer_pct
    );
    println!(
        "LAN Ring Wire & Wall Time   : {:>7} B/proposal | {:>7.1} ms total ({:.2} ms/proposal)",
        r.avg_lan_wire_bytes_per_proposal,
        r.total_ring_elapsed_ms,
        r.total_ring_elapsed_ms / (r.total_proposals as f64)
    );
    println!(
        "Policy Discovery Efficiency : {:>3} / {:>3} Validated Elites ({:.1}% hit-rate) | {} Archive Promotions",
        r.validated_elites_found,
        r.total_proposals,
        (r.validated_elites_found as f64) * 100.0 / (r.total_proposals as f64),
        r.archive_promotions
    );
    println!(
        "Best TranscontinentalMobile : {:>7.3} tok/s (550ms) | {:>7.3} tok/s (300-800ms WAN Envelope) | Cosine={:.5}",
        r.best_transcontinental_550ms_tps,
        r.best_wan_300_800_envelope_tps,
        r.transcontinental_anchor_cosine
    );
    println!(
        "ConstrainedUpload & 4-Mean  : {:>7.3} tok/s (8.5Mbps Upload) | {:>7.3} tok/s (4-Regime Mean)",
        r.best_constrained_upload_tps,
        r.mean_four_regime_tps
    );
    println!("{}", "-".repeat(104));
}

/// Runs the live Forge ring worker pulling jobs from `GET /api/apk-forge/job`, synthesizing
/// and Canary-testing mutations across the 4 virtual/physical LAN phones, and submitting winners
/// to `POST /api/apk-forge/submit`.
fn run_live_forge_daemon(
    server_url: &str,
    max_iterations: usize,
    proposals_per_job: usize,
) -> Result<usize, String> {
    let vault_dir = std::env::temp_dir().join("aethermesh_apk_live_daemon");
    let mut cluster = FourPhoneCluster::spawn_virtual_ring(&vault_dir, RING_BENCHMARK_SEED)?;
    let ring = CollaborativeLanRing::connect(
        &cluster.peers,
        &cluster.vault_path,
        RING_MODEL_LAYERS,
        RING_HIDDEN_DIM,
        QWEN25_VOCAB_SIZE,
        RING_BENCHMARK_SEED,
    )?;

    let mut client = ForgeHttpClient::new(server_url);
    let mut synth = CollaborativePolicySynthesizer::new(RING_BENCHMARK_SEED);
    let mut iter = 0usize;
    let mut server_promotions = 0usize;

    println!(
        "apk-ring-daemon connected to 4-phone LAN ring (1GB peak={:.2} MB) -> Forge server {}",
        cluster.phone_1gb.meter.peak_resident_mb(),
        client.base_url()
    );

    loop {
        iter += 1;
        match client.fetch_job() {
            Ok(job) => {
                let eff_telem = job.effective_telemetry();
                synth.observe_incumbent_elite(&job.current_elite);
                synth.observe_job_telemetry(job.weakest_cell, Some(job.telemetry));
                synth.ingest_failed_hypotheses(&job.recent_failed_hypotheses);
                let target = job.weakest_cell;
                let mut best_candidate: Option<(PolicyProgram, f32)> = None;

                for _ in 0..proposals_per_job.max(1) {
                    let bundle = synth.propose_next_with_ring(&ring, Some(target))?;
                    if !bundle.canary_verdict.passed {
                        continue;
                    }
                    if let Ok(ev) =
                        evaluate_local_anchor_guard(&bundle.program, target, &eff_telem)
                    {
                        let beats_incumbent =
                            ev.effective_tokens_per_sec > job.current_elite.effective_tokens_per_sec;
                        let beats_local_best = best_candidate
                            .as_ref()
                            .map(|(_, tps)| ev.effective_tokens_per_sec > *tps)
                            .unwrap_or(true);
                        if beats_incumbent && beats_local_best {
                            best_candidate =
                                Some((bundle.program, ev.effective_tokens_per_sec));
                        }
                    }
                }

                if let Some((winner_prog, local_tps)) = best_candidate {
                    let submit_res = client.submit_winning_policy(target, &winner_prog)?;
                    if submit_res.promoted {
                        server_promotions += 1;
                        println!(
                            "[iter {iter}] PROMOTED {} on {:?}: {:.3} -> {:.3} tok/s",
                            winner_prog.policy_id,
                            target,
                            submit_res.incumbent_tps,
                            local_tps
                        );
                    } else {
                        println!(
                            "[iter {iter}] Candidate {} rejected by server: {:?}",
                            winner_prog.policy_id, submit_res.reject_reason
                        );
                    }
                } else {
                    println!(
                        "[iter {iter}] No local proposal beat incumbent {:.3} tok/s on {:?}",
                        job.current_elite.effective_tokens_per_sec, target
                    );
                }
            }
            Err(e) => {
                if max_iterations > 0 {
                    cluster.shutdown_all();
                    return Err(format!("Forge job fetch failed: {e}"));
                }
                eprintln!("[iter {iter}] Forge server unreachable ({e}); retrying in 2s...");
                std::thread::sleep(Duration::from_secs(2));
            }
        }

        if max_iterations > 0 && iter >= max_iterations {
            break;
        }
        if max_iterations == 0 {
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    cluster.shutdown_all();
    Ok(server_promotions)
}

/// Embedded end-to-end Forge self-test verifying `apk-ring-daemon` promotes winning policies
/// over real HTTP sockets against an `aethermesh-chrono`-compatible `/api/apk-forge/*` endpoint.
fn run_embedded_forge_self_test() -> Result<(), String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("self-test bind failed: {e}"))?;
    let _ = listener.set_nonblocking(true);
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_server = Arc::clone(&stop_flag);

    let server_handle = std::thread::spawn(move || {
        let mut cells: Vec<CellEliteEntry> = RegimeCell::ALL
            .into_iter()
            .map(|cell| {
                let g0 = PolicyProgram::baseline_g0();
                let telem = cell.canonical_inputs();
                let ev = evaluate_local_anchor_guard(&g0, cell, &telem).expect("seed G0");
                CellEliteEntry {
                    cell,
                    telemetry: telem,
                    program: g0,
                    active_outputs: ev.outputs,
                    anchor_cosine: ev.anchor_cosine,
                    effective_tokens_per_sec: ev.effective_tokens_per_sec,
                    vm_steps: ev.vm_steps,
                    promotions_count: 0,
                    samples_ingested: 0,
                }
            })
            .collect();
        let mut failures: Vec<FailedHypothesis> = Vec::new();

        while !stop_server.load(Ordering::Relaxed) {
            let mut stream = match listener.accept() {
                Ok((s, _)) => s,
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                }
                Err(_) => break,
            };
            let _ = stream.set_nonblocking(false);
            let _ = stream.set_read_timeout(Some(Duration::from_millis(2000)));
            let mut buf = [0u8; 16384];
            let Ok(n) = stream.read(&mut buf) else {
                continue;
            };
            if n == 0 {
                continue;
            }
            let req_text = String::from_utf8_lossy(&buf[..n]);
            let first_line = req_text.lines().next().unwrap_or("");

            let body_json = if first_line.starts_with("GET /api/apk-forge/job") {
                let weakest = cells
                    .iter()
                    .min_by(|a, b| {
                        a.effective_tokens_per_sec
                            .partial_cmp(&b.effective_tokens_per_sec)
                            .unwrap_or(core::cmp::Ordering::Equal)
                    })
                    .expect("cells")
                    .clone();
                serde_json::json!({
                    "weakest_cell": weakest.cell,
                    "telemetry": weakest.telemetry,
                    "current_elite": weakest,
                    "immutable_anchor_min_cosine": IMMUTABLE_ANCHOR_MIN_COSINE,
                    "max_vm_steps": MAX_VM_STEPS,
                    "recent_failed_hypotheses": failures,
                })
                .to_string()
            } else if first_line.starts_with("POST /api/apk-forge/submit") {
                let (_, req_body) = req_text.split_once("\r\n\r\n").unwrap_or(("", "{}"));
                let parsed: ApkForgeSubmitRequest =
                    serde_json::from_str(req_body).expect("parse submit");
                let entry = cells
                    .iter_mut()
                    .find(|c| c.cell == parsed.target_cell)
                    .expect("target cell");
                let incumbent = entry.effective_tokens_per_sec;
                match evaluate_local_anchor_guard(
                    &parsed.candidate,
                    parsed.target_cell,
                    &entry.telemetry,
                ) {
                    Ok(ev) if ev.effective_tokens_per_sec > incumbent => {
                        entry.program = parsed.candidate;
                        entry.active_outputs = ev.outputs;
                        entry.anchor_cosine = ev.anchor_cosine;
                        entry.effective_tokens_per_sec = ev.effective_tokens_per_sec;
                        entry.promotions_count += 1;
                        serde_json::json!({
                            "promoted": true,
                            "target_cell": parsed.target_cell,
                            "evaluation": ev,
                            "reject_reason": null,
                            "incumbent_tps": incumbent,
                        })
                        .to_string()
                    }
                    Ok(ev) => {
                        let reason = AnchorRejectReason::DidNotBeatElite {
                            candidate_tps: ev.effective_tokens_per_sec,
                            current_elite_tps: incumbent,
                        };
                        failures.push(FailedHypothesis {
                            policy_id: parsed.candidate.policy_id,
                            target_cell: parsed.target_cell,
                            reason: reason.clone(),
                            measured_cosine: Some(ev.anchor_cosine),
                            measured_tps: Some(ev.effective_tokens_per_sec),
                            vm_steps: ev.vm_steps,
                        });
                        serde_json::json!({
                            "promoted": false,
                            "target_cell": parsed.target_cell,
                            "evaluation": ev,
                            "reject_reason": reason,
                            "incumbent_tps": incumbent,
                        })
                        .to_string()
                    }
                    Err((reason, steps, cos)) => {
                        failures.push(FailedHypothesis {
                            policy_id: parsed.candidate.policy_id,
                            target_cell: parsed.target_cell,
                            reason: reason.clone(),
                            measured_cosine: cos,
                            measured_tps: None,
                            vm_steps: steps,
                        });
                        serde_json::json!({
                            "promoted": false,
                            "target_cell": parsed.target_cell,
                            "evaluation": null,
                            "reject_reason": reason,
                            "incumbent_tps": incumbent,
                        })
                        .to_string()
                    }
                }
            } else {
                "{\"error\":\"not_found\"}".to_string()
            };

            let http_resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body_json}",
                body_json.len()
            );
            let _ = stream.write_all(http_resp.as_bytes());
            let _ = stream.flush();
            drop(stream);
        }
    });

    let promotions = run_live_forge_daemon(&format!("http://{addr}"), 3, 12)?;
    stop_flag.store(true, Ordering::SeqCst);
    let _ = server_handle.join();

    if promotions == 0 {
        return Err("expected >= 1 Forge promotion during 3-iteration self-test".to_string());
    }
    println!("Forge self-test succeeded with {promotions} live policy promotions!");
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();

    if args.iter().any(|a| a == "--bench-ring") {
        match run_immutable_four_phone_ring_judge() {
            Ok(report) => {
                print_ring_benchmark_report(&report);
                return;
            }
            Err(e) => {
                eprintln!("RING BENCHMARK FAILED: {e}");
                std::process::exit(1);
            }
        }
    }

    if args.iter().any(|a| a == "--self-test-forge") {
        if let Err(e) = run_embedded_forge_self_test() {
            eprintln!("FORGE SELF-TEST FAILED: {e}");
            std::process::exit(1);
        }
        return;
    }

    // Touch apk_jni_bridge symbol reference so headless builds always link-check JNI exports too.
    let _jni_ready = apk_jni_bridge::checkpoint_and_shutdown_json();

    let mut server_url =
        std::env::var("AETHERMESH_SERVER_URL").unwrap_or_else(|_| "http://127.0.0.1:8080".to_string());
    let mut iterations = 0usize;
    let mut proposals_per_job = 10usize;

    let mut i = 1usize;
    while i < args.len() {
        match args[i].as_str() {
            "--server-url" if i + 1 < args.len() => {
                server_url = args[i + 1].clone();
                i += 2;
            }
            "--iterations" if i + 1 < args.len() => {
                iterations = args[i + 1].parse().unwrap_or(1);
                i += 2;
            }
            "--proposals-per-job" if i + 1 < args.len() => {
                proposals_per_job = args[i + 1].parse().unwrap_or(10);
                i += 2;
            }
            _ => {
                i += 1;
            }
        }
    }

    if let Err(e) = run_live_forge_daemon(&server_url, iterations, proposals_per_job) {
        eprintln!("apk-ring-daemon exited with error: {e}");
        std::process::exit(1);
    }
}
