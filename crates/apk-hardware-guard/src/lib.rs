// /crates/apk-hardware-guard/src/lib.rs
pub mod cpu_topology;
pub mod thermal_ram;

use cpu_topology::{build_spinlock_safe_thread_plan, CpuThreadPlan};
use serde::{Deserialize, Serialize};
use thermal_ram::{
    compute_lmkd_ram_budget, should_enable_black_oled_keepalive, DisplayPanelType, LmkdRamBudget,
    ProcMemInfo, SmartPlugAction, ThermalBatteryController, ThermalGuardState,
    CANARY_SANDBOX_MAX_MB,
};

/// Unified runtime hardware supervisor for a single Android Optimizer Ring node.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HardwareNodeGuard {
    pub node_id: String,
    pub soc_identifier: String,
    pub display_panel: DisplayPanelType,
    pub ram_budget: LmkdRamBudget,
    pub thread_plan: CpuThreadPlan,
    pub thermal_controller: ThermalBatteryController,
    pub smart_plug_webhook_url: Option<String>,
}

/// Live supervisory decision emitted before every inference or policy-verification batch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareTickDecision {
    pub allow_compute: bool,
    pub thermal_state: ThermalGuardState,
    pub recommended_threads: usize,
    pub enable_black_oled_activity: bool,
    pub plug_webhook_action: Option<SmartPlugAction>,
    pub canary_sandbox_limit_mb: usize,
}

impl HardwareNodeGuard {
    /// Constructs a node supervisor from explicit `/proc` & `/sys` hardware descriptors.
    pub fn from_hardware_profile(
        node_id: impl Into<String>,
        soc_identifier: impl Into<String>,
        display_panel: DisplayPanelType,
        meminfo: ProcMemInfo,
        pointer_width_bits: u32,
        core_freqs_khz: &[(usize, u64)],
        allowed_cores: &[usize],
        smart_plug_webhook_url: Option<String>,
    ) -> Result<Self, String> {
        let ram_budget = compute_lmkd_ram_budget(meminfo, pointer_width_bits);
        let total_ram_mb = ram_budget.mem_total_mb.round() as u64;
        let thread_plan =
            build_spinlock_safe_thread_plan(core_freqs_khz, allowed_cores, total_ram_mb)
                .map_err(|e| format!("CPU topology error: {e:?}"))?;

        Ok(Self {
            node_id: node_id.into(),
            soc_identifier: soc_identifier.into(),
            display_panel,
            ram_budget,
            thread_plan,
            thermal_controller: ThermalBatteryController::new(),
            smart_plug_webhook_url,
        })
    }

    /// Evaluates thermal hysteresis, battery smart-plug limits, and Snapdragon OLED keep-alive rules.
    pub fn evaluate_tick(
        &mut self,
        battery_temp_c: f32,
        battery_pct: u8,
        active_compute_batch: bool,
    ) -> HardwareTickDecision {
        let (thermal_state, plug_action) = self
            .thermal_controller
            .observe_telemetry(battery_temp_c, battery_pct);
        let allow_compute = thermal_state == ThermalGuardState::ActiveCompute;
        let enable_black_oled_activity = should_enable_black_oled_keepalive(
            &self.soc_identifier,
            self.display_panel,
            active_compute_batch && allow_compute,
            thermal_state,
        );

        HardwareTickDecision {
            allow_compute,
            thermal_state,
            recommended_threads: if allow_compute {
                self.thread_plan.recommended_threads
            } else {
                0
            },
            enable_black_oled_activity,
            plug_webhook_action: plug_action,
            canary_sandbox_limit_mb: CANARY_SANDBOX_MAX_MB,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu_topology::{
        build_spinlock_safe_thread_plan, parse_cpuset_range_list, parse_proc_status_cpus_allowed,
        CoreClass,
    };
    use crate::thermal_ram::{
        compute_lmkd_ram_budget, dispatch_smart_plug_webhook, parse_proc_meminfo,
        plan_safe_flash_window, should_enable_black_oled_keepalive, DeviceRamTier,
        DisplayPanelType, SmartPlugAction, ThermalBatteryController, ThermalGuardState,
        LEGACY_1GB_SPEC_MAX_MB,
    };
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn lmkd_budget_caps_1gb_legacy_phone_strictly_under_85mb() {
        let meminfo_1gb = "\
MemTotal:        1048576 kB
MemFree:           61440 kB
MemAvailable:     245760 kB
Buffers:           16384 kB
Cached:           131072 kB
";
        let parsed = parse_proc_meminfo(meminfo_1gb).expect("parse 1GB /proc/meminfo");
        assert_eq!(parsed.mem_total_kib, 1_048_576);
        assert_eq!(parsed.mem_available_kib, 245_760);

        let budget_32 = compute_lmkd_ram_budget(parsed, 32);
        assert_eq!(budget_32.tier, DeviceRamTier::Legacy1Gb);
        assert!(budget_32.tier.is_canary_verifier_role());
        // min(1024 * 0.42 = 430.08, 240 * 0.68 = 163.2) -> capped under 85 MB for 1 GB devices!
        assert!(
            budget_32.effective_resident_cap_mb < LEGACY_1GB_SPEC_MAX_MB,
            "1GB node cap {} must stay < 85.0 MB",
            budget_32.effective_resident_cap_mb
        );
        let sub_buffers_mb = ((budget_32.max_mmap_window_bytes
            + budget_32.max_vocab_slice_buffer_bytes
            + budget_32.max_layer_scratch_bytes) as f64)
            / (1024.0 * 1024.0);
        assert!(
            sub_buffers_mb <= 75.0,
            "1GB node resident sub-buffers ({sub_buffers_mb:.2} MB) must stay <= 75 MB"
        );
        assert!(budget_32.requires_chunked_u64_pread_above_2gb);

        // Verify 8 GB phone implements exact min(MemTotal * 0.42, MemAvailable * 0.68) ceiling.
        let meminfo_8gb = "MemTotal: 8388608 kB\nMemAvailable: 5242880 kB\n";
        let parsed_8 = parse_proc_meminfo(meminfo_8gb).expect("parse 8GB /proc/meminfo");
        let budget_8 = compute_lmkd_ram_budget(parsed_8, 64);
        assert_eq!(budget_8.tier, DeviceRamTier::Flagship8Gb);
        assert!(budget_8.tier.is_heavy_coder_anchor());
        // 8192 * 0.42 = 3440.64, 5120 * 0.68 = 3481.6 -> raw_lmkd_ceiling_mb = 3440.64
        assert!((budget_8.raw_lmkd_ceiling_mb - 3440.64).abs() < 0.05);
    }

    #[test]
    fn armv7_32bit_flash_window_guards_above_2gb_and_4gb_offsets() {
        let gguf_file_bytes: u64 = 4_800_000_000; // 4.8 GB GGUF on 16-32 GB flash storage
        let offset_above_2gb: u64 = 2_750_001_234; // > i32::MAX (2.147 GB)
        let offset_above_4gb: u64 = 4_510_000_777; // > u32::MAX (4.294 GB)

        let win_2g = plan_safe_flash_window(
            offset_above_2gb,
            262_144,
            gguf_file_bytes,
            4096,
            4 * 1024 * 1024,
            32,
        )
        .expect("32-bit safe window above 2GB");
        assert_eq!(win_2g.aligned_file_offset % 4096, 0);
        assert_eq!(
            win_2g.aligned_file_offset + (win_2g.inner_offset as u64),
            offset_above_2gb
        );
        assert!(
            win_2g.use_u64_pread_fallback,
            "32-bit target above 2 GiB must switch to u64 pread64/mmap64"
        );

        let win_4g = plan_safe_flash_window(
            offset_above_4gb,
            524_288,
            gguf_file_bytes,
            4096,
            4 * 1024 * 1024,
            32,
        )
        .expect("32-bit safe window above 4GB");
        assert_eq!(
            win_4g.aligned_file_offset + (win_4g.inner_offset as u64),
            offset_above_4gb
        );
        assert!(win_4g.use_u64_pread_fallback);

        // Oversized window (> 4 MiB budget on 1GB 32-bit phone) must fail cleanly without panic.
        let err = plan_safe_flash_window(
            offset_above_2gb,
            16 * 1024 * 1024,
            gguf_file_bytes,
            4096,
            4 * 1024 * 1024,
            32,
        );
        assert!(err.is_err());
    }

    #[test]
    fn cpus_allowed_list_parser_and_spinlock_protection() {
        let proc_status = "\
Name:\taethermesh
State:\tR (running)
Threads:\t4
Cpus_allowed:\tc3
Cpus_allowed_list:\t0-1,6-7
Mems_allowed_list:\t0
";
        let allowed = parse_proc_status_cpus_allowed(proc_status).expect("parse Cpus_allowed_list");
        assert_eq!(allowed, vec![0, 1, 6, 7]);
        assert_eq!(
            parse_cpuset_range_list("0-5").expect("0-5"),
            vec![0, 1, 2, 3, 4, 5]
        );

        // 8-core DynamIQ SoC: 0..=3 LITTLE (1.8 GHz), 4..=6 Big (2.5 GHz), 7 Prime (3.2 GHz)
        let freqs = vec![
            (0, 1_804_800),
            (1, 1_804_800),
            (2, 1_804_800),
            (3, 1_804_800),
            (4, 2_496_000),
            (5, 2_496_000),
            (6, 2_496_000),
            (7, 3_187_200),
        ];

        // Foreground cpuset `0-1,6-7` on 8GB phone: only cores 6 (Big) and 7 (Prime) are allowed perf cores!
        let plan_fg = build_spinlock_safe_thread_plan(&freqs, &allowed, 8192).expect("fg plan");
        assert!(!plan_fg.restricted_to_little_cpuset);
        assert_eq!(plan_fg.recommended_threads, 2);
        assert_eq!(plan_fg.target_pin_core_ids, vec![7, 6]);
        assert_eq!(plan_fg.cores[7].class, CoreClass::Prime);
        assert_eq!(plan_fg.cores[6].class, CoreClass::Big);
        assert_eq!(plan_fg.cores[0].class, CoreClass::Little);

        // Background cgroup cpuset `0-3` (LITTLE cores only!): must throttle to 1 thread to prevent spinlocks!
        let bg_allowed = parse_cpuset_range_list("0-3").expect("0-3");
        let plan_bg =
            build_spinlock_safe_thread_plan(&freqs, &bg_allowed, 8192).expect("bg little plan");
        assert!(plan_bg.restricted_to_little_cpuset);
        assert_eq!(plan_bg.recommended_threads, 1);

        // 1 GB legacy phone with 4 homogeneous Cortex-A53 cores: capped to 1 thread!
        let legacy_freqs = vec![
            (0, 1_300_000),
            (1, 1_300_000),
            (2, 1_300_000),
            (3, 1_300_000),
        ];
        let plan_1gb =
            build_spinlock_safe_thread_plan(&legacy_freqs, &[0, 1, 2, 3], 1024).expect("1GB plan");
        assert_eq!(plan_1gb.recommended_threads, 1);
    }

    #[test]
    fn thermal_hysteresis_smart_plug_webhook_and_oled_snapdragon_guard() {
        let mut ctrl = ThermalBatteryController::new();

        // Warm up to 37.2°C -> still ActiveCompute;battery drops to 24% -> emits PLUG_ON once.
        let (st1, plug1) = ctrl.observe_telemetry(37.2, 24);
        assert_eq!(st1, ThermalGuardState::ActiveCompute);
        assert_eq!(plug1, Some(SmartPlugAction::PlugOn));

        // Second poll at 23% must NOT duplicate PLUG_ON webhook; 37.5°C triggers PausedCooldown!
        let (st2, plug2) = ctrl.observe_telemetry(37.5, 23);
        assert_eq!(st2, ThermalGuardState::PausedCooldown);
        assert_eq!(plug2, None);

        // Cooling to 35.0°C stays PausedCooldown (hysteresis band 34.0..37.5°C).
        let (st3, _) = ctrl.observe_telemetry(35.0, 60);
        assert_eq!(st3, ThermalGuardState::PausedCooldown);

        // Cooling to 34.0°C resumes ActiveCompute; battery reaching 80% emits PLUG_OFF!
        let (st4, plug4) = ctrl.observe_telemetry(34.0, 80);
        assert_eq!(st4, ThermalGuardState::ActiveCompute);
        assert_eq!(plug4, Some(SmartPlugAction::PlugOff));

        // Snapdragon + OLED + active batch + ActiveCompute -> true
        assert!(should_enable_black_oled_keepalive(
            "Qualcomm Snapdragon 8 Gen 2 (SM8550)",
            DisplayPanelType::Oled,
            true,
            ThermalGuardState::ActiveCompute
        ));
        // IPS LCD legacy phone -> MUST be false!
        assert!(!should_enable_black_oled_keepalive(
            "Qualcomm Technologies, Inc MSM8916",
            DisplayPanelType::IpsLcd,
            true,
            ThermalGuardState::ActiveCompute
        ));
        // Idle polling -> MUST be false!
        assert!(!should_enable_black_oled_keepalive(
            "Qualcomm Snapdragon 865",
            DisplayPanelType::Oled,
            false,
            ThermalGuardState::ActiveCompute
        ));
        // Non-Snapdragon OLED -> MUST be false!
        assert!(!should_enable_black_oled_keepalive(
            "MediaTek Dimensity 8200",
            DisplayPanelType::Oled,
            true,
            ThermalGuardState::ActiveCompute
        ));

        // Verify real TCP loopback smart-plug webhook HTTP POST dispatch.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock smart plug");
        let addr = listener.local_addr().expect("local addr");
        let handle = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept webhook");
            let mut buf = [0u8; 1024];
            let n = sock.read(&mut buf).expect("read webhook");
            let req_str = String::from_utf8_lossy(&buf[..n]).into_owned();
            sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nOK")
                .expect("write 200");
            req_str
        });

        let code = dispatch_smart_plug_webhook(
            &format!("http://{addr}/relay/0"),
            "phone-1gb-drawer",
            SmartPlugAction::PlugOff,
            80,
            33.8,
        )
        .expect("dispatch webhook");
        assert_eq!(code, 200);
        let received = handle.join().expect("join webhook listener");
        assert!(received.contains("POST /relay/0 HTTP/1.1"));
        assert!(received.contains("\"action\":\"PLUG_OFF\""));

        // Exercise unified HardwareNodeGuard supervisor tick.
        let mem = parse_proc_meminfo("MemTotal: 4194304 kB\nMemAvailable: 2097152 kB\n")
            .expect("4GB meminfo");
        let mut guard = HardwareNodeGuard::from_hardware_profile(
            "phone-4gb-anchor",
            "Qualcomm Snapdragon 778G",
            DisplayPanelType::Oled,
            mem,
            64,
            &[(0, 1_800_000), (1, 1_800_000), (2, 2_400_000), (3, 2_400_000)],
            &[0, 1, 2, 3],
            None,
        )
        .expect("construct HardwareNodeGuard");
        let tick = guard.evaluate_tick(33.5, 50, true);
        assert!(tick.allow_compute);
        assert!(tick.enable_black_oled_activity);
        assert_eq!(tick.recommended_threads, 2);
        assert_eq!(tick.canary_sandbox_limit_mb, 64);
    }

    #[test]
    fn smart_plug_webhook_rejects_wan_hosts_and_caps_oversized_response_at_4096_bytes() {
        // 1. Public WAN hosts, public literal IPs, cloud metadata IP, and header-injection URLs must fail closed.
        for forbidden_url in [
            "http://evil.example.com/hook",
            "http://cocursive.com/hook",
            "http://8.8.8.8/hook",
            "http://1.1.1.1:8080/hook",
            "http://169.254.169.254/latest/meta-data",
            "http://0.0.0.0/hook",
            "http://user@192.168.1.10/hook",
            "http://127.0.0.1/hook\r\nX-Injected:1",
            "https://8.8.8.8/hook",
        ] {
            let err = dispatch_smart_plug_webhook(
                forbidden_url,
                "phone-guard",
                SmartPlugAction::PlugOff,
                80,
                34.0,
            )
            .expect_err("WAN / unsafe smart-plug URL must be rejected");
            assert!(!err.is_empty(), "expected descriptive error for {forbidden_url}");
        }

        // 2. Oversized streaming response (128 KiB) on loopback/LAN must be capped at 4,096 bytes without OOM.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind flood mock smart plug");
        let addr = listener.local_addr().expect("local addr");
        let handle = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept flood webhook");
            let mut req_buf = [0u8; 1024];
            let _ = sock.read(&mut req_buf);
            let _ = sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\r\n");
            let block = [b'X'; 8192];
            for _ in 0..16 {
                if sock.write_all(&block).is_err() {
                    break;
                }
            }
        });

        let status = dispatch_smart_plug_webhook(
            &format!("http://{addr}/relay/cap"),
            "phone-cap-test",
            SmartPlugAction::PlugOn,
            24,
            31.5,
        )
        .expect("bounded 4096-byte webhook read must succeed");
        assert_eq!(status, 200);
        let _ = handle.join();
    }
}
