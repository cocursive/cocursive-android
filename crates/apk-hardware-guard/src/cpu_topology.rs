// /crates/apk-hardware-guard/src/cpu_topology.rs
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

/// Frequency-derived ARM core performance class across big.LITTLE / DynamIQ / legacy SMP clusters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum CoreClass {
    Little,
    Big,
    Prime,
}

/// Descriptor for a single logical CPU core observed in sysfs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpuCoreDescriptor {
    pub core_id: usize,
    pub max_freq_khz: u64,
    pub class: CoreClass,
    pub allowed_by_cpuset: bool,
}

/// Computed thread-pool and affinity plan protecting against background cgroup spinlocks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpuThreadPlan {
    pub cores: Vec<CpuCoreDescriptor>,
    pub allowed_core_ids: Vec<usize>,
    pub target_pin_core_ids: Vec<usize>,
    pub recommended_threads: usize,
    pub restricted_to_little_cpuset: bool,
}

/// Structured errors returned by topology parsing and affinity helpers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TopologyError {
    MissingCpusAllowedField,
    MalformedRangeToken(String),
    EmptyAllowedSet,
}

/// Parses a Linux cpuset range string such as `"0-5"`, `"6-7"`, or `"0-2,4,6-7"`
/// into a sorted, deduplicated vector of logical CPU IDs.
pub fn parse_cpuset_range_list(raw: &str) -> Result<Vec<usize>, TopologyError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(TopologyError::EmptyAllowedSet);
    }

    let mut set = BTreeSet::new();
    for part in trimmed.split(',') {
        let token = part.trim();
        if token.is_empty() {
            return Err(TopologyError::MalformedRangeToken(part.to_string()));
        }
        if let Some((lo_str, hi_str)) = token.split_once('-') {
            let lo: usize = lo_str
                .trim()
                .parse()
                .map_err(|_| TopologyError::MalformedRangeToken(token.to_string()))?;
            let hi: usize = hi_str
                .trim()
                .parse()
                .map_err(|_| TopologyError::MalformedRangeToken(token.to_string()))?;
            if lo > hi || hi > 1024 {
                return Err(TopologyError::MalformedRangeToken(token.to_string()));
            }
            for cpu in lo..=hi {
                set.insert(cpu);
            }
        } else {
            let cpu: usize = token
                .parse()
                .map_err(|_| TopologyError::MalformedRangeToken(token.to_string()))?;
            if cpu > 1024 {
                return Err(TopologyError::MalformedRangeToken(token.to_string()));
            }
            set.insert(cpu);
        }
    }

    if set.is_empty() {
        return Err(TopologyError::EmptyAllowedSet);
    }
    Ok(set.into_iter().collect())
}

/// Extracts and parses `Cpus_allowed_list:` from the contents of `/proc/self/status`.
pub fn parse_proc_status_cpus_allowed(proc_status_text: &str) -> Result<Vec<usize>, TopologyError> {
    for line in proc_status_text.lines() {
        if let Some(rest) = line.strip_prefix("Cpus_allowed_list:") {
            return parse_cpuset_range_list(rest);
        }
    }
    Err(TopologyError::MissingCpusAllowedField)
}

/// Classifies cores into `Little`, `Big`, and `Prime` clusters from `(core_id, max_freq_khz)` pairs
/// and builds a spinlock-safe thread and core-pinning plan bounded by device RAM.
///
/// Rules enforced:
/// 1. Only cores present in `allowed_cores` (`Cpus_allowed_list`) are eligible for pinning.
/// 2. On heterogeneous SoCs, prefer `Big` + `Prime` cores; never spawn more threads than allowed
///    performance cores.
/// 3. If Android cgroups restrict the app exclusively to `Little` cores (background cpuset),
///    set `restricted_to_little_cpuset = true` and throttle to `1` thread so barrier loops never
///    spinlock waiting on preempted threads.
/// 4. Cap `1 GB` RAM phones (`total_ram_mb <= 1350`) to `1` thread and `2 GB` RAM phones
///    (`total_ram_mb <= 2600`) to at most `2` threads.
pub fn build_spinlock_safe_thread_plan(
    core_freqs_khz: &[(usize, u64)],
    allowed_cores: &[usize],
    total_ram_mb: u64,
) -> Result<CpuThreadPlan, TopologyError> {
    if allowed_cores.is_empty() {
        return Err(TopologyError::EmptyAllowedSet);
    }

    let allowed_set: BTreeSet<usize> = allowed_cores.iter().copied().collect();
    let synthesized: Vec<(usize, u64)> = if core_freqs_khz.is_empty() {
        allowed_set.iter().map(|&id| (id, 1_800_000u64)).collect()
    } else {
        core_freqs_khz.to_vec()
    };

    let min_freq = synthesized
        .iter()
        .map(|&(_, f)| f)
        .min()
        .unwrap_or(1_200_000)
        .max(1);
    let max_freq = synthesized
        .iter()
        .map(|&(_, f)| f)
        .max()
        .unwrap_or(min_freq)
        .max(min_freq);
    let spread = max_freq.saturating_sub(min_freq);
    let is_heterogeneous = spread * 100 >= min_freq * 15; // >= 15% frequency spread across clusters

    let mut cores = Vec::with_capacity(synthesized.len());
    for &(core_id, freq) in &synthesized {
        let class = if !is_heterogeneous {
            // Homogeneous SMP (e.g., 4x Cortex-A53 on legacy 1-2 GB phones): treat as Big workhorse
            // unless frequency is extremely low (< 1.0 GHz).
            if freq < 1_000_000 {
                CoreClass::Little
            } else {
                CoreClass::Big
            }
        } else {
            let rel_num = freq.saturating_sub(min_freq) * 100;
            let rel_pct = rel_num / spread.max(1);
            if rel_pct < 25 {
                CoreClass::Little
            } else if rel_pct >= 82 && spread * 100 >= min_freq * 45 {
                CoreClass::Prime
            } else {
                CoreClass::Big
            }
        };
        cores.push(CpuCoreDescriptor {
            core_id,
            max_freq_khz: freq,
            class,
            allowed_by_cpuset: allowed_set.contains(&core_id),
        });
    }
    cores.sort_by_key(|c| c.core_id);

    // Filter allowed performance cores (`Big` or `Prime`) sorted descending by frequency.
    let mut allowed_perf: Vec<CpuCoreDescriptor> = cores
        .iter()
        .copied()
        .filter(|c| c.allowed_by_cpuset && matches!(c.class, CoreClass::Big | CoreClass::Prime))
        .collect();
    allowed_perf.sort_by(|a, b| {
        b.max_freq_khz
            .cmp(&a.max_freq_khz)
            .then_with(|| a.core_id.cmp(&b.core_id))
    });

    let mut restricted_to_little_cpuset = false;
    let candidate_pins: Vec<usize> = if !allowed_perf.is_empty() {
        allowed_perf.iter().map(|c| c.core_id).collect()
    } else {
        restricted_to_little_cpuset = is_heterogeneous;
        let mut fallback_allowed: Vec<CpuCoreDescriptor> = cores
            .iter()
            .copied()
            .filter(|c| c.allowed_by_cpuset)
            .collect();
        fallback_allowed.sort_by(|a, b| {
            b.max_freq_khz
                .cmp(&a.max_freq_khz)
                .then_with(|| a.core_id.cmp(&b.core_id))
        });
        if fallback_allowed.is_empty() {
            allowed_set.iter().copied().collect()
        } else {
            fallback_allowed.iter().map(|c| c.core_id).collect()
        }
    };

    let ram_thread_cap = if total_ram_mb <= 1350 {
        1usize
    } else if total_ram_mb <= 2600 {
        2usize
    } else if total_ram_mb <= 5200 {
        4usize
    } else {
        6usize
    };

    let cpuset_cap = if restricted_to_little_cpuset {
        1usize
    } else {
        candidate_pins.len().max(1)
    };

    let recommended_threads = cpuset_cap.min(ram_thread_cap).max(1);
    let target_pin_core_ids: Vec<usize> = candidate_pins
        .into_iter()
        .take(recommended_threads)
        .collect();

    Ok(CpuThreadPlan {
        cores,
        allowed_core_ids: allowed_set.into_iter().collect(),
        target_pin_core_ids,
        recommended_threads,
        restricted_to_little_cpuset,
    })
}

/// Probes the live OS `/proc/self/status` and `/sys/devices/system/cpu` hierarchy, falling back
/// cleanly to `std::thread::available_parallelism()` on non-Linux hosts (e.g., Windows CI/dev).
pub fn probe_host_cpu_thread_plan(total_ram_mb: u64) -> CpuThreadPlan {
    let status_path = Path::new("/proc/self/status");
    let allowed = if status_path.exists() {
        fs::read_to_string(status_path)
            .ok()
            .and_then(|txt| parse_proc_status_cpus_allowed(&txt).ok())
    } else {
        None
    };

    let fallback_parallelism = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2)
        .clamp(1, 64);

    let allowed_cores = allowed.unwrap_or_else(|| (0..fallback_parallelism).collect());
    let mut freqs = Vec::new();
    let sys_cpu_dir = Path::new("/sys/devices/system/cpu");
    if sys_cpu_dir.exists() {
        for id in 0..32usize {
            let freq_path =
                sys_cpu_dir.join(format!("cpu{id}/cpufreq/cpuinfo_max_freq"));
            if let Ok(raw) = fs::read_to_string(&freq_path) {
                if let Ok(khz) = raw.trim().parse::<u64>() {
                    freqs.push((id, khz));
                }
            }
        }
    }
    if freqs.is_empty() {
        for &id in &allowed_cores {
            freqs.push((id, 2_000_000));
        }
    }

    build_spinlock_safe_thread_plan(&freqs, &allowed_cores, total_ram_mb).unwrap_or(CpuThreadPlan {
        cores: Vec::new(),
        allowed_core_ids: vec![0],
        target_pin_core_ids: vec![0],
        recommended_threads: 1,
        restricted_to_little_cpuset: false,
    })
}

/// Attempts to pin the calling thread to `core_ids` via Linux/Android `sched_setaffinity`.
/// Returns `Ok(true)` when affinity was applied in-kernel, or `Ok(false)` on non-Linux hosts.
pub fn pin_current_thread_to_cores(core_ids: &[usize]) -> Result<bool, String> {
    if core_ids.is_empty() {
        return Err("cannot pin thread to empty core set".to_string());
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        // Linux/Android cpu_set_t is 128 bytes (1024 bits) across armv7, aarch64, x86, x86_64.
        #[repr(C)]
        struct RawCpuSet {
            bits: [usize; 128 / core::mem::size_of::<usize>()],
        }

        extern "C" {
            fn sched_setaffinity(pid: i32, cpusetsize: usize, mask: *const RawCpuSet) -> i32;
        }

        let mut mask = RawCpuSet {
            bits: [0usize; 128 / core::mem::size_of::<usize>()],
        };
        let bits_per_word = core::mem::size_of::<usize>() * 8;
        let mut any_set = false;
        for &cpu in core_ids {
            if cpu < 1024 {
                let word = cpu / bits_per_word;
                let bit = cpu % bits_per_word;
                mask.bits[word] |= 1usize << bit;
                any_set = true;
            }
        }
        if !any_set {
            return Err("all requested core IDs exceed cpu_set_t capacity (1024)".to_string());
        }

        // SAFETY: `mask` is properly aligned and sized to 128 bytes (`sizeof(cpu_set_t)`),
        // and `pid == 0` targets the calling thread under Linux/Bionic.
        let rc = unsafe { sched_setaffinity(0, core::mem::size_of::<RawCpuSet>(), &mask) };
        if rc == 0 {
            Ok(true)
        } else {
            Err(format!(
                "sched_setaffinity failed with return code {rc} for cores {core_ids:?}"
            ))
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        let _ = core_ids;
        Ok(false)
    }
}
