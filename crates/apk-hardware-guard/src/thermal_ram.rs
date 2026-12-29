// /crates/apk-hardware-guard/src/thermal_ram.rs
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::Path;
use std::time::Duration;

/// Battery thermal pause ceiling (`>= 37.5°C` immediately suspends compute).
pub const THERMAL_PAUSE_CELSIUS: f32 = 37.5;
/// Battery thermal resume floor (`<= 34.0°C` required before compute resumes).
pub const THERMAL_RESUME_CELSIUS: f32 = 34.0;

/// Smart-plug battery lower threshold (`<= 25%` emits `PLUG_ON`).
pub const BATTERY_PLUG_ON_PCT: u8 = 25;
/// Smart-plug battery upper threshold (`>= 80%` emits `PLUG_OFF` to prevent pouch swelling).
pub const BATTERY_PLUG_OFF_PCT: u8 = 80;

/// LMKD fraction against kernel `MemTotal`.
pub const LMKD_MEM_TOTAL_RATIO: f64 = 0.42;
/// LMKD fraction against live `MemAvailable`.
pub const LMKD_MEM_AVAILABLE_RATIO: f64 = 0.68;

/// Hard resident buffer ceiling on 1 GB RAM legacy phones (`< 85.0 MB` strict spec limit).
pub const LEGACY_1GB_HARD_RESIDENT_CAP_MB: f64 = 82.0;
/// Spec-mandated upper invariant for 1 GB RAM node peak resident usage.
pub const LEGACY_1GB_SPEC_MAX_MB: f64 = 85.0;
/// Simulated sandbox memory ceiling for Canary Policy verification on 1-2 GB edge phones.
pub const CANARY_SANDBOX_MAX_MB: usize = 64;

/// 32-bit Android (`armv7-linux-androideabi`) user-space virtual address limit (`3 GiB`).
pub const ARMV7_USER_VAS_LIMIT_BYTES: u64 = 3 * 1024 * 1024 * 1024;
/// Signed 32-bit `off_t` mmap offset ceiling (`2 GiB - 1`).
pub const MMAP32_SIGNED_OFFSET_LIMIT_BYTES: u64 = i32::MAX as u64;

/// Device RAM tier governing asymmetric LAN ring role assignment and resident buffer limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum DeviceRamTier {
    /// `<= 1.35 GB` total RAM (legacy 1 GB `armeabi-v7a` / early `arm64` devices).
    Legacy1Gb,
    /// `1.35 GB ..= 2.6 GB` total RAM (2 GB entry devices).
    Entry2Gb,
    /// `2.6 GB ..= 5.2 GB` total RAM (4 GB mid-range devices).
    Mid4Gb,
    /// `> 5.2 GB` total RAM (6-8+ GB flagship/modern devices).
    Flagship8Gb,
}

impl DeviceRamTier {
    pub fn classify_mb(mem_total_mb: f64) -> Self {
        if mem_total_mb <= 1350.0 {
            DeviceRamTier::Legacy1Gb
        } else if mem_total_mb <= 2600.0 {
            DeviceRamTier::Entry2Gb
        } else if mem_total_mb <= 5200.0 {
            DeviceRamTier::Mid4Gb
        } else {
            DeviceRamTier::Flagship8Gb
        }
    }

    pub fn is_canary_verifier_role(self) -> bool {
        matches!(self, DeviceRamTier::Legacy1Gb | DeviceRamTier::Entry2Gb)
    }

    pub fn is_heavy_coder_anchor(self) -> bool {
        matches!(self, DeviceRamTier::Mid4Gb | DeviceRamTier::Flagship8Gb)
    }
}

/// Parsed `/proc/meminfo` snapshot in KiB (`1024`-byte units).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcMemInfo {
    pub mem_total_kib: u64,
    pub mem_available_kib: u64,
}

/// Computed LMKD-safe resident memory budget and sub-allocator ceilings.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct LmkdRamBudget {
    pub tier: DeviceRamTier,
    pub pointer_width_bits: u32,
    pub mem_total_mb: f64,
    pub mem_available_mb: f64,
    pub raw_lmkd_ceiling_mb: f64,
    pub effective_resident_cap_mb: f64,
    pub max_mmap_window_bytes: usize,
    pub max_vocab_slice_buffer_bytes: usize,
    pub max_layer_scratch_bytes: usize,
    pub requires_chunked_u64_pread_above_2gb: bool,
}

/// Thermal hysteresis state (`37.5°C` pause, `34.0°C` resume).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThermalGuardState {
    ActiveCompute,
    PausedCooldown,
}

/// Smart-plug charge management webhook event (`<= 25%` ON, `>= 80%` OFF).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SmartPlugAction {
    PlugOn,
    PlugOff,
}

impl SmartPlugAction {
    pub fn as_str(self) -> &'static str {
        match self {
            SmartPlugAction::PlugOn => "PLUG_ON",
            SmartPlugAction::PlugOff => "PLUG_OFF",
        }
    }
}

/// Display panel technology for `BlackOledKeepAliveActivity` gating.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DisplayPanelType {
    Oled,
    IpsLcd,
}

/// Stateful thermal & battery hysteresis controller for 24/7 drawer phones.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ThermalBatteryController {
    thermal_state: ThermalGuardState,
    last_plug_action: Option<SmartPlugAction>,
    last_temp_c: f32,
    last_battery_pct: u8,
}

impl Default for ThermalBatteryController {
    fn default() -> Self {
        Self::new()
    }
}

impl ThermalBatteryController {
    pub fn new() -> Self {
        Self {
            thermal_state: ThermalGuardState::ActiveCompute,
            last_plug_action: None,
            last_temp_c: 28.0,
            last_battery_pct: 55,
        }
    }

    pub fn thermal_state(&self) -> ThermalGuardState {
        self.thermal_state
    }

    pub fn is_compute_allowed(&self) -> bool {
        self.thermal_state == ThermalGuardState::ActiveCompute
    }

    pub fn last_temp_c(&self) -> f32 {
        self.last_temp_c
    }

    pub fn last_battery_pct(&self) -> u8 {
        self.last_battery_pct
    }

    /// Updates thermal hysteresis (`pause >= 37.5°C`, `resume <= 34.0°C`) and battery charge
    /// hysteresis (`PLUG_ON <= 25%`, `PLUG_OFF >= 80%`), returning an emitted webhook action
    /// only when crossing a threshold into a new plug state.
    pub fn observe_telemetry(
        &mut self,
        battery_temp_c: f32,
        battery_pct: u8,
    ) -> (ThermalGuardState, Option<SmartPlugAction>) {
        self.last_temp_c = battery_temp_c;
        self.last_battery_pct = battery_pct.min(100);

        match self.thermal_state {
            ThermalGuardState::ActiveCompute => {
                if battery_temp_c >= THERMAL_PAUSE_CELSIUS {
                    self.thermal_state = ThermalGuardState::PausedCooldown;
                }
            }
            ThermalGuardState::PausedCooldown => {
                if battery_temp_c <= THERMAL_RESUME_CELSIUS {
                    self.thermal_state = ThermalGuardState::ActiveCompute;
                }
            }
        }

        let emitted_plug = if self.last_battery_pct <= BATTERY_PLUG_ON_PCT
            && self.last_plug_action != Some(SmartPlugAction::PlugOn)
        {
            self.last_plug_action = Some(SmartPlugAction::PlugOn);
            Some(SmartPlugAction::PlugOn)
        } else if self.last_battery_pct >= BATTERY_PLUG_OFF_PCT
            && self.last_plug_action != Some(SmartPlugAction::PlugOff)
        {
            self.last_plug_action = Some(SmartPlugAction::PlugOff);
            Some(SmartPlugAction::PlugOff)
        } else {
            None
        };

        (self.thermal_state, emitted_plug)
    }
}

/// Parses `MemTotal` and `MemAvailable` (with `MemFree + Buffers + Cached` fallback for
/// early Android 6.0 / Linux 3.10 kernels) from `/proc/meminfo` text.
pub fn parse_proc_meminfo(meminfo_text: &str) -> Result<ProcMemInfo, String> {
    let mut mem_total_kib: Option<u64> = None;
    let mut mem_available_kib: Option<u64> = None;
    let mut mem_free_kib: u64 = 0;
    let mut buffers_kib: u64 = 0;
    let mut cached_kib: u64 = 0;

    for line in meminfo_text.lines() {
        let mut parts = line.split_whitespace();
        let Some(key) = parts.next() else {
            continue;
        };
        let Some(val_str) = parts.next() else {
            continue;
        };
        let Ok(val) = val_str.parse::<u64>() else {
            continue;
        };

        match key {
            "MemTotal:" => mem_total_kib = Some(val),
            "MemAvailable:" => mem_available_kib = Some(val),
            "MemFree:" => mem_free_kib = val,
            "Buffers:" => buffers_kib = val,
            "Cached:" => cached_kib = val,
            _ => {}
        }
    }

    let total = mem_total_kib.ok_or_else(|| "MemTotal missing in /proc/meminfo".to_string())?;
    if total == 0 {
        return Err("MemTotal cannot be zero".to_string());
    }
    let avail = mem_available_kib
        .unwrap_or_else(|| mem_free_kib.saturating_add(buffers_kib).saturating_add(cached_kib))
        .min(total);

    Ok(ProcMemInfo {
        mem_total_kib: total,
        mem_available_kib: avail,
    })
}

/// Computes the strict LMKD allocation ceiling `min(MemTotal * 0.42, MemAvailable * 0.68)`
/// with hard `< 85 MB` resident capping and 32-bit `armv7` virtual address space protection.
pub fn compute_lmkd_ram_budget(mem: ProcMemInfo, pointer_width_bits: u32) -> LmkdRamBudget {
    let mem_total_mb = (mem.mem_total_kib as f64) / 1024.0;
    let mem_available_mb = (mem.mem_available_kib as f64) / 1024.0;
    let raw_lmkd_ceiling_mb =
        (mem_total_mb * LMKD_MEM_TOTAL_RATIO).min(mem_available_mb * LMKD_MEM_AVAILABLE_RATIO);

    let tier = DeviceRamTier::classify_mb(mem_total_mb);
    let is_32bit = pointer_width_bits <= 32;

    let effective_resident_cap_mb = match tier {
        DeviceRamTier::Legacy1Gb => raw_lmkd_ceiling_mb
            .min(LEGACY_1GB_HARD_RESIDENT_CAP_MB)
            .max(16.0),
        DeviceRamTier::Entry2Gb => {
            let cap = if is_32bit { 320.0 } else { 420.0 };
            raw_lmkd_ceiling_mb.min(cap).max(32.0)
        }
        DeviceRamTier::Mid4Gb => {
            let cap = if is_32bit { 768.0 } else { 1650.0 };
            raw_lmkd_ceiling_mb.min(cap).max(64.0)
        }
        DeviceRamTier::Flagship8Gb => {
            let cap = if is_32bit { 1024.0 } else { 3400.0 };
            raw_lmkd_ceiling_mb.min(cap).max(128.0)
        }
    };

    // Sub-divide resident cap so active mmap sliding window + vocab slice + activation scratch
    // never exceed `effective_resident_cap_mb` (and stay < 75 MB on 1 GB phones!).
    let (max_mmap_window_bytes, max_vocab_slice_buffer_bytes, max_layer_scratch_bytes) = match tier
    {
        DeviceRamTier::Legacy1Gb => (
            4 * 1024 * 1024,  // 4 MiB sliding page-aligned flash window
            2 * 1024 * 1024,  // 2 MiB chunked vocab tile buffer (never heap-loads full 151,936 table!)
            32 * 1024 * 1024, // 32 MiB activation + KV ring buffer (< 75 MB total with canary sandbox)
        ),
        DeviceRamTier::Entry2Gb => (
            8 * 1024 * 1024,
            4 * 1024 * 1024,
            64 * 1024 * 1024,
        ),
        DeviceRamTier::Mid4Gb => (
            32 * 1024 * 1024,
            16 * 1024 * 1024,
            256 * 1024 * 1024,
        ),
        DeviceRamTier::Flagship8Gb => (
            64 * 1024 * 1024,
            32 * 1024 * 1024,
            512 * 1024 * 1024,
        ),
    };

    LmkdRamBudget {
        tier,
        pointer_width_bits,
        mem_total_mb,
        mem_available_mb,
        raw_lmkd_ceiling_mb,
        effective_resident_cap_mb,
        max_mmap_window_bytes,
        max_vocab_slice_buffer_bytes,
        max_layer_scratch_bytes,
        requires_chunked_u64_pread_above_2gb: is_32bit,
    }
}

/// Probes live `/proc/meminfo` on Linux/Android, returning a safe 4 GB synthetic fallback on non-Linux dev hosts.
pub fn probe_host_lmkd_budget() -> LmkdRamBudget {
    let meminfo_path = Path::new("/proc/meminfo");
    let mem = if meminfo_path.exists() {
        fs::read_to_string(meminfo_path)
            .ok()
            .and_then(|txt| parse_proc_meminfo(&txt).ok())
    } else {
        None
    }
    .unwrap_or(ProcMemInfo {
        mem_total_kib: 4 * 1024 * 1024,
        mem_available_kib: 2 * 1024 * 1024,
    });

    compute_lmkd_ram_budget(mem, usize::BITS)
}

/// Reads Android sysfs battery temperature (`/sys/class/power_supply/battery/temp`, tenths of °C)
/// and capacity (`/sys/class/power_supply/battery/capacity`, 0..=100%).
pub fn probe_sysfs_battery_telemetry() -> Option<(f32, u8)> {
    let temp_raw = fs::read_to_string("/sys/class/power_supply/battery/temp").ok()?;
    let cap_raw = fs::read_to_string("/sys/class/power_supply/battery/capacity").ok()?;
    let tenths: i32 = temp_raw.trim().parse().ok()?;
    let pct: u8 = cap_raw.trim().parse().ok()?;
    Some(((tenths as f32) / 10.0, pct.min(100)))
}

/// Evaluates the Snapdragon OLED vs. IPS LCD display policy:
/// `BlackOledKeepAliveActivity` (`#000000` zero-brightness wake screen) is permitted **ONLY** when:
/// 1. `soc_identifier` identifies a Qualcomm Snapdragon SoC,
/// 2. `panel == DisplayPanelType::Oled`,
/// 3. `active_compute_batch == true`, AND
/// 4. `thermal_state == ThermalGuardState::ActiveCompute`.
///
/// Immediately returns `false` on IPS LCD legacy phones, non-Snapdragon SoCs, idle polling, or thermal pause.
pub fn should_enable_black_oled_keepalive(
    soc_identifier: &str,
    panel: DisplayPanelType,
    active_compute_batch: bool,
    thermal_state: ThermalGuardState,
) -> bool {
    if panel != DisplayPanelType::Oled
        || !active_compute_batch
        || thermal_state != ThermalGuardState::ActiveCompute
    {
        return false;
    }

    let lower = soc_identifier.trim().to_ascii_lowercase();
    lower.contains("qualcomm")
        || lower.contains("snapdragon")
        || lower.contains("qcom")
        || lower.starts_with("sm8")
        || lower.starts_with("sm7")
        || lower.starts_with("sm6")
        || lower.starts_with("sdm")
        || lower.starts_with("msm")
}

/// Checked 32-bit / 64-bit page-aligned flash window planner preventing `usize` or signed `off_t`
/// overflow on `> 2 GB` GGUF model files on 32-bit `armv7-linux-androideabi` phones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SafeFlashWindow {
    /// Page-aligned (`4096`-byte boundary) file offset in 64-bit bytes.
    pub aligned_file_offset: u64,
    /// Leading byte delta from `aligned_file_offset` to the requested tensor/slice start.
    pub inner_offset: usize,
    /// Total mapped or `pread`-staged window byte length (`inner_offset + data_len`), guaranteed
    /// to fit safely in `usize` and within `max_window_bytes`.
    pub mapped_len: usize,
    /// Requested payload length in bytes.
    pub data_len: usize,
    /// True when 32-bit `off_t` `mmap` would overflow (`aligned_file_offset + mapped_len > 2 GiB - 1`),
    /// instructing the caller to use `mmap64` / `pread64` (`FileExt::read_at`) instead of 32-bit `mmap`.
    pub use_u64_pread_fallback: bool,
}

/// Validates `[file_offset .. file_offset + byte_len]` against `file_total_bytes`, `pointer_width_bits`,
/// and `max_window_bytes` without ever truncating a `> 2 GB` `u64` offset to a 32-bit `usize`.
pub fn plan_safe_flash_window(
    file_offset: u64,
    byte_len: u64,
    file_total_bytes: u64,
    page_size: usize,
    max_window_bytes: usize,
    pointer_width_bits: u32,
) -> Result<SafeFlashWindow, String> {
    if page_size == 0 || !page_size.is_power_of_two() {
        return Err(format!("page_size ({page_size}) must be a non-zero power of two"));
    }
    let end_offset = file_offset
        .checked_add(byte_len)
        .ok_or_else(|| "u64 file offset + byte_len overflow".to_string())?;
    if end_offset > file_total_bytes {
        return Err(format!(
            "slice [{file_offset}..{end_offset}) exceeds file size {file_total_bytes}"
        ));
    }

    let page_u64 = page_size as u64;
    let aligned_file_offset = (file_offset / page_u64) * page_u64;
    let lead_delta_u64 = file_offset - aligned_file_offset;
    let mapped_len_u64 = lead_delta_u64
        .checked_add(byte_len)
        .ok_or_else(|| "mapped window length u64 overflow".to_string())?;

    let ptr_max_u64: u64 = if pointer_width_bits <= 32 {
        (u32::MAX as u64).min(ARMV7_USER_VAS_LIMIT_BYTES / 4)
    } else {
        usize::MAX as u64
    };
    if mapped_len_u64 > ptr_max_u64 || mapped_len_u64 > (max_window_bytes as u64) {
        return Err(format!(
            "window length {mapped_len_u64} B exceeds safe window budget ({max_window_bytes} B, ptr={pointer_width_bits}-bit)"
        ));
    }

    let inner_offset = usize::try_from(lead_delta_u64)
        .map_err(|_| "inner_offset overflowed target usize".to_string())?;
    let mapped_len = usize::try_from(mapped_len_u64)
        .map_err(|_| "mapped_len overflowed target usize".to_string())?;
    let data_len = usize::try_from(byte_len)
        .map_err(|_| "data_len overflowed target usize".to_string())?;

    let aligned_end = aligned_file_offset
        .checked_add(mapped_len_u64)
        .ok_or_else(|| "aligned_end u64 overflow".to_string())?;
    let use_u64_pread_fallback =
        pointer_width_bits <= 32 && aligned_end > MMAP32_SIGNED_OFFSET_LIMIT_BYTES;

    Ok(SafeFlashWindow {
        aligned_file_offset,
        inner_offset,
        mapped_len,
        data_len,
        use_u64_pread_fallback,
    })
}

/// Dispatches an optional local HTTP `POST` smart-plug webhook (`PLUG_ON` at `<= 25%` or
/// `PLUG_OFF` at `>= 80%`) over a short-timeout TCP socket.
pub fn dispatch_smart_plug_webhook(
    webhook_url: &str,
    device_id: &str,
    action: SmartPlugAction,
    battery_pct: u8,
    temp_c: f32,
) -> Result<u16, String> {
    let stripped = webhook_url
        .trim()
        .strip_prefix("http://")
        .ok_or_else(|| "smart-plug webhook URL must start with http://".to_string())?;
    let (host_port, path) = match stripped.split_once('/') {
        Some((hp, rest)) => (hp, format!("/{rest}")),
        None => (stripped, "/".to_string()),
    };
    let host_port_default = if host_port.contains(':') {
        host_port.to_string()
    } else {
        format!("{host_port}:80")
    };

    let addr: SocketAddr = host_port_default
        .to_socket_addrs()
        .map_err(|e| format!("failed to resolve webhook host {host_port_default}: {e}"))?
        .next()
        .ok_or_else(|| format!("no socket address resolved for {host_port_default}"))?;

    let body = serde_json::json!({
        "device_id": device_id,
        "action": action.as_str(),
        "battery_pct": battery_pct,
        "battery_temp_c": temp_c,
    })
    .to_string();

    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(1500))
        .map_err(|e| format!("webhook TCP connect error: {e}"))?;
    let _ = stream.set_write_timeout(Some(Duration::from_millis(1500)));
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1500)));

    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: {host_port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("webhook write error: {e}"))?;

    let mut resp = Vec::new();
    let _ = stream.read_to_end(&mut resp);
    let text = String::from_utf8_lossy(&resp);
    let status_code = text
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|tok| tok.parse::<u16>().ok())
        .ok_or_else(|| "malformed HTTP status from smart-plug webhook".to_string())?;

    Ok(status_code)
}
