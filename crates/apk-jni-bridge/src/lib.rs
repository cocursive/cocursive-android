// /crates/apk-jni-bridge/src/lib.rs
use apk_hardware_guard::cpu_topology::probe_host_cpu_thread_plan;
use apk_hardware_guard::thermal_ram::{
    dispatch_smart_plug_webhook, probe_host_lmkd_budget, DisplayPanelType,
};
use apk_hardware_guard::HardwareNodeGuard;
use apk_mmap_coder::lan_ring::{CollaborativeLanRing, VirtualPhoneNode};
use apk_mmap_coder::mmap_gguf::QWEN25_VOCAB_SIZE;
use apk_policy_synthesizer::evolutionary_dsl::{
    CollaborativePolicySynthesizer, RING_BENCHMARK_SEED,
};
use apk_policy_synthesizer::forge_client::{normalize_forge_base_url, ForgeHttpClient};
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
        "tier": format!("{:?}", ram_budget.tier),
        "effective_resident_cap_mb": ram_budget.effective_resident_cap_mb,
        "recommended_threads": thread_plan.recommended_threads,
        "target_pin_core_ids": thread_plan.target_pin_core_ids,
    });

    if let Ok(mut slot) = state_lock().lock() {
        *slot = Some(NativeEngineState {
            guard,
            server_url: normalized_server_url,
            vault_dir: PathBuf::from(cfg.vault_dir),
            synthesizer: CollaborativePolicySynthesizer::new(RING_BENCHMARK_SEED),
            checkpoints_saved: 0,
            proposals_evaluated: 0,
            promotions_submitted: 0,
        });
    }

    resp.to_string()
}

/// Live hot-reload of `server_url` and `display_is_oled` while the Foreground Service is running,
/// preserving evolved `CollaborativePolicySynthesizer` state and proposal/promotion counters.
pub fn update_runtime_config_json(server_url: &str, display_is_oled: bool) -> String {
    let Ok(mut guard_lock) = state_lock().lock() else {
        return serde_json::json!({"ok": false, "error": "mutex poisoned"}).to_string();
    };
    let Some(engine) = guard_lock.as_mut() else {
        return serde_json::json!({"ok": false, "error": "engine not initialized"}).to_string();
    };

    if !server_url.trim().is_empty() {
        engine.server_url = normalize_forge_base_url(server_url);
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
        })
        .to_string();
    }

    let mut client = ForgeHttpClient::new(engine.server_url.clone());
    let active_url = client.base_url().to_string();
    let (target_cell, incumbent_tps, forge_online, forge_error) = match client.fetch_job() {
        Ok(job) => {
            engine
                .synthesizer
                .ingest_failed_hypotheses(&job.recent_failed_hypotheses);
            (
                Some(job.weakest_cell),
                job.current_elite.effective_tokens_per_sec,
                true,
                None,
            )
        }
        Err(err) => (None, 0.0, false, Some(err)),
    };

    let _ = std::fs::create_dir_all(&engine.vault_dir);
    let vault_path = engine.vault_dir.join("qwen25_apk_jni_vault.gguf");

    // Spin up local loopback edge+anchor pair when no external Wi-Fi sibling is reachable yet.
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
            let mut promoted_on_server = false;
            let mut submit_err: Option<String> = None;
            if forge_online {
                if let Some(ref ev) = bundle.local_eval {
                    if ev.effective_tokens_per_sec > incumbent_tps && incumbent_tps > 0.0 {
                        match client.submit_winning_policy(bundle.target_cell, &bundle.program) {
                            Ok(sub) => {
                                if sub.promoted {
                                    promoted_on_server = true;
                                    engine.promotions_submitted += 1;
                                }
                            }
                            Err(e) => {
                                submit_err = Some(e);
                            }
                        }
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
        engine.checkpoints_saved += 1;
        let ckpt_path = engine.vault_dir.join("fgs_checkpoint.json");
        let ckpt_body = serde_json::json!({
            "node_id": engine.guard.node_id,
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

        let cfg = serde_json::json!({
            "node_id": "jni-pixel-test",
            "soc_identifier": "Qualcomm Snapdragon 8 Gen 2",
            "display_is_oled": true,
            "server_url": "http://127.0.0.1:9",
            "vault_dir": tmp_dir.to_string_lossy(),
            "smart_plug_webhook_url": null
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

            // Re-enable OLED live and verify Snapdragon OLED gate returns true at 33.0°C!
            let upd2_jstr = Java_io_aethermesh_optimizer_NativeBridge_nativeUpdateRuntimeConfig(
                &mut env_ptr,
                core::ptr::null_mut(),
                url_box,
                1,
            );
            let _ = *Box::from_raw(upd2_jstr as *mut String);
            let _ = Box::from_raw(url_box as *mut String);

            let tick_jstr = Java_io_aethermesh_optimizer_NativeBridge_nativeEvaluateHardwareTick(
                &mut env_ptr,
                core::ptr::null_mut(),
                33.0,
                65,
                1,
            );
            let tick_out = *Box::from_raw(tick_jstr as *mut String);
            assert!(tick_out.contains("\"enable_black_oled_activity\":true"));

            // Overheat at 38.0°C -> thermal pause + black OLED disabled!
            let hot_jstr = Java_io_aethermesh_optimizer_NativeBridge_nativeEvaluateHardwareTick(
                &mut env_ptr,
                core::ptr::null_mut(),
                38.0,
                65,
                1,
            );
            let hot_out = *Box::from_raw(hot_jstr as *mut String);
            assert!(hot_out.contains("\"allow_compute\":false"));
            assert!(hot_out.contains("\"enable_black_oled_activity\":false"));

            // Cool back to 33.5°C -> resume compute & run one local Forge step!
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
            assert!(step_out.contains("\"forge_link_state\":\"ERR\""));

            let ckpt_jstr = Java_io_aethermesh_optimizer_NativeBridge_nativeCheckpointAndShutdown(
                &mut env_ptr,
                core::ptr::null_mut(),
            );
            let ckpt_out = *Box::from_raw(ckpt_jstr as *mut String);
            assert!(ckpt_out.contains("\"checkpointed\":true"));
        }

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
