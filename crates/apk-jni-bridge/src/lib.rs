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
use std::ffi::{c_char, c_void, CStr};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

/// Standard JNI 1.2 C-ABI types (`jobject`, `jclass`, `jstring`, `jthrowable`, `jboolean`, `jchar`, `jint`, `jsize`, `jfloat`).
pub type JObject = *mut c_void;
pub type JClass = *mut c_void;
pub type JString = *mut c_void;
pub type JThrowable = *mut c_void;
pub type JBoolean = u8;
pub type JChar = u16;
pub type JInt = i32;
pub type JSize = i32;
pub type JFloat = f32;
pub type JNIEnv = *const JNINativeInterface;

/// Standard JNI 1.6 `JNINativeInterface` 233-slot vtable layout (frozen across Android API 23..36 & OpenJDK).
#[repr(C)]
pub struct JNINativeInterface {
    pub reserved_0_to_14: [*const c_void; 15],
    pub exception_occurred: Option<unsafe extern "system" fn(*mut JNIEnv) -> JThrowable>,
    pub exception_describe: Option<unsafe extern "system" fn(*mut JNIEnv)>,
    pub exception_clear: Option<unsafe extern "system" fn(*mut JNIEnv)>,
    pub reserved_18_to_162: [*const c_void; 145],
    pub new_string:
        Option<unsafe extern "system" fn(*mut JNIEnv, *const JChar, JSize) -> JString>,
    pub get_string_length: Option<unsafe extern "system" fn(*mut JNIEnv, JString) -> JSize>,
    pub get_string_chars:
        Option<unsafe extern "system" fn(*mut JNIEnv, JString, *mut JBoolean) -> *const JChar>,
    pub release_string_chars:
        Option<unsafe extern "system" fn(*mut JNIEnv, JString, *const JChar)>,
    pub new_string_utf: Option<unsafe extern "system" fn(*mut JNIEnv, *const c_char) -> JString>,
    pub get_string_utf_length: Option<unsafe extern "system" fn(*mut JNIEnv, JString) -> JInt>,
    pub get_string_utf_chars:
        Option<unsafe extern "system" fn(*mut JNIEnv, JString, *mut JBoolean) -> *const c_char>,
    pub release_string_utf_chars:
        Option<unsafe extern "system" fn(*mut JNIEnv, JString, *const c_char)>,
    pub reserved_171_to_227: [*const c_void; 57],
    pub exception_check: Option<unsafe extern "system" fn(*mut JNIEnv) -> JBoolean>,
    pub reserved_229_to_232: [*const c_void; 4],
}

const PTR_BYTES: usize = core::mem::size_of::<*const c_void>();
const _: () = assert!(core::mem::offset_of!(JNINativeInterface, exception_occurred) == 15 * PTR_BYTES);
const _: () = assert!(core::mem::offset_of!(JNINativeInterface, exception_clear) == 17 * PTR_BYTES);
const _: () = assert!(core::mem::offset_of!(JNINativeInterface, new_string) == 163 * PTR_BYTES);
const _: () = assert!(core::mem::offset_of!(JNINativeInterface, get_string_length) == 164 * PTR_BYTES);
const _: () = assert!(core::mem::offset_of!(JNINativeInterface, get_string_chars) == 165 * PTR_BYTES);
const _: () = assert!(core::mem::offset_of!(JNINativeInterface, release_string_chars) == 166 * PTR_BYTES);
const _: () = assert!(core::mem::offset_of!(JNINativeInterface, new_string_utf) == 167 * PTR_BYTES);
const _: () = assert!(core::mem::offset_of!(JNINativeInterface, get_string_utf_chars) == 169 * PTR_BYTES);
const _: () = assert!(core::mem::offset_of!(JNINativeInterface, exception_check) == 228 * PTR_BYTES);
const _: () = assert!(core::mem::size_of::<JNINativeInterface>() == 233 * PTR_BYTES);

struct NativeEngineState {
    session_epoch: u64,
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

/// Reusable 2-node `127.0.0.1` loopback Canary sandbox & synthetic Q4_0 flash-window scorer.
/// Held exclusively under `STEP_WORKER_STATE` so `ENGINE_STATE` is never locked during network,
/// flash I/O, or worker thread execution, and threads are reused cleanly across 5.4s cycles.
struct CachedLoopbackSynthRing {
    session_epoch: u64,
    node_id: String,
    soc_identifier: String,
    vault_path: PathBuf,
    ring: CollaborativeLanRing,
    edge_node: VirtualPhoneNode,
    anchor_node: VirtualPhoneNode,
}

impl CachedLoopbackSynthRing {
    fn spawn_new(
        session_epoch: u64,
        node_id: &str,
        soc_identifier: &str,
        vault_path: &Path,
    ) -> Result<Self, String> {
        let mut edge_node = VirtualPhoneNode::spawn(
            format!("{node_id}-canary"),
            1024,
            240,
            32,
            "CanarySandbox",
            vault_path,
            12,
            64,
            QWEN25_VOCAB_SIZE,
            RING_BENCHMARK_SEED,
        )
        .map_err(|_| "failed to spawn canary worker".to_string())?;

        let anchor_node = match VirtualPhoneNode::spawn(
            node_id.to_string(),
            4096,
            2048,
            64,
            soc_identifier.to_string(),
            vault_path,
            12,
            64,
            QWEN25_VOCAB_SIZE,
            RING_BENCHMARK_SEED,
        ) {
            Ok(node) => node,
            Err(_) => {
                edge_node.shutdown();
                return Err("failed to spawn anchor worker".to_string());
            }
        };

        let peers = vec![edge_node.beacon.clone(), anchor_node.beacon.clone()];
        let ring = CollaborativeLanRing::connect(
            &peers,
            vault_path,
            12,
            64,
            QWEN25_VOCAB_SIZE,
            RING_BENCHMARK_SEED,
        )?;

        Ok(Self {
            session_epoch,
            node_id: node_id.to_string(),
            soc_identifier: soc_identifier.to_string(),
            vault_path: vault_path.to_path_buf(),
            ring,
            edge_node,
            anchor_node,
        })
    }

    fn matches(&self, session_epoch: u64, node_id: &str, soc_identifier: &str, vault_path: &Path) -> bool {
        self.session_epoch == session_epoch
            && self.node_id == node_id
            && self.soc_identifier == soc_identifier
            && self.vault_path == vault_path
    }

    fn shutdown_now(&mut self) {
        self.edge_node.shutdown();
        self.anchor_node.shutdown();
    }
}

static NEXT_SESSION_EPOCH: AtomicU64 = AtomicU64::new(1);
static ENGINE_STATE: OnceLock<Mutex<Option<NativeEngineState>>> = OnceLock::new();
static STEP_WORKER_STATE: OnceLock<Mutex<Option<CachedLoopbackSynthRing>>> = OnceLock::new();

fn state_lock() -> &'static Mutex<Option<NativeEngineState>> {
    ENGINE_STATE.get_or_init(|| Mutex::new(None))
}

fn step_worker_lock() -> &'static Mutex<Option<CachedLoopbackSynthRing>> {
    STEP_WORKER_STATE.get_or_init(|| Mutex::new(None))
}

/// Acquires `ENGINE_STATE`, recovering transparently if a prior caught panic poisoned the mutex.
/// Must ONLY be held across fast (`< 5 us`) in-memory state reads/writes, never I/O!
fn lock_engine_state() -> MutexGuard<'static, Option<NativeEngineState>> {
    match state_lock().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Acquires `STEP_WORKER_STATE`, recovering transparently from mutex poisoning.
fn lock_step_worker() -> MutexGuard<'static, Option<CachedLoopbackSynthRing>> {
    match step_worker_lock().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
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

/// Encodes a Rust UTF-8 `&str` into a NUL-terminated JNI Modified UTF-8 (`MUTF-8`) byte buffer:
/// - `U+0000` -> `0xC0 0x80` (never embeds interior NULs),
/// - `U+0001..=U+007F` -> 1-byte ASCII,
/// - `U+0080..=U+07FF` -> 2-byte sequence (e.g. `Ŧ` U+0166 -> `0xC5 0xA6`),
/// - `U+0800..=U+FFFF` -> 3-byte BMP sequence,
/// - `U+10000..=U+10FFFF` -> two 3-byte CESU-8 UTF-16 surrogate triples (never 4-byte `0xF0..`!).
pub fn encode_modified_utf8_cstr(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() + 4);
    let mut utf16_pair = [0u16; 2];
    for ch in text.chars() {
        let cp = ch as u32;
        if cp == 0 {
            out.push(0xC0);
            out.push(0x80);
        } else if cp <= 0x007F {
            out.push(cp as u8);
        } else if cp <= 0x07FF {
            out.push((0xC0 | (cp >> 6)) as u8);
            out.push((0x80 | (cp & 0x3F)) as u8);
        } else if cp <= 0xFFFF {
            out.push((0xE0 | (cp >> 12)) as u8);
            out.push((0x80 | ((cp >> 6) & 0x3F)) as u8);
            out.push((0x80 | (cp & 0x3F)) as u8);
        } else {
            let encoded = ch.encode_utf16(&mut utf16_pair);
            for &unit in encoded.iter() {
                let u = unit as u32;
                out.push((0xE0 | (u >> 12)) as u8);
                out.push((0x80 | ((u >> 6) & 0x3F)) as u8);
                out.push((0x80 | (u & 0x3F)) as u8);
            }
        }
    }
    out.push(0);
    out
}

/// Decodes JNI Modified UTF-8 (`MUTF-8`) bytes (including `0xC0 0x80` NUL and 6-byte CESU-8
/// surrogate pairs for supplementary characters) back into a valid Rust `String`.
pub fn decode_modified_utf8(bytes: &[u8]) -> String {
    let mut utf16_units: Vec<u16> = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let b0 = bytes[i];
        if b0 < 0x80 {
            utf16_units.push(b0 as u16);
            i += 1;
        } else if (b0 & 0xE0) == 0xC0 && i + 1 < bytes.len() {
            let b1 = bytes[i + 1];
            if b0 == 0xC0 && b1 == 0x80 {
                utf16_units.push(0);
                i += 2;
            } else if (b1 & 0xC0) == 0x80 {
                let val = (((b0 & 0x1F) as u16) << 6) | ((b1 & 0x3F) as u16);
                utf16_units.push(val);
                i += 2;
            } else {
                utf16_units.push(char::REPLACEMENT_CHARACTER as u16);
                i += 1;
            }
        } else if (b0 & 0xF0) == 0xE0 && i + 2 < bytes.len() {
            let b1 = bytes[i + 1];
            let b2 = bytes[i + 2];
            if (b1 & 0xC0) == 0x80 && (b2 & 0xC0) == 0x80 {
                let val = (((b0 & 0x0F) as u16) << 12)
                    | (((b1 & 0x3F) as u16) << 6)
                    | ((b2 & 0x3F) as u16);
                utf16_units.push(val);
                i += 3;
            } else {
                utf16_units.push(char::REPLACEMENT_CHARACTER as u16);
                i += 1;
            }
        } else if (b0 & 0xF8) == 0xF0 && i + 3 < bytes.len() {
            // Also tolerate standard 4-byte UTF-8 in case a non-JVM mock test passes raw UTF-8.
            if let Ok(s) = core::str::from_utf8(&bytes[i..i + 4]) {
                for u in s.encode_utf16() {
                    utf16_units.push(u);
                }
                i += 4;
            } else {
                utf16_units.push(char::REPLACEMENT_CHARACTER as u16);
                i += 1;
            }
        } else {
            utf16_units.push(char::REPLACEMENT_CHARACTER as u16);
            i += 1;
        }
    }
    String::from_utf16_lossy(&utf16_units)
}

/// Checks whether a JVM exception is pending on `env`, clearing it if present and returning `true`.
unsafe fn check_and_clear_jni_exception(env: *mut JNIEnv) -> bool {
    if env.is_null() || (*env).is_null() {
        return false;
    }
    let iface = &*(*env);
    let pending = if let Some(chk_fn) = iface.exception_check {
        chk_fn(env) != 0
    } else if let Some(occ_fn) = iface.exception_occurred {
        !occ_fn(env).is_null()
    } else {
        false
    };
    if pending {
        if let Some(clr_fn) = iface.exception_clear {
            clr_fn(env);
        }
    }
    pending
}

/// Safely reads a `jstring` into a Rust `String` using UTF-16 (`GetStringLength` + `GetStringChars`)
/// when available (preserving supplementary codepoints & embedded NULs without MUTF-8 quirks),
/// falling back to Modified-UTF-8 (`GetStringUTFChars`) and clearing any pending JVM exception.
unsafe fn jstring_to_rust(env: *mut JNIEnv, jstr: JString) -> Option<String> {
    if env.is_null() || (*env).is_null() || jstr.is_null() {
        return None;
    }
    if check_and_clear_jni_exception(env) {
        return None;
    }
    let iface = &*(*env);

    // Primary JVM/ART path: UTF-16 (`GetStringLength` + `GetStringChars` + `ReleaseStringChars`).
    if let (Some(len_fn), Some(get_chars_fn), Some(rel_chars_fn)) = (
        iface.get_string_length,
        iface.get_string_chars,
        iface.release_string_chars,
    ) {
        let utf16_len = len_fn(env, jstr);
        if check_and_clear_jni_exception(env) || utf16_len < 0 {
            return None;
        }
        if utf16_len == 0 {
            return Some(String::new());
        }
        let mut is_copy: JBoolean = 0;
        let chars_ptr = get_chars_fn(env, jstr, &mut is_copy);
        if chars_ptr.is_null() || check_and_clear_jni_exception(env) {
            if !chars_ptr.is_null() {
                rel_chars_fn(env, jstr, chars_ptr);
                let _ = check_and_clear_jni_exception(env);
            }
            return None;
        }
        let slice = core::slice::from_raw_parts(chars_ptr, utf16_len as usize);
        let decoded = String::from_utf16_lossy(slice);
        rel_chars_fn(env, jstr, chars_ptr);
        let _ = check_and_clear_jni_exception(env);
        return Some(decoded);
    }

    // Fallback path: Modified UTF-8 (`GetStringUTFChars` + `ReleaseStringUTFChars`).
    let get_fn = iface.get_string_utf_chars?;
    let rel_fn = iface.release_string_utf_chars?;
    let mut is_copy: JBoolean = 0;
    let ptr = get_fn(env, jstr, &mut is_copy);
    if ptr.is_null() || check_and_clear_jni_exception(env) {
        if !ptr.is_null() {
            rel_fn(env, jstr, ptr);
            let _ = check_and_clear_jni_exception(env);
        }
        return None;
    }
    let raw_bytes = CStr::from_ptr(ptr).to_bytes();
    let owned = decode_modified_utf8(raw_bytes);
    rel_fn(env, jstr, ptr);
    let _ = check_and_clear_jni_exception(env);
    Some(owned)
}

/// Allocates a new JVM `jstring` from a Rust `&str`:
/// 1. Clears any pending JVM exception first so `NewString` / `NewStringUTF` is never invoked
///    with a pending exception (preventing Android ART CheckJNI aborts / JNI UB),
/// 2. Uses UTF-16 `NewString` when populated in the vtable,
/// 3. Falls back to strict Modified-UTF-8 `NewStringUTF` (`encode_modified_utf8_cstr`) so 4-byte
///    UTF-8 supplementary codepoints are never passed raw to `NewStringUTF`.
unsafe fn rust_to_jstring(env: *mut JNIEnv, text: &str) -> JString {
    if env.is_null() || (*env).is_null() {
        return core::ptr::null_mut();
    }
    let _ = check_and_clear_jni_exception(env);
    let iface = &*(*env);

    if let Some(new_str_fn) = iface.new_string {
        let utf16: Vec<JChar> = text.encode_utf16().collect();
        if let Ok(len_i32) = JSize::try_from(utf16.len()) {
            let ptr = if utf16.is_empty() {
                (&0u16) as *const JChar
            } else {
                utf16.as_ptr()
            };
            return new_str_fn(env, ptr, len_i32);
        }
    }

    if let Some(new_utf_fn) = iface.new_string_utf {
        let mutf8 = encode_modified_utf8_cstr(text);
        return new_utf_fn(env, mutf8.as_ptr() as *const c_char);
    }

    core::ptr::null_mut()
}

/// Wraps the ENTIRE JNI export lifecycle—including input `jstring_to_rust`, pending exception
/// clearing, Rust business logic, AND output `rust_to_jstring`—inside `catch_unwind` so no Rust
/// panic can ever unwind across an `extern "system"` FFI boundary.
unsafe fn jni_guarded_call<F>(
    env: *mut JNIEnv,
    fallback_json: &'static str,
    f: F,
) -> JString
where
    F: FnOnce(*mut JNIEnv) -> String,
{
    match catch_unwind(AssertUnwindSafe(|| {
        let json = match catch_unwind(AssertUnwindSafe(|| f(env))) {
            Ok(payload) => payload,
            Err(_) => {
                let _ = check_and_clear_jni_exception(env);
                fallback_json.to_string()
            }
        };
        let _ = check_and_clear_jni_exception(env);
        rust_to_jstring(env, &json)
    })) {
        Ok(jstr) => jstr,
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
/// Performs network I/O completely outside `ENGINE_STATE` and never echoes plaintext `worker_token`.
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
    let client = ForgeHttpClient::new(server_url).with_worker_token(Some(tok.clone()));
    match client.fetch_worker_status() {
        Ok(st) => {
            {
                let mut guard = lock_engine_state();
                if let Some(engine) = guard.as_mut() {
                    if engine.worker_token.as_deref() == Some(tok.as_str()) {
                        engine.account_handle = Some(st.account_handle.clone());
                        engine.device_id = Some(st.device_id.clone());
                        engine.account_balance_micro = st.account_balance_micro;
                        engine.device_earned_micro = st.device_earned_micro;
                        engine.verified_batches = st.verified_batches;
                    }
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
/// in microseconds without blocking on in-flight network/ring operations.
pub fn set_worker_token_json(
    worker_token: &str,
    account_handle: &str,
    device_id: &str,
) -> String {
    let clean_tok = normalize_opt_token(Some(worker_token.to_string()));
    let masked = clean_tok.as_deref().map(mask_worker_token);
    let linked = clean_tok.is_some();

    {
        let mut guard_lock = lock_engine_state();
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
        "engine_mode": "local_synthetic_fwht_loopback",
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
    let epoch = NEXT_SESSION_EPOCH.fetch_add(1, Ordering::SeqCst);

    let old_client = {
        let mut slot = lock_engine_state();
        let prev = slot.take().map(|old| old.forge_client);
        *slot = Some(NativeEngineState {
            session_epoch: epoch,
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
        prev
    };
    if let Some(prev_client) = old_client {
        prev_client.close_pooled_connection();
    }

    resp.to_string()
}

/// Live hot-reload of `server_url` and `display_is_oled` while the Foreground Service is running.
/// Executes strictly in memory (`< 5 us`) without waiting on active network/disk/ring operations.
pub fn update_runtime_config_json(server_url: &str, display_is_oled: bool) -> String {
    let mut old_client: Option<ForgeHttpClient> = None;
    let resp_json = {
        let mut guard_lock = lock_engine_state();
        let Some(engine) = guard_lock.as_mut() else {
            return serde_json::json!({"ok": false, "error": "engine not initialized"}).to_string();
        };

        if !server_url.trim().is_empty() {
            let next_url = normalize_forge_base_url(server_url);
            if next_url != engine.server_url {
                engine.server_url = next_url.clone();
                let next_client =
                    ForgeHttpClient::new(next_url).with_worker_token(engine.worker_token.clone());
                old_client = Some(core::mem::replace(&mut engine.forge_client, next_client));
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
    };

    if let Some(prev) = old_client {
        prev.close_pooled_connection();
    }
    resp_json
}

/// Pure-Rust core backing `nativeEvaluateHardwareTick`.
/// Evaluates thermal hysteresis in memory and dispatches any LAN smart-plug webhook outside `ENGINE_STATE`.
pub fn evaluate_hardware_tick_json(
    battery_temp_c: f32,
    battery_pct: i32,
    active_compute_batch: bool,
) -> String {
    let pct_u8 = battery_pct.clamp(0, 100) as u8;
    let (decision, effective_cap_mb, node_id, webhook_url) = {
        let mut guard_lock = lock_engine_state();
        let Some(engine) = guard_lock.as_mut() else {
            return serde_json::json!({"ok": false, "error": "engine not initialized"}).to_string();
        };
        let dec = engine
            .guard
            .evaluate_tick(battery_temp_c, pct_u8, active_compute_batch);
        (
            dec,
            engine.guard.ram_budget.effective_resident_cap_mb,
            engine.guard.node_id.clone(),
            engine.guard.smart_plug_webhook_url.clone(),
        )
    };

    if let (Some(action), Some(url)) = (decision.plug_webhook_action, webhook_url.as_deref()) {
        let _ = dispatch_smart_plug_webhook(url, &node_id, action, pct_u8, battery_temp_c);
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
        "effective_resident_cap_mb": effective_cap_mb,
    })
    .to_string()
}

/// Pure-Rust core backing `nativeRunForgeOptimizationStep`.
///
/// Concurrency guarantee (`[F-04]`):
/// Snapshots engine config in `< 5 us`, releases `ENGINE_STATE`, runs all HTTPS calls, flash-vault
/// I/O, and loopback Canary verification completely unlocked, and commits counters in `< 5 us`.
pub fn run_forge_optimization_step_json() -> String {
    let mut worker_slot = lock_step_worker();

    // 1. Snapshot fast in-memory configuration & thermal gate under brief `ENGINE_STATE` lock.
    let (session_epoch, mut client, mut synth, node_id, soc_identifier, vault_dir, next_eval_idx) = {
        let guard_lock = lock_engine_state();
        let Some(engine) = guard_lock.as_ref() else {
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

        (
            engine.session_epoch,
            engine.forge_client.clone(),
            engine.synthesizer.clone(),
            engine.guard.node_id.clone(),
            engine.guard.soc_identifier.clone(),
            engine.vault_dir.clone(),
            engine.proposals_evaluated + 1,
        )
    };

    // 2. Network Call #1 (`GET /api/apk-forge/job`) completely outside `ENGINE_STATE`.
    let (
        target_cell,
        incumbent_tps,
        forge_online,
        forge_error,
        has_pouc_challenge,
        job_id_opt,
        incumbent_program_opt,
        job_telemetry_opt,
    ) = match client.fetch_job() {
        Ok(job) => {
            let eff_telem = job.effective_telemetry();
            synth.observe_incumbent_elite(&job.current_elite);
            synth.observe_job_telemetry(job.weakest_cell, Some(job.telemetry));
            synth.ingest_failed_hypotheses(&job.recent_failed_hypotheses);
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

    // Abort early if the engine was shut down or re-initialized while `fetch_job` was in flight.
    {
        let guard_lock = lock_engine_state();
        match guard_lock.as_ref() {
            Some(engine) if engine.session_epoch == session_epoch => {
                // Pick up any live worker_token update that occurred during `fetch_job`.
                client.set_worker_token(engine.worker_token.clone());
            }
            _ => {
                if let Some(mut stale) = worker_slot.take() {
                    stale.shutdown_now();
                }
                return serde_json::json!({
                    "ok": false,
                    "error": "engine shut down during optimization step"
                })
                .to_string();
            }
        }
    }

    // 3. Flash vault setup & reusable 2-node `127.0.0.1` loopback Canary/scorer ring (unlocked!).
    let _ = std::fs::create_dir_all(&vault_dir);
    let legacy_vault_path = vault_dir.join("qwen25_apk_jni_vault.gguf");
    if legacy_vault_path.exists() {
        let _ = std::fs::remove_file(&legacy_vault_path);
    }
    let vault_path = vault_dir.join("synthetic_q4_flash_vault.bin");

    let needs_respawn = match worker_slot.as_ref() {
        Some(cached) => !cached.matches(session_epoch, &node_id, &soc_identifier, &vault_path),
        None => true,
    };
    if needs_respawn {
        if let Some(mut prev_ring) = worker_slot.take() {
            prev_ring.shutdown_now();
        }
        match CachedLoopbackSynthRing::spawn_new(
            session_epoch,
            &node_id,
            &soc_identifier,
            &vault_path,
        ) {
            Ok(fresh_ring) => {
                *worker_slot = Some(fresh_ring);
            }
            Err(e) => {
                return serde_json::json!({"ok": false, "error": e}).to_string();
            }
        }
    }

    let synth_res = {
        let cached = worker_slot.as_ref().expect("cached loopback ring initialized");
        synth.propose_next_with_ring(&cached.ring, target_cell)
    };
    let bundle = match synth_res {
        Ok(b) => b,
        Err(e) => {
            if let Some(mut broken) = worker_slot.take() {
                broken.shutdown_now();
            }
            return serde_json::json!({"ok": false, "error": e}).to_string();
        }
    };

    // Re-check shutdown / live auth changes before submitting over the network.
    {
        let guard_lock = lock_engine_state();
        match guard_lock.as_ref() {
            Some(engine) if engine.session_epoch == session_epoch => {
                client.set_worker_token(engine.worker_token.clone());
            }
            _ => {
                if let Some(mut stale) = worker_slot.take() {
                    stale.shutdown_now();
                }
                return serde_json::json!({
                    "ok": false,
                    "error": "engine shut down during optimization step"
                })
                .to_string();
            }
        }
    }

    let active_url = client.base_url().to_string();
    let masked_tok = client.masked_worker_token();
    let is_linked = client.has_worker_token();

    // 4. Network Call #2 (`POST /api/apk-forge/submit`) & #3 (`GET /api/miner/worker/status`) unlocked!
    let mut promoted_on_server = false;
    let mut submit_err: Option<String> = None;
    let mut submit_outcome = None;

    if forge_online && bundle.canary_verdict.passed {
        let effective_eval = match job_telemetry_opt.as_ref() {
            Some(job_telem) => {
                evaluate_local_anchor_guard(&bundle.program, bundle.target_cell, job_telem)
                    .ok()
                    .or_else(|| bundle.local_eval.clone())
            }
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
            if distinct_from_incumbent && (beats_incumbent || is_linked || has_pouc_challenge) {
                match client.submit_winning_policy(bundle.target_cell, &bundle.program) {
                    Ok(sub) => {
                        if sub.promoted {
                            promoted_on_server = true;
                        }
                        submit_outcome = Some(sub);
                    }
                    Err(e) => {
                        submit_err = Some(e);
                    }
                }
            }
        }
    }

    let periodic_status = if is_linked && forge_online && (next_eval_idx % 6 == 1) {
        client.fetch_worker_status().ok()
    } else {
        None
    };

    let vault_bytes = std::fs::metadata(&vault_path).map(|m| m.len()).unwrap_or(0);
    let vault_decimal_mb = (vault_bytes as f64) / 1_000_000.0;

    // 5. Commit updated synthesizer & counters under brief (`< 5 us`) `ENGINE_STATE` lock.
    let mut guard_lock = lock_engine_state();
    let Some(engine) = guard_lock.as_mut() else {
        if let Some(mut stale) = worker_slot.take() {
            stale.shutdown_now();
        }
        return serde_json::json!({
            "ok": false,
            "error": "engine shut down during optimization step"
        })
        .to_string();
    };
    if engine.session_epoch != session_epoch {
        if let Some(mut stale) = worker_slot.take() {
            stale.shutdown_now();
        }
        return serde_json::json!({
            "ok": false,
            "error": "engine session restarted during optimization step"
        })
        .to_string();
    }

    engine.synthesizer = synth;
    engine.forge_client.sync_session_from(&client);
    engine.proposals_evaluated += 1;
    engine.last_reward_minted_micro = 0;

    if promoted_on_server {
        engine.promotions_submitted += 1;
    }
    let auth_still_linked = engine.worker_token.is_some();
    if let Some(sub) = submit_outcome {
        if auth_still_linked {
            if let Some(minted) = sub.reward_minted_micro {
                engine.last_reward_minted_micro = minted;
                engine.device_earned_micro = engine.device_earned_micro.saturating_add(minted);
                engine.verified_batches = engine.verified_batches.saturating_add(1);
            }
            if let Some(dev_tot) = sub.device_earned_micro {
                engine.device_earned_micro = dev_tot;
            }
            if let Some(bal) = sub.account_balance_micro {
                engine.account_balance_micro = bal;
            }
        }
    }
    if auth_still_linked {
        if let Some(st) = periodic_status {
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

    let final_linked = engine.worker_token.is_some();
    let final_masked_tok = engine
        .worker_token
        .as_deref()
        .map(mask_worker_token)
        .or(if final_linked { masked_tok } else { None });
    let link_state = if forge_online && submit_err.is_none() {
        "ONLINE"
    } else {
        "ERR"
    };

    serde_json::json!({
        "ok": true,
        "event": "forge_step",
        "engine_mode": "local_synthetic_fwht_loopback",
        "server_url": active_url,
        "forge_online": forge_online && submit_err.is_none(),
        "forge_link_state": link_state,
        "forge_error": submit_err.or(forge_error),
        "job_id": job_id_opt,
        "miner_linked": final_linked,
        "worker_token_masked": final_masked_tok,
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

/// Pure-Rust core backing `nativeCheckpointAndShutdown` (invoked on pause or Android 15/16 `onTimeout()`).
/// Atomically extracts `ENGINE_STATE` in `< 5 us` and performs socket close & checkpoint disk write unlocked.
pub fn checkpoint_and_shutdown_json() -> String {
    NEXT_SESSION_EPOCH.fetch_add(1, Ordering::SeqCst);
    let taken_engine = {
        let mut guard_lock = lock_engine_state();
        guard_lock.take()
    };

    // Non-blocking opportunistic teardown of cached loopback worker ring if idle; if a step is
    // currently in flight, it will observe the bumped `session_epoch` and tear down upon return.
    let idle_ring = match step_worker_lock().try_lock() {
        Ok(mut slot) => slot.take(),
        Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner().take(),
        Err(std::sync::TryLockError::WouldBlock) => None,
    };
    if let Some(mut ring) = idle_ring {
        ring.shutdown_now();
    }

    if let Some(mut engine) = taken_engine {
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
    jni_guarded_call(
        env,
        "{\"ok\":false,\"error\":\"JNI panic caught\"}",
        |e| {
            let input = jstring_to_rust(e, config_json).unwrap_or_else(|| "{}".to_string());
            init_ring_node_json(&input)
        },
    )
}

#[no_mangle]
pub unsafe extern "system" fn Java_io_aethermesh_optimizer_NativeBridge_nativeUpdateRuntimeConfig(
    env: *mut JNIEnv,
    _class: JClass,
    server_url: JString,
    display_is_oled: JBoolean,
) -> JString {
    jni_guarded_call(
        env,
        "{\"ok\":false,\"error\":\"JNI panic caught\"}",
        |e| {
            let url = jstring_to_rust(e, server_url).unwrap_or_default();
            update_runtime_config_json(&url, display_is_oled != 0)
        },
    )
}

#[no_mangle]
pub unsafe extern "system" fn Java_io_aethermesh_optimizer_NativeBridge_nativeClaimPairingCode(
    env: *mut JNIEnv,
    _class: JClass,
    server_url: JString,
    pairing_code: JString,
    device_name: JString,
) -> JString {
    jni_guarded_call(
        env,
        "{\"ok\":false,\"error\":\"JNI panic caught\"}",
        |e| {
            let url = jstring_to_rust(e, server_url).unwrap_or_default();
            let code = jstring_to_rust(e, pairing_code).unwrap_or_default();
            let dev = jstring_to_rust(e, device_name).unwrap_or_else(|| "AndroidNode".to_string());
            claim_pairing_code_json(&url, &code, &dev)
        },
    )
}

#[no_mangle]
pub unsafe extern "system" fn Java_io_aethermesh_optimizer_NativeBridge_nativeFetchWorkerStatus(
    env: *mut JNIEnv,
    _class: JClass,
    server_url: JString,
    worker_token: JString,
) -> JString {
    jni_guarded_call(
        env,
        "{\"ok\":false,\"error\":\"JNI panic caught\"}",
        |e| {
            let url = jstring_to_rust(e, server_url).unwrap_or_default();
            let tok = jstring_to_rust(e, worker_token).unwrap_or_default();
            fetch_worker_status_json(&url, &tok)
        },
    )
}

#[no_mangle]
pub unsafe extern "system" fn Java_io_aethermesh_optimizer_NativeBridge_nativeSetWorkerToken(
    env: *mut JNIEnv,
    _class: JClass,
    worker_token: JString,
    account_handle: JString,
    device_id: JString,
) -> JString {
    jni_guarded_call(
        env,
        "{\"ok\":false,\"error\":\"JNI panic caught\"}",
        |e| {
            let tok = jstring_to_rust(e, worker_token).unwrap_or_default();
            let handle = jstring_to_rust(e, account_handle).unwrap_or_default();
            let dev = jstring_to_rust(e, device_id).unwrap_or_default();
            set_worker_token_json(&tok, &handle, &dev)
        },
    )
}

#[no_mangle]
pub unsafe extern "system" fn Java_io_aethermesh_optimizer_NativeBridge_nativeEvaluateHardwareTick(
    env: *mut JNIEnv,
    _class: JClass,
    battery_temp_c: JFloat,
    battery_pct: JInt,
    active_compute_batch: JBoolean,
) -> JString {
    jni_guarded_call(
        env,
        "{\"ok\":false,\"error\":\"JNI panic caught\"}",
        |_e| evaluate_hardware_tick_json(battery_temp_c, battery_pct, active_compute_batch != 0),
    )
}

#[no_mangle]
pub unsafe extern "system" fn Java_io_aethermesh_optimizer_NativeBridge_nativeRunForgeOptimizationStep(
    env: *mut JNIEnv,
    _class: JClass,
) -> JString {
    jni_guarded_call(
        env,
        "{\"ok\":false,\"error\":\"JNI panic caught\"}",
        |_e| run_forge_optimization_step_json(),
    )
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
    jni_guarded_call(
        env,
        "{\"ok\":false,\"update_available\":false,\"error\":\"JNI panic caught\"}",
        |e| {
            let json_str = jstring_to_rust(e, raw_json).unwrap_or_default();
            parse_update_manifest_json(&json_str, current_version_code)
        },
    )
}

#[no_mangle]
pub unsafe extern "system" fn Java_io_aethermesh_optimizer_NativeBridge_nativeCheckpointAndShutdown(
    env: *mut JNIEnv,
    _class: JClass,
) -> JString {
    jni_guarded_call(
        env,
        "{\"ok\":false,\"error\":\"JNI panic caught\"}",
        |_e| checkpoint_and_shutdown_json(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};

    static TEST_SERIAL_LOCK: Mutex<()> = Mutex::new(());
    static MOCK_PENDING_EXC: AtomicBool = AtomicBool::new(false);
    static MOCK_FORCE_GET_FAIL: AtomicBool = AtomicBool::new(false);
    static MOCK_CLEAR_CALLS: AtomicU64 = AtomicU64::new(0);

    fn lock_jni_test() -> MutexGuard<'static, ()> {
        match TEST_SERIAL_LOCK.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        }
    }

    unsafe extern "system" fn mock_exception_check(_env: *mut JNIEnv) -> JBoolean {
        u8::from(MOCK_PENDING_EXC.load(Ordering::SeqCst))
    }

    unsafe extern "system" fn mock_exception_clear(_env: *mut JNIEnv) {
        MOCK_PENDING_EXC.store(false, Ordering::SeqCst);
        MOCK_CLEAR_CALLS.fetch_add(1, Ordering::SeqCst);
    }

    unsafe extern "system" fn mock_new_string(
        _env: *mut JNIEnv,
        chars: *const JChar,
        len: JSize,
    ) -> JString {
        assert!(
            !MOCK_PENDING_EXC.load(Ordering::SeqCst),
            "NewString MUST NOT be invoked while a JNI exception is pending!"
        );
        let slice = if len <= 0 || chars.is_null() {
            &[]
        } else {
            core::slice::from_raw_parts(chars, len as usize)
        };
        let s = String::from_utf16_lossy(slice);
        Box::into_raw(Box::new(s)) as JString
    }

    unsafe extern "system" fn mock_get_string_length(
        _env: *mut JNIEnv,
        jstr: JString,
    ) -> JSize {
        assert!(
            !MOCK_PENDING_EXC.load(Ordering::SeqCst),
            "GetStringLength MUST NOT be invoked while a JNI exception is pending!"
        );
        let s = &*(jstr as *const String);
        s.encode_utf16().count() as JSize
    }

    unsafe extern "system" fn mock_get_string_chars(
        _env: *mut JNIEnv,
        jstr: JString,
        is_copy: *mut JBoolean,
    ) -> *const JChar {
        assert!(
            !MOCK_PENDING_EXC.load(Ordering::SeqCst),
            "GetStringChars MUST NOT be invoked while a JNI exception is pending!"
        );
        if MOCK_FORCE_GET_FAIL.load(Ordering::SeqCst) {
            MOCK_PENDING_EXC.store(true, Ordering::SeqCst);
            return core::ptr::null();
        }
        if !is_copy.is_null() {
            *is_copy = 1;
        }
        let s = &*(jstr as *const String);
        let vec_u16: Vec<u16> = s.encode_utf16().collect();
        let boxed: Box<[u16]> = vec_u16.into_boxed_slice();
        let len = boxed.len();
        let raw_slice = Box::into_raw(boxed) as *mut u16;
        let _ = len;
        raw_slice as *const JChar
    }

    unsafe extern "system" fn mock_release_string_chars(
        _env: *mut JNIEnv,
        jstr: JString,
        chars: *const JChar,
    ) {
        if !chars.is_null() && !jstr.is_null() {
            let s = &*(jstr as *const String);
            let len = s.encode_utf16().count();
            let slice_ptr = core::ptr::slice_from_raw_parts_mut(chars as *mut u16, len);
            let _ = Box::from_raw(slice_ptr);
        }
    }

    unsafe extern "system" fn mock_new_string_utf(
        _env: *mut JNIEnv,
        chars: *const c_char,
    ) -> JString {
        assert!(
            !MOCK_PENDING_EXC.load(Ordering::SeqCst),
            "NewStringUTF MUST NOT be invoked while a JNI exception is pending!"
        );
        let raw = CStr::from_ptr(chars).to_bytes();
        // Enforce strict Android ART CheckJNI rule: reject any raw 4-byte UTF-8 (0xF0..=0xFF)!
        assert!(
            !raw.iter().any(|&b| b >= 0xF0),
            "CheckJNI violation: NewStringUTF received raw 4-byte UTF-8 instead of Modified UTF-8!"
        );
        let s = decode_modified_utf8(raw);
        Box::into_raw(Box::new(s)) as JString
    }

    unsafe extern "system" fn mock_get_string_utf_chars(
        _env: *mut JNIEnv,
        jstr: JString,
        is_copy: *mut JBoolean,
    ) -> *const c_char {
        assert!(
            !MOCK_PENDING_EXC.load(Ordering::SeqCst),
            "GetStringUTFChars MUST NOT be invoked while a JNI exception is pending!"
        );
        if MOCK_FORCE_GET_FAIL.load(Ordering::SeqCst) {
            MOCK_PENDING_EXC.store(true, Ordering::SeqCst);
            return core::ptr::null();
        }
        if !is_copy.is_null() {
            *is_copy = 1;
        }
        let s = &*(jstr as *const String);
        let mutf8 = encode_modified_utf8_cstr(s);
        let cstr = std::ffi::CString::from_vec_with_nul(mutf8).expect("valid mutf8 cstr");
        cstr.into_raw()
    }

    unsafe extern "system" fn mock_release_string_utf_chars(
        _env: *mut JNIEnv,
        _jstr: JString,
        chars: *const c_char,
    ) {
        if !chars.is_null() {
            let _ = std::ffi::CString::from_raw(chars as *mut c_char);
        }
    }

    fn build_utf16_vtable() -> JNINativeInterface {
        JNINativeInterface {
            reserved_0_to_14: [core::ptr::null(); 15],
            exception_occurred: None,
            exception_describe: None,
            exception_clear: Some(mock_exception_clear),
            reserved_18_to_162: [core::ptr::null(); 145],
            new_string: Some(mock_new_string),
            get_string_length: Some(mock_get_string_length),
            get_string_chars: Some(mock_get_string_chars),
            release_string_chars: Some(mock_release_string_chars),
            new_string_utf: Some(mock_new_string_utf),
            get_string_utf_length: None,
            get_string_utf_chars: Some(mock_get_string_utf_chars),
            release_string_utf_chars: Some(mock_release_string_utf_chars),
            reserved_171_to_227: [core::ptr::null(); 57],
            exception_check: Some(mock_exception_check),
            reserved_229_to_232: [core::ptr::null(); 4],
        }
    }

    fn build_mutf8_only_vtable() -> JNINativeInterface {
        JNINativeInterface {
            new_string: None,
            get_string_length: None,
            get_string_chars: None,
            release_string_chars: None,
            ..build_utf16_vtable()
        }
    }

    #[test]
    fn jni_exports_execute_end_to_end_via_mock_vtable() {
        let _serial = lock_jni_test();
        MOCK_PENDING_EXC.store(false, Ordering::SeqCst);
        MOCK_FORCE_GET_FAIL.store(false, Ordering::SeqCst);
        let iface = build_utf16_vtable();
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
                "notes": "Test JNI update parser 🌙🚀Ŧ"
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
            assert!(parsed_upd_out.contains("🌙🚀Ŧ"));
        }

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn jni_clears_pending_exceptions_encodes_mutf8_surrogates_and_recovers_poisoned_mutex() {
        let _serial = lock_jni_test();
        // 1. Verify MUTF-8 supplementary 4-byte codepoints (🌙 U+1F319, 🚀 U+1F680), Ŧ (U+0166), and NUL (\0)
        //    never emit 0xF0.. bytes and round-trip losslessly through both MUTF-8 and UTF-16 vtables.
        let sample = "Miner\0Ŧ-42.5-🌙🚀-𐍈";
        let mutf8 = encode_modified_utf8_cstr(sample);
        assert_eq!(*mutf8.last().unwrap(), 0u8);
        let body = &mutf8[..mutf8.len() - 1];
        assert!(
            !body.contains(&0u8),
            "interior U+0000 must encode as 0xC0 0x80 without interior NUL"
        );
        assert!(
            !body.iter().any(|&b| b >= 0xF0),
            "supplementary codepoints must encode as 6-byte CESU-8 surrogate pairs, never 4-byte UTF-8"
        );
        assert_eq!(decode_modified_utf8(body), sample);

        // Exercise MUTF-8-only vtable with supplementary emoji notes + simulated GetStringUTFChars OOM failure!
        let mutf8_iface = build_mutf8_only_vtable();
        let mut env_ptr: JNIEnv = &mutf8_iface;
        MOCK_PENDING_EXC.store(false, Ordering::SeqCst);
        MOCK_FORCE_GET_FAIL.store(true, Ordering::SeqCst);
        MOCK_CLEAR_CALLS.store(0, Ordering::SeqCst);

        let dummy_box = Box::into_raw(Box::new("{\"version_code\":11}".to_string())) as JString;
        unsafe {
            // When GetStringUTFChars returns NULL and raises an OOM exception, jstring_to_rust
            // MUST call ExceptionCheck + ExceptionClear BEFORE rust_to_jstring calls NewStringUTF!
            let out_jstr = Java_io_aethermesh_optimizer_NativeBridge_nativeParseUpdateManifest(
                &mut env_ptr,
                core::ptr::null_mut(),
                dummy_box,
                10,
            );
            let out_str = *Box::from_raw(out_jstr as *mut String);
            assert!(out_str.contains("\"ok\":false"));
            assert!(!MOCK_PENDING_EXC.load(Ordering::SeqCst));
            assert!(MOCK_CLEAR_CALLS.load(Ordering::SeqCst) >= 1);

            // Now allow GetStringUTFChars and pass 4-byte emojis across MUTF-8 NewStringUTF!
            MOCK_FORCE_GET_FAIL.store(false, Ordering::SeqCst);
            let emoji_manifest = serde_json::json!({
                "version_code": 12,
                "version_name": "0.4.6",
                "download_url": "https://cocursive.com/AetherMesh-Optimizer.apk",
                "sha256": "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789",
                "notes": "Emoji MUTF-8 check 🌙🚀𐍈Ŧ"
            })
            .to_string();
            let emoji_box = Box::into_raw(Box::new(emoji_manifest)) as JString;
            let ok_jstr = Java_io_aethermesh_optimizer_NativeBridge_nativeParseUpdateManifest(
                &mut env_ptr,
                core::ptr::null_mut(),
                emoji_box,
                10,
            );
            let ok_str = *Box::from_raw(ok_jstr as *mut String);
            let _ = Box::from_raw(emoji_box as *mut String);
            assert!(ok_str.contains("\"update_available\":true"));
            assert!(ok_str.contains("🌙🚀𐍈Ŧ"));
        }
        unsafe {
            let _ = Box::from_raw(dummy_box as *mut String);
        }

        // 2. Deliberately poison `ENGINE_STATE` on a helper thread and verify transparent recovery!
        let _ = std::thread::spawn(|| {
            let _guard = state_lock().lock().unwrap();
            panic!("intentional test panic to poison ENGINE_STATE");
        })
        .join();
        assert!(
            state_lock().lock().is_err(),
            "ENGINE_STATE must actually be poisoned before recovery check"
        );

        let recovered = set_worker_token_json("ccw_recovered_token_1234", "cc1_rec", "dev_rec");
        assert!(
            recovered.contains("\"ok\":true"),
            "ENGINE_STATE must recover from PoisonError instead of permanently bricking: {recovered}"
        );
    }

    #[test]
    fn control_calls_do_not_block_while_optimization_step_waits_on_slow_network() {
        let _serial = lock_jni_test();
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind slow mock forge");
        let addr = listener.local_addr().expect("local addr");
        let server_accepted = std::sync::Arc::new(AtomicBool::new(false));
        let accepted_flag = std::sync::Arc::clone(&server_accepted);

        let server_handle = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept slow step");
            accepted_flag.store(true, Ordering::SeqCst);
            let mut req_buf = [0u8; 2048];
            let _ = sock.read(&mut req_buf);
            // Stall for 500 ms simulating slow cellular WAN I/O!
            std::thread::sleep(Duration::from_millis(500));
            let _ = sock.write_all(
                b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 23\r\nConnection: close\r\n\r\n{\"error\":\"maintenance\"}",
            );
        });

        let tmp_dir = std::env::temp_dir().join("aethermesh_apk_jni_anr_test");
        let init_cfg = serde_json::json!({
            "node_id": "anr-guard-phone",
            "soc_identifier": "Qualcomm Snapdragon 8 Gen 2",
            "display_is_oled": true,
            "server_url": format!("http://{addr}"),
            "vault_dir": tmp_dir.to_string_lossy(),
            "smart_plug_webhook_url": null
        })
        .to_string();
        let init_res = init_ring_node_json(&init_cfg);
        assert!(init_res.contains("\"ok\":true"));

        let step_thread = std::thread::spawn(run_forge_optimization_step_json);

        // Wait until the slow HTTP request is actively stalled in flight.
        let wait_start = Instant::now();
        while !server_accepted.load(Ordering::SeqCst) && wait_start.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(server_accepted.load(Ordering::SeqCst));

        // Measure Main-Thread-equivalent control calls while `fetch_job` is stalled for 500ms!
        let t_ctrl = Instant::now();
        let cfg_upd = update_runtime_config_json(&format!("http://{addr}"), false);
        let tok_upd = set_worker_token_json("ccw_live_anr_test_5555", "cc1_anr", "dev_anr");
        let ckpt_out = checkpoint_and_shutdown_json();
        let ctrl_elapsed = t_ctrl.elapsed();

        assert!(cfg_upd.contains("\"ok\":true"));
        assert!(tok_upd.contains("\"ok\":true"));
        assert!(ckpt_out.contains("\"checkpointed\":true"));
        assert!(
            ctrl_elapsed < Duration::from_millis(120),
            "control/shutdown calls blocked for {ctrl_elapsed:?} behind stalled network I/O!"
        );

        let step_out = step_thread.join().expect("join step thread");
        let _ = server_handle.join();
        assert!(
            step_out.contains("shut down"),
            "stalled step after shutdown should abort cleanly, got: {step_out}"
        );
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
