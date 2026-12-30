// /crates/apk-jni-bridge/src/lib.rs
use apk_hardware_guard::cpu_topology::probe_host_cpu_thread_plan;
use apk_hardware_guard::thermal_ram::{
    dispatch_smart_plug_webhook, probe_host_lmkd_budget, DisplayPanelType,
};
use apk_hardware_guard::HardwareNodeGuard;
use apk_mmap_coder::lan_ring::{CollaborativeLanRing, VirtualPhoneNode};
use apk_mmap_coder::mmap_gguf::QWEN25_VOCAB_SIZE;
use apk_policy_synthesizer::evolutionary_dsl::{
    evaluate_local_anchor_guard, CollaborativePolicySynthesizer, RING_BENCHMARK_SEED,
};
use apk_policy_synthesizer::forge_client::{
    mask_worker_token, normalize_forge_base_url, parse_apk_update_manifest, ForgeHttpClient,
    COMPUTE_TOKEN_SYMBOL,
};
use serde::{Deserialize, Serialize};
use std::ffi::{c_char, c_void, CStr, CString};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

/// Standard JNI 1.2 C-ABI types (`jobject`, `jclass`, `jstring`, `jboolean`, `jint`, `jfloat`).
pub type JObject = *mut c_void;
pub type JClass = *mut c_void;
pub type JString = *mut c_void;
pub type JBoolean = u8;
pub type JInt = i32;
pub type JFloat = f32;
pub type JNIEnv = *const JNINativeInterface;

/// Standard JNI 1.2 `JNINativeInterface_` vtable layout (frozen across Android API 23..36 & OpenJDK).
#[repr(C)]
pub struct JNINativeInterface {
    pub reserved_0_to_166: [*const c_void; 167],
    pub new_string_utf: Option<unsafe extern "system" fn(*mut JNIEnv, *const c_char) -> JString>,
    pub get_string_utf_length: Option<unsafe extern "system" fn(*mut JNIEnv, JString) -> JInt>,
    pub get_string_utf_chars:
        Option<unsafe extern "system" fn(*mut JNIEnv, JString, *mut JBoolean) -> *const c_char>,
    pub release_string_utf_chars:
        Option<unsafe extern "system" fn(*mut JNIEnv, JString, *const c_char)>,
}

struct NativeEngineState {
    guard: HardwareNodeGuard,
    server_url: String,
    vault_dir: PathBuf,
    worker_token: Option<String>,
    account_handle: Option<String>,
    device_id: Option<String>,
    account_balance_micro: u64,
    device_earned_micro: u64,
    verified_batches: u64,
    last_reward_minted_micro: u64,
    forge_client: ForgeHttpClient,
    synthesizer: CollaborativePolicySynthesizer,
    checkpoints_saved: u64,
    proposals_evaluated: u64,
    promotions_submitted: u64,
}

static ENGINE_STATE: OnceLock<Mutex<Option<NativeEngineState>>> = OnceLock::new();

fn state_lock() -> &'static Mutex<Option<NativeEngineState>> {
    ENGINE_STATE.get_or_init(|| Mutex::new(None))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct JniInitConfig {
    pub node_id: String,
    pub soc_identifier: String,
    pub display_is_oled: bool,
    pub server_url: String,
    pub vault_dir: String,
    pub smart_plug_webhook_url: Option<String>,
    #[serde(default)]
    pub worker_token: Option<String>,
    #[serde(default)]
    pub account_handle: Option<String>,
    #[serde(default)]
    pub device_id: Option<String>,
}

fn normalize_opt_token(tok: Option<String>) -> Option<String> {
    tok.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// Mixes device `node_id` and session wall-clock entropy with `RING_BENCHMARK_SEED` so distinct
/// phones and service restarts evolve non-overlapping candidate trajectories.
fn derive_runtime_synthesizer_seed(node_id: &str) -> u64 {
    let mut h = RING_BENCHMARK_SEED ^ 0xD1B5_4A32_D192_ED03;
    for b in node_id.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    if let Ok(dur) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        h ^= (dur.as_nanos() as u64).rotate_left(17);
        h = h.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }
    if h == 0 {
        RING_BENCHMARK_SEED
    } else {
        h
    }
}

/// Safely reads a UTF-8 string from a JNI `jstring`, returning `None` on null pointers.
///
/// # Safety
/// Caller must pass a valid `env` pointer to a `JNIEnv` whose vtable implements `get_string_utf_chars`
/// and `release_string_utf_chars`.
unsafe fn jstring_to_rust(env: *mut JNIEnv, jstr: JString) -> Option<String> {
    if env.is_null() || (*env).is_null() || jstr.is_null() {
        return None;
    }
    let iface = &*(*env);
    let get_fn = iface.get_string_utf_chars?;
    let rel_fn = iface.release_string_utf_chars?;
    let mut is_copy: JBoolean = 0;
    let ptr = get_fn(env, jstr, &mut is_copy);
    if ptr.is_null() {
        return None;
    }
    let owned = CStr::from_ptr(ptr).to_string_lossy().into_owned();
    rel_fn(env, jstr, ptr);
    Some(owned)
}

/// Allocates a new JVM `jstring` from a Rust `&str`, sanitizing interior NUL bytes.
///
/// # Safety
/// Caller must pass a valid `env` pointer whose vtable implements `new_string_utf`.
unsafe fn rust_to_jstring(env: *mut JNIEnv, text: &str) -> JString {
    if env.is_null() || (*env).is_null() {
        return core::ptr::null_mut();
    }
    let iface = &*(*env);
    let Some(new_fn) = iface.new_string_utf else {
        return core::ptr::null_mut();
    };
    let clean = text.replace('\0', " ");
    match CString::new(clean) {
        Ok(cstr) => new_fn(env, cstr.as_ptr()),
        Err(_) => core::ptr::null_mut(),
    }
}

/// Pure-Rust core backing `nativeClaimPairingCode` (`POST /api/miner/pair/claim`).
/// Note: Returns `worker_token` ONLY directly to the pairing caller so Kotlin can persist it in
/// `Context.MODE_PRIVATE` `SharedPreferences`; never emitted in broadcast telemetry!
pub fn claim_pairing_code_json(
    server_url: &str,
    pairing_code: &str,
    device_name: &str,
) -> String {
    let client = ForgeHttpClient::new(server_url);
    match client.claim_pairing_code(pairing_code, device_name, "ANDROID-NDK") {
        Ok(res) => serde_json::json!({
            "ok": true,
            "worker_token": res.worker_token,
            "worker_token_masked": mask_worker_token(&res.worker_token),
            "account_handle": res.account_handle,
            "device_id": res.device_id,
            "label": res.label,
            "server_url": client.base_url(),
        })
        .to_string(),
        Err(e) => serde_json::json!({
            "ok": false,
            "error": e,
        })
        .to_string(),
    }
}

/// Pure-Rust core backing `nativeFetchWorkerStatus` (`GET /api/miner/worker/status`).
/// Never echoes the plaintext `worker_token` back in JSON; emits only `worker_token_masked`.
pub fn fetch_worker_status_json(server_url: &str, worker_token: &str) -> String {
    let clean_tok = normalize_opt_token(Some(worker_token.to_string()));
    let Some(tok) = clean_tok else {
        return serde_json::json!({
            "ok": false,
            "error": "missing worker_token"
        })
        .to_string();
    };
    let masked = mask_worker_token(&tok);
    let client = ForgeHttpClient::new(server_url).with_worker_token(Some(tok));
    match client.fetch_worker_status() {
        Ok(st) => {
            if let Ok(mut guard) = state_lock().lock() {
                if let Some(engine) = guard.as_mut() {
                    engine.account_handle = Some(st.account_handle.clone());
                    engine.device_id = Some(st.device_id.clone());
                    engine.account_balance_micro = st.account_balance_micro;
                    engine.device_earned_micro = st.device_earned_micro;
                    engine.verified_batches = st.verified_batches;
                }
            }
            serde_json::json!({
                "ok": true,
                "event": "miner_status",
                "miner_linked": true,
                "worker_token_masked": masked,
                "account_handle": st.account_handle,
                "device_id": st.device_id,
                "device_label": st.device_label,
                "account_balance_micro": st.account_balance_micro,
                "device_earned_micro": st.device_earned_micro,
                "verified_batches": st.verified_batches,
                "promotions_won": st.promotions_won,
                "display_symbol": st.display_symbol,
            })
            .to_string()
        }
        Err(e) => serde_json::json!({
            "ok": false,
            "worker_token_masked": masked,
            "error": e,
        })
        .to_string(),
    }
}

/// Pure-Rust core backing `nativeSetWorkerToken`: live-links or unlinks the running NDK engine
/// without resetting proposals or restarting the Foreground Service!
pub fn set_worker_token_json(
    worker_token: &str,
    account_handle: &str,
    device_id: &str,
) -> String {
    let Ok(mut guard_lock) = state_lock().lock() else {
        return serde_json::json!({"ok": false, "error": "mutex poisoned"}).to_string();
    };
    let clean_tok = normalize_opt_token(Some(worker_token.to_string()));
    let masked = clean_tok.as_deref().map(mask_worker_token);
    let linked = clean_tok.is_some();

    if let Some(engine) = guard_lock.as_mut() {
        engine.worker_token = clean_tok.clone();
        engine.forge_client.set_worker_token(clean_tok);
        if linked {
            engine.account_handle = normalize_opt_token(Some(account_handle.to_string()));
            engine.device_id = normalize_opt_token(Some(device_id.to_string()));
        } else {
            engine.account_handle = None;
            engine.device_id = None;
            engine.account_balance_micro = 0;
            engine.device_earned_micro = 0;
            engine.verified_batches = 0;
            engine.last_reward_minted_micro = 0;
        }
    }

    serde_json::json!({
        "ok": true,
        "event": "miner_auth_updated",
        "miner_linked": linked,
        "worker_token_masked": masked,
        "account_handle": if linked { Some(account_handle) } else { None },
        "device_id": if linked { Some(device_id) } else { None },
    })
    .to_string()
}

/// Pure-Rust core backing `nativeInitRingNode` (callable from both JNI and native tests).
pub fn init_ring_node_json(config_json: &str) -> String {
    let cfg: JniInitConfig = match serde_json::from_str(config_json) {
        Ok(c) => c,
        Err(e) => {
            return serde_json::json!({
                "ok": false,
                "error": format!("invalid JniInitConfig JSON: {e}")
            })
            .to_string();
        }
    };

    let ram_budget = probe_host_lmkd_budget();
    let total_ram_mb = ram_budget.mem_total_mb.round() as u64;
    let thread_plan = probe_host_cpu_thread_plan(total_ram_mb);
    let panel = if cfg.display_is_oled {
        DisplayPanelType::Oled
    } else {
        DisplayPanelType::IpsLcd
    };
    let normalized_server_url = normalize_forge_base_url(&cfg.server_url);
    let clean_worker_tok = normalize_opt_token(cfg.worker_token);
    let masked_tok = clean_worker_tok.as_deref().map(mask_worker_token);
    let clean_handle = normalize_opt_token(cfg.account_handle);
    let clean_dev_id = normalize_opt_token(cfg.device_id);

    let guard = HardwareNodeGuard {
        node_id: cfg.node_id.clone(),
        soc_identifier: cfg.soc_identifier.clone(),
        display_panel: panel,
        ram_budget,
        thread_plan: thread_plan.clone(),
        thermal_controller: apk_hardware_guard::thermal_ram::ThermalBatteryController::new(),
        smart_plug_webhook_url: cfg.smart_plug_webhook_url.clone(),
    };

    let resp = serde_json::json!({
        "ok": true,
        "event": "ring_init",
        "node_id": cfg.node_id,
        "server_url": normalized_server_url,
        "display_is_oled": cfg.display_is_oled,
        "miner_linked": clean_worker_tok.is_some(),
        "worker_token_masked": masked_tok,
        "account_handle": clean_handle,
        "device_id": clean_dev_id,
        "tier": format!("{:?}", ram_budget.tier),
        "effective_resident_cap_mb": ram_budget.effective_resident_cap_mb,
        "recommended_threads": thread_plan.recommended_threads,
        "target_pin_core_ids": thread_plan.target_pin_core_ids,
    });

    let synth_seed = derive_runtime_synthesizer_seed(&cfg.node_id);
    let forge_client = ForgeHttpClient::new(normalized_server_url.clone())
        .with_worker_token(clean_worker_tok.clone());

    if let Ok(mut slot) = state_lock().lock() {
        *slot = Some(NativeEngineState {
            guard,
            server_url: normalized_server_url,
            vault_dir: PathBuf::from(cfg.vault_dir),
            worker_token: clean_worker_tok,
            account_handle: clean_handle,
            device_id: clean_dev_id,
            account_balance_micro: 0,
            device_earned_micro: 0,
            verified_batches: 0,
            last_reward_minted_micro: 0,
            forge_client,
            synthesizer: CollaborativePolicySynthesizer::new(synth_seed),
            checkpoints_saved: 0,
            proposals_evaluated: 0,
            promotions_submitted: 0,
        });
    }

    resp.to_string()
}

/// Live hot-reload of `server_url` and `display_is_oled` while the Foreground Service is running.
pub fn update_runtime_config_json(server_url: &str, display_is_oled: bool) -> String {
    let Ok(mut guard_lock) = state_lock().lock() else {
        return serde_json::json!({"ok": false, "error": "mutex poisoned"}).to_string();
    };
    let Some(engine) = guard_lock.as_mut() else {
        return serde_json::json!({"ok": false, "error": "engine not initialized"}).to_string();
    };

    if !server_url.trim().is_empty() {
        let next_url = normalize_forge_base_url(server_url);
        if next_url != engine.server_url {
            engine.server_url = next_url.clone();
            engine.forge_client =
                ForgeHttpClient::new(next_url).with_worker_token(engine.worker_token.clone());
        }
    }
    engine.guard.display_panel = if display_is_oled {
        DisplayPanelType::Oled
    } else {
        DisplayPanelType::IpsLcd
    };

    serde_json::json!({
        "ok": true,
        "event": "runtime_config_updated",
        "server_url": engine.server_url,
        "display_is_oled": display_is_oled,
        "miner_linked": engine.worker_token.is_some(),
        "worker_token_masked": engine.worker_token.as_deref().map(mask_worker_token),
        "proposals_evaluated": engine.proposals_evaluated,
        "promotions_submitted": engine.promotions_submitted,
    })
    .to_string()
}

/// Pure-Rust core backing `nativeEvaluateHardwareTick`.
pub fn evaluate_hardware_tick_json(
    battery_temp_c: f32,
    battery_pct: i32,
    active_compute_batch: bool,
) -> String {
    let Ok(mut guard_lock) = state_lock().lock() else {
        return serde_json::json!({"ok": false, "error": "mutex poisoned"}).to_string();
    };
    let Some(engine) = guard_lock.as_mut() else {
        return serde_json::json!({"ok": false, "error": "engine not initialized"}).to_string();
    };

    let pct_u8 = battery_pct.clamp(0, 100) as u8;
    let decision = engine
        .guard
        .evaluate_tick(battery_temp_c, pct_u8, active_compute_batch);

    if let (Some(action), Some(url)) = (
        decision.plug_webhook_action,
        engine.guard.smart_plug_webhook_url.as_deref(),
    ) {
        let _ = dispatch_smart_plug_webhook(
            url,
            &engine.guard.node_id,
            action,
            pct_u8,
            battery_temp_c,
        );
    }

    serde_json::json!({
        "ok": true,
        "event": "hw_tick",
        "allow_compute": decision.allow_compute,
        "thermal_state": format!("{:?}", decision.thermal_state),
        "temp_c": battery_temp_c,
        "battery_pct": pct_u8,
        "recommended_threads": decision.recommended_threads,
        "enable_black_oled_activity": decision.enable_black_oled_activity,
        "plug_webhook_action": decision.plug_webhook_action.map(|a| a.as_str()),
        "canary_sandbox_limit_mb": decision.canary_sandbox_limit_mb,
        "effective_resident_cap_mb": engine.guard.ram_budget.effective_resident_cap_mb,
    })
    .to_string()
}

/// Pure-Rust core backing `nativeRunForgeOptimizationStep`.
/// Authenticates with `Authorization: Bearer <worker_token>` when linked, echoes `job_id`/`job_nonce`
/// challenges, parses minted `Ŧ` micro-rewards, and refreshes `GET /api/miner/worker/status` every 6 ticks.
pub fn run_forge_optimization_step_json() -> String {
    let Ok(mut guard_lock) = state_lock().lock() else {
        return serde_json::json!({"ok": false, "error": "mutex poisoned"}).to_string();
    };
    let Some(engine) = guard_lock.as_mut() else {
        return serde_json::json!({"ok": false, "error": "engine not initialized"}).to_string();
    };

    if !engine.guard.thermal_controller.is_compute_allowed() {
        return serde_json::json!({
            "ok": true,
            "event": "thermal_pause",
            "paused_for_thermal": true,
            "temp_c": engine.guard.thermal_controller.last_temp_c(),
            "proposals_evaluated": engine.proposals_evaluated,
            "promotions_submitted": engine.promotions_submitted,
            "miner_linked": engine.worker_token.is_some(),
            "account_handle": engine.account_handle,
            "account_balance_micro": engine.account_balance_micro,
            "device_earned_micro": engine.device_earned_micro,
        })
        .to_string();
    }

    let active_url = engine.forge_client.base_url().to_string();
    let masked_tok = engine.forge_client.masked_worker_token();
    let is_linked = engine.forge_client.has_worker_token();

    let (
        target_cell,
        incumbent_tps,
        forge_online,
        forge_error,
        has_pouc_challenge,
        job_id_opt,
        incumbent_program_opt,
        job_telemetry_opt,
    ) = match engine.forge_client.fetch_job() {
        Ok(job) => {
            let eff_telem = job.effective_telemetry();
            engine
                .synthesizer
                .observe_incumbent_elite(&job.current_elite);
            engine
                .synthesizer
                .observe_job_telemetry(job.weakest_cell, Some(job.telemetry));
            engine
                .synthesizer
                .ingest_failed_hypotheses(&job.recent_failed_hypotheses);
            let has_challenge = job.job_id.is_some() || job.job_nonce.is_some();
            (
                Some(job.weakest_cell),
                job.current_elite.effective_tokens_per_sec,
                true,
                None,
                has_challenge,
                job.job_id.clone(),
                Some(job.current_elite.program),
                Some(eff_telem),
            )
        }
        Err(err) => (None, 0.0, false, Some(err), false, None, None, None),
    };

    let _ = std::fs::create_dir_all(&engine.vault_dir);
    let vault_path = engine.vault_dir.join("qwen25_apk_jni_vault.gguf");

    let Ok(mut edge_node) = VirtualPhoneNode::spawn(
        format!("{}-canary", engine.guard.node_id),
        1024,
        240,
        32,
        "CanarySandbox",
        &vault_path,
        12,
        64,
        QWEN25_VOCAB_SIZE,
        RING_BENCHMARK_SEED,
    ) else {
        return serde_json::json!({"ok": false, "error": "failed to spawn canary worker"}).to_string();
    };
    let Ok(mut anchor_node) = VirtualPhoneNode::spawn(
        engine.guard.node_id.clone(),
        4096,
        2048,
        64,
        engine.guard.soc_identifier.clone(),
        &vault_path,
        12,
        64,
        QWEN25_VOCAB_SIZE,
        RING_BENCHMARK_SEED,
    ) else {
        edge_node.shutdown();
        return serde_json::json!({"ok": false, "error": "failed to spawn anchor worker"}).to_string();
    };

    let peers = vec![edge_node.beacon.clone(), anchor_node.beacon.clone()];
    let step_json = match CollaborativeLanRing::connect(
        &peers,
        &vault_path,
        12,
        64,
        QWEN25_VOCAB_SIZE,
        RING_BENCHMARK_SEED,
    )
    .and_then(|ring| engine.synthesizer.propose_next_with_ring(&ring, target_cell))
    {
        Ok(bundle) => {
            engine.proposals_evaluated += 1;
            engine.last_reward_minted_micro = 0;
            let mut promoted_on_server = false;
            let mut submit_err: Option<String> = None;

            if forge_online && bundle.canary_verdict.passed {
                let effective_eval = match job_telemetry_opt.as_ref() {
                    Some(job_telem) => evaluate_local_anchor_guard(
                        &bundle.program,
                        bundle.target_cell,
                        job_telem,
                    )
                    .ok()
                    .or_else(|| bundle.local_eval.clone()),
                    None => bundle.local_eval.clone(),
                };
                let distinct_from_incumbent = incumbent_program_opt
                    .as_ref()
                    .map(|inc| {
                        inc.instructions != bundle.program.instructions
                            && inc.policy_id != bundle.program.policy_id
                    })
                    .unwrap_or(true);

                if let Some(ref ev) = effective_eval {
                    let beats_incumbent =
                        ev.effective_tokens_per_sec > incumbent_tps && incumbent_tps > 0.0;
                    // Submit distinct mutated candidate whenever beating incumbent OR completing an authenticated / PoUC challenge batch!
                    if distinct_from_incumbent
                        && (beats_incumbent || is_linked || has_pouc_challenge)
                    {
                        match engine
                            .forge_client
                            .submit_winning_policy(bundle.target_cell, &bundle.program)
                        {
                            Ok(sub) => {
                                if sub.promoted {
                                    promoted_on_server = true;
                                    engine.promotions_submitted += 1;
                                }
                                if let Some(minted) = sub.reward_minted_micro {
                                    engine.last_reward_minted_micro = minted;
                                    engine.device_earned_micro =
                                        engine.device_earned_micro.saturating_add(minted);
                                    engine.verified_batches =
                                        engine.verified_batches.saturating_add(1);
                                }
                                if let Some(dev_tot) = sub.device_earned_micro {
                                    engine.device_earned_micro = dev_tot;
                                }
                                if let Some(bal) = sub.account_balance_micro {
                                    engine.account_balance_micro = bal;
                                }
                            }
                            Err(e) => {
                                submit_err = Some(e);
                            }
                        }
                    }
                }
            }

            // Periodically sync authoritative balance & per-device stats every 6 ticks when linked.
            if is_linked && forge_online && (engine.proposals_evaluated % 6 == 1) {
                if let Ok(st) = engine.forge_client.fetch_worker_status() {
                    engine.account_handle = Some(st.account_handle);
                    engine.device_id = Some(st.device_id);
                    engine.account_balance_micro = st.account_balance_micro;
                    engine.device_earned_micro = st.device_earned_micro;
                    engine.verified_batches = st.verified_batches;
                    if st.promotions_won > engine.promotions_submitted {
                        engine.promotions_submitted = st.promotions_won;
                    }
                }
            }

            let vault_bytes = std::fs::metadata(&vault_path).map(|m| m.len()).unwrap_or(0);
            let vault_decimal_mb = (vault_bytes as f64) / 1_000_000.0;
            let link_state = if forge_online && submit_err.is_none() {
                "ONLINE"
            } else {
                "ERR"
            };
            serde_json::json!({
                "ok": true,
                "event": "forge_step",
                "server_url": active_url,
                "forge_online": forge_online && submit_err.is_none(),
                "forge_link_state": link_state,
                "forge_error": submit_err.or(forge_error),
                "job_id": job_id_opt,
                "miner_linked": is_linked,
                "worker_token_masked": masked_tok,
                "account_handle": engine.account_handle,
                "device_id": engine.device_id,
                "account_balance_micro": engine.account_balance_micro,
                "device_earned_micro": engine.device_earned_micro,
                "reward_minted_micro": engine.last_reward_minted_micro,
                "verified_batches": engine.verified_batches,
                "display_symbol": COMPUTE_TOKEN_SYMBOL,
                "policy_id": bundle.program.policy_id,
                "target_cell": bundle.target_cell.as_str(),
                "canary_passed": bundle.canary_verdict.passed,
                "local_tps": bundle.local_eval.as_ref().map(|e| e.effective_tokens_per_sec),
                "incumbent_tps": incumbent_tps,
                "anchor_cosine": bundle.local_eval.as_ref().map(|e| e.anchor_cosine),
                "vm_steps": bundle.local_eval.as_ref().map(|e| e.vm_steps),
                "promoted_on_server": promoted_on_server,
                "proposals_evaluated": engine.proposals_evaluated,
                "promotions_submitted": engine.promotions_submitted,
                "vault_size_mb": (vault_decimal_mb * 100.0).round() / 100.0,
            })
            .to_string()
        }
        Err(e) => serde_json::json!({"ok": false, "error": e}).to_string(),
    };

    edge_node.shutdown();
    anchor_node.shutdown();
    step_json
}

/// Pure-Rust core backing `nativeCheckpointAndShutdown` (invoked on Android 15/16 `onTimeout()`).
pub fn checkpoint_and_shutdown_json() -> String {
    let Ok(mut guard_lock) = state_lock().lock() else {
        return serde_json::json!({"ok": false, "error": "mutex poisoned"}).to_string();
    };
    if let Some(mut engine) = guard_lock.take() {
        engine.forge_client.close_pooled_connection();
        engine.checkpoints_saved += 1;
        let ckpt_path = engine.vault_dir.join("fgs_checkpoint.json");
        let ckpt_body = serde_json::json!({
            "node_id": engine.guard.node_id,
            "account_handle": engine.account_handle,
            "account_balance_micro": engine.account_balance_micro,
            "device_earned_micro": engine.device_earned_micro,
            "proposals_evaluated": engine.proposals_evaluated,
            "promotions_submitted": engine.promotions_submitted,
            "checkpoints_saved": engine.checkpoints_saved,
        });
        let _ = std::fs::create_dir_all(&engine.vault_dir);
        let _ = std::fs::write(&ckpt_path, ckpt_body.to_string());
        return serde_json::json!({
            "ok": true,
            "event": "checkpoint",
            "checkpointed": true,
            "checkpoint_path": ckpt_path.to_string_lossy(),
            "proposals_evaluated": engine.proposals_evaluated,
            "promotions_submitted": engine.promotions_submitted,
        })
        .to_string();
    }
    serde_json::json!({"ok": true, "event": "checkpoint", "checkpointed": false}).to_string()
}

// ============================================================================
// Safe Panic-Guarded JNI C-ABI Exports (`io.aethermesh.optimizer.NativeBridge`)
// ============================================================================

#[no_mangle]
pub unsafe extern "system" fn Java_io_aethermesh_optimizer_NativeBridge_nativeInitRingNode(
    env: *mut JNIEnv,
    _class: JClass,
    config_json: JString,
) -> JString {
    let result = std::panic::catch_unwind(|| {
        let input = jstring_to_rust(env, config_json).unwrap_or_else(|| "{}".to_string());
        init_ring_node_json(&input)
    })
    .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"JNI panic caught\"}".to_string());
    rust_to_jstring(env, &result)
}

#[no_mangle]
pub unsafe extern "system" fn Java_io_aethermesh_optimizer_NativeBridge_nativeUpdateRuntimeConfig(
    env: *mut JNIEnv,
    _class: JClass,
    server_url: JString,
    display_is_oled: JBoolean,
) -> JString {
    let result = std::panic::catch_unwind(|| {
        let url = jstring_to_rust(env, server_url).unwrap_or_default();
        update_runtime_config_json(&url, display_is_oled != 0)
    })
    .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"JNI panic caught\"}".to_string());
    rust_to_jstring(env, &result)
}

#[no_mangle]
pub unsafe extern "system" fn Java_io_aethermesh_optimizer_NativeBridge_nativeClaimPairingCode(
    env: *mut JNIEnv,
    _class: JClass,
    server_url: JString,
    pairing_code: JString,
    device_name: JString,
) -> JString {
    let result = std::panic::catch_unwind(|| {
        let url = jstring_to_rust(env, server_url).unwrap_or_default();
        let code = jstring_to_rust(env, pairing_code).unwrap_or_default();
        let dev = jstring_to_rust(env, device_name).unwrap_or_else(|| "AndroidNode".to_string());
        claim_pairing_code_json(&url, &code, &dev)
    })
    .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"JNI panic caught\"}".to_string());
    rust_to_jstring(env, &result)
}

#[no_mangle]
pub unsafe extern "system" fn Java_io_aethermesh_optimizer_NativeBridge_nativeFetchWorkerStatus(
    env: *mut JNIEnv,
    _class: JClass,
    server_url: JString,
    worker_token: JString,
) -> JString {
    let result = std::panic::catch_unwind(|| {
        let url = jstring_to_rust(env, server_url).unwrap_or_default();
        let tok = jstring_to_rust(env, worker_token).unwrap_or_default();
        fetch_worker_status_json(&url, &tok)
    })
    .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"JNI panic caught\"}".to_string());
    rust_to_jstring(env, &result)
}

#[no_mangle]
pub unsafe extern "system" fn Java_io_aethermesh_optimizer_NativeBridge_nativeSetWorkerToken(
    env: *mut JNIEnv,
    _class: JClass,
    worker_token: JString,
    account_handle: JString,
    device_id: JString,
) -> JString {
    let result = std::panic::catch_unwind(|| {
        let tok = jstring_to_rust(env, worker_token).unwrap_or_default();
        let handle = jstring_to_rust(env, account_handle).unwrap_or_default();
        let dev = jstring_to_rust(env, device_id).unwrap_or_default();
        set_worker_token_json(&tok, &handle, &dev)
    })
    .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"JNI panic caught\"}".to_string());
    rust_to_jstring(env, &result)
}

#[no_mangle]
pub unsafe extern "system" fn Java_io_aethermesh_optimizer_NativeBridge_nativeEvaluateHardwareTick(
    env: *mut JNIEnv,
    _class: JClass,
    battery_temp_c: JFloat,
    battery_pct: JInt,
    active_compute_batch: JBoolean,
) -> JString {
    let result = std::panic::catch_unwind(|| {
        evaluate_hardware_tick_json(battery_temp_c, battery_pct, active_compute_batch != 0)
    })
    .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"JNI panic caught\"}".to_string());
    rust_to_jstring(env, &result)
}

#[no_mangle]
pub unsafe extern "system" fn Java_io_aethermesh_optimizer_NativeBridge_nativeRunForgeOptimizationStep(
    env: *mut JNIEnv,
    _class: JClass,
) -> JString {
    let result = std::panic::catch_unwind(run_forge_optimization_step_json)
        .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"JNI panic caught\"}".to_string());
    rust_to_jstring(env, &result)
}

/// Pure-Rust core backing `nativeParseUpdateManifest` for `UpdateChecker.kt`.
pub fn parse_update_manifest_json(raw_json: &str, current_version_code: i32) -> String {
    let cur_u32 = current_version_code.max(0) as u32;
    match parse_apk_update_manifest(raw_json, cur_u32) {
        Ok(Some(upd)) => serde_json::json!({
            "ok": true,
            "update_available": true,
            "version_code": upd.version_code,
            "version_name": upd.version_name,
            "download_url": upd.download_url,
            "github_release_url": upd.github_release_url,
            "sha256": upd.sha256,
            "sha256_short": upd.sha256_short,
            "notes": upd.notes,
        })
        .to_string(),
        Ok(None) => serde_json::json!({
            "ok": true,
            "update_available": false,
        })
        .to_string(),
        Err(e) => serde_json::json!({
            "ok": false,
            "update_available": false,
            "error": e,
        })
        .to_string(),
    }
}

#[no_mangle]
pub unsafe extern "system" fn Java_io_aethermesh_optimizer_NativeBridge_nativeParseUpdateManifest(
    env: *mut JNIEnv,
    _class: JClass,
    raw_json: JString,
    current_version_code: JInt,
) -> JString {
    let result = std::panic::catch_unwind(|| {
        let json_str = jstring_to_rust(env, raw_json).unwrap_or_default();
        parse_update_manifest_json(&json_str, current_version_code)
    })
    .unwrap_or_else(|_| "{\"ok\":false,\"update_available\":false,\"error\":\"JNI panic caught\"}".to_string());
    rust_to_jstring(env, &result)
}

#[no_mangle]
pub unsafe extern "system" fn Java_io_aethermesh_optimizer_NativeBridge_nativeCheckpointAndShutdown(
    env: *mut JNIEnv,
    _class: JClass,
) -> JString {
    let result = std::panic::catch_unwind(checkpoint_and_shutdown_json)
        .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"JNI panic caught\"}".to_string());
    rust_to_jstring(env, &result)
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "system" fn mock_new_string_utf(
        _env: *mut JNIEnv,
        chars: *const c_char,
    ) -> JString {
        let s = CStr::from_ptr(chars).to_string_lossy().into_owned();
        Box::into_raw(Box::new(s)) as JString
    }

    unsafe extern "system" fn mock_get_string_utf_chars(
        _env: *mut JNIEnv,
        jstr: JString,
        is_copy: *mut JBoolean,
    ) -> *const c_char {
        if !is_copy.is_null() {
            *is_copy = 1;
        }
        let s = &*(jstr as *const String);
        CString::new(s.as_str()).expect("cstring").into_raw()
    }

    unsafe extern "system" fn mock_release_string_utf_chars(
        _env: *mut JNIEnv,
        _jstr: JString,
        chars: *const c_char,
    ) {
        if !chars.is_null() {
            let _ = CString::from_raw(chars as *mut c_char);
        }
    }

    #[test]
    fn jni_exports_execute_end_to_end_via_mock_vtable() {
        let iface = JNINativeInterface {
            reserved_0_to_166: [core::ptr::null(); 167],
            new_string_utf: Some(mock_new_string_utf),
            get_string_utf_length: None,
            get_string_utf_chars: Some(mock_get_string_utf_chars),
            release_string_utf_chars: Some(mock_release_string_utf_chars),
        };
        let mut env_ptr: JNIEnv = &iface;
        let tmp_dir = std::env::temp_dir().join("aethermesh_apk_jni_test");
        let raw_secret = "ccw_supersecret_token_9876";

        let cfg = serde_json::json!({
            "node_id": "jni-pixel-test",
            "soc_identifier": "Qualcomm Snapdragon 8 Gen 2",
            "display_is_oled": true,
            "server_url": "http://127.0.0.1:9",
            "vault_dir": tmp_dir.to_string_lossy(),
            "smart_plug_webhook_url": null,
            "worker_token": raw_secret,
            "account_handle": "cc1_test_miner",
            "device_id": "dev_test_01"
        })
        .to_string();
        let cfg_box = Box::into_raw(Box::new(cfg)) as JString;

        unsafe {
            let init_jstr = Java_io_aethermesh_optimizer_NativeBridge_nativeInitRingNode(
                &mut env_ptr,
                core::ptr::null_mut(),
                cfg_box,
            );
            let init_out = *Box::from_raw(init_jstr as *mut String);
            let _ = Box::from_raw(cfg_box as *mut String);
            assert!(init_out.contains("\"ok\":true"));
            assert!(init_out.contains("\"miner_linked\":true"));
            assert!(init_out.contains("\"ccw_****9876\""));
            assert!(
                !init_out.contains(raw_secret),
                "JNI init response must NEVER expose plaintext worker_token"
            );

            // Live hot-reload of OLED mode via nativeUpdateRuntimeConfig
            let url_box = Box::into_raw(Box::new("http://127.0.0.1:9".to_string())) as JString;
            let upd_jstr = Java_io_aethermesh_optimizer_NativeBridge_nativeUpdateRuntimeConfig(
                &mut env_ptr,
                core::ptr::null_mut(),
                url_box,
                0,
            );
            let upd_out = *Box::from_raw(upd_jstr as *mut String);
            assert!(upd_out.contains("\"display_is_oled\":false"));
            assert!(!upd_out.contains(raw_secret));

            let upd2_jstr = Java_io_aethermesh_optimizer_NativeBridge_nativeUpdateRuntimeConfig(
                &mut env_ptr,
                core::ptr::null_mut(),
                url_box,
                1,
            );
            let _ = *Box::from_raw(upd2_jstr as *mut String);
            let _ = Box::from_raw(url_box as *mut String);

            // Test live token rotation / unlink & re-link via nativeSetWorkerToken
            let empty_box = Box::into_raw(Box::new(String::new())) as JString;
            let unlink_jstr = Java_io_aethermesh_optimizer_NativeBridge_nativeSetWorkerToken(
                &mut env_ptr,
                core::ptr::null_mut(),
                empty_box,
                empty_box,
                empty_box,
            );
            let unlink_out = *Box::from_raw(unlink_jstr as *mut String);
            let _ = Box::from_raw(empty_box as *mut String);
            assert!(unlink_out.contains("\"miner_linked\":false"));

            let tok_box = Box::into_raw(Box::new(raw_secret.to_string())) as JString;
            let handle_box = Box::into_raw(Box::new("cc1_test_miner".to_string())) as JString;
            let dev_box = Box::into_raw(Box::new("dev_test_01".to_string())) as JString;
            let relink_jstr = Java_io_aethermesh_optimizer_NativeBridge_nativeSetWorkerToken(
                &mut env_ptr,
                core::ptr::null_mut(),
                tok_box,
                handle_box,
                dev_box,
            );
            let relink_out = *Box::from_raw(relink_jstr as *mut String);
            let _ = Box::from_raw(tok_box as *mut String);
            let _ = Box::from_raw(handle_box as *mut String);
            let _ = Box::from_raw(dev_box as *mut String);
            assert!(relink_out.contains("\"miner_linked\":true"));
            assert!(!relink_out.contains(raw_secret));

            let tick_jstr = Java_io_aethermesh_optimizer_NativeBridge_nativeEvaluateHardwareTick(
                &mut env_ptr,
                core::ptr::null_mut(),
                33.0,
                65,
                1,
            );
            let tick_out = *Box::from_raw(tick_jstr as *mut String);
            assert!(tick_out.contains("\"enable_black_oled_activity\":true"));

            let hot_jstr = Java_io_aethermesh_optimizer_NativeBridge_nativeEvaluateHardwareTick(
                &mut env_ptr,
                core::ptr::null_mut(),
                38.0,
                65,
                1,
            );
            let hot_out = *Box::from_raw(hot_jstr as *mut String);
            assert!(hot_out.contains("\"allow_compute\":false"));

            let cool_jstr = Java_io_aethermesh_optimizer_NativeBridge_nativeEvaluateHardwareTick(
                &mut env_ptr,
                core::ptr::null_mut(),
                33.5,
                65,
                1,
            );
            let _ = *Box::from_raw(cool_jstr as *mut String);

            let step_jstr =
                Java_io_aethermesh_optimizer_NativeBridge_nativeRunForgeOptimizationStep(
                    &mut env_ptr,
                    core::ptr::null_mut(),
                );
            let step_out = *Box::from_raw(step_jstr as *mut String);
            assert!(step_out.contains("\"ok\":true"));
            assert!(step_out.contains("\"canary_passed\":true"));
            assert!(step_out.contains("\"ccw_****9876\""));
            assert!(
                !step_out.contains(raw_secret),
                "JNI step broadcast JSON must NEVER leak plaintext worker_token"
            );

            let ckpt_jstr = Java_io_aethermesh_optimizer_NativeBridge_nativeCheckpointAndShutdown(
                &mut env_ptr,
                core::ptr::null_mut(),
            );
            let ckpt_out = *Box::from_raw(ckpt_jstr as *mut String);
            assert!(ckpt_out.contains("\"checkpointed\":true"));

            let upd_manifest = serde_json::json!({
                "version_code": 10,
                "version_name": "0.4.5",
                "download_url": "https://cocursive.com/AetherMesh-Optimizer.apk",
                "github_release_url": "https://github.com/cocursive/aethermesh-optimizer/releases/tag/v0.4.5",
                "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                "notes": "Test JNI update parser"
            })
            .to_string();
            let upd_box = Box::into_raw(Box::new(upd_manifest)) as JString;
            let parsed_upd_jstr =
                Java_io_aethermesh_optimizer_NativeBridge_nativeParseUpdateManifest(
                    &mut env_ptr,
                    core::ptr::null_mut(),
                    upd_box,
                    9,
                );
            let parsed_upd_out = *Box::from_raw(parsed_upd_jstr as *mut String);
            let _ = Box::from_raw(upd_box as *mut String);
            assert!(parsed_upd_out.contains("\"update_available\":true"));
            assert!(parsed_upd_out.contains("\"version_code\":10"));
        }

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
