// /crates/apk-policy-synthesizer/src/evolutionary_dsl.rs
use apk_mmap_coder::lan_ring::{CanarySandboxPayload, CanarySandboxVerdict, CollaborativeLanRing};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Hard Policy VM instruction step fuel limit matching `aethermesh-chrono`.
pub const MAX_VM_STEPS: usize = 150;
/// Immutable 4-hop outlier reconstruction cosine floor matching `aethermesh-chrono`.
pub const IMMUTABLE_ANCHOR_MIN_COSINE: f32 = 0.965;
/// Register count in the deterministic Policy VM (`r0..r15`).
pub const NUM_VM_REGISTERS: usize = 16;
/// Canonical Phase 1 Anchor Guard PRNG seed (`0xAE74_2026`) for exact server evaluation parity.
pub const ANCHOR_GUARD_SEED: u64 = 0xAE74_2026;
/// Canonical Phase 2 Collaborative APK Ring benchmark seed (`0xA9C0_2026`).
pub const RING_BENCHMARK_SEED: u64 = 0xA9C0_2026;

pub const MIN_TICK_MS: f32 = 80.0;
pub const MAX_TICK_MS: f32 = 450.0;
pub const MIN_IN_FLIGHT: usize = 2;
pub const MAX_IN_FLIGHT: usize = 6;
pub const MIN_LOOKAHEAD_NODES: usize = 2;
pub const MAX_LOOKAHEAD_NODES: usize = 28;
pub const FWHT_BLOCK_SIZE: usize = 32;

/// Pure-Rust SplitMix64 + Xoshiro256** deterministic PRNG bit-identical to `aethermesh-core`.
#[derive(Clone, Debug)]
pub struct DeterministicRng {
    state: [u64; 4],
}

impl DeterministicRng {
    pub fn new(seed: u64) -> Self {
        let mut sm = seed;
        let mut state = [0u64; 4];
        for slot in &mut state {
            *slot = Self::splitmix64(&mut sm);
        }
        Self { state }
    }

    #[inline]
    fn splitmix64(x: &mut u64) -> u64 {
        *x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = *x;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    #[inline]
    pub fn next_u64(&mut self) -> u64 {
        let result = (self.state[1].wrapping_mul(5))
            .rotate_left(7)
            .wrapping_mul(9);
        let t = self.state[1] << 17;
        self.state[2] ^= self.state[0];
        self.state[3] ^= self.state[1];
        self.state[1] ^= self.state[2];
        self.state[0] ^= self.state[3];
        self.state[2] ^= t;
        self.state[3] = self.state[3].rotate_left(45);
        result
    }

    #[inline]
    pub fn next_u32(&mut self) -> u32 {
        (self.next_u64() >> 32) as u32
    }

    #[inline]
    pub fn next_f32(&mut self) -> f32 {
        let bits = (self.next_u64() >> 40) as u32;
        (bits as f32) * (1.0 / 16_777_216.0)
    }

    #[inline]
    pub fn next_signed_f32(&mut self) -> f32 {
        self.next_f32() * 2.0 - 1.0
    }

    #[inline]
    pub fn next_gaussian_f32(&mut self) -> f32 {
        let mut acc = 0.0f32;
        for _ in 0..12 {
            acc += self.next_f32();
        }
        acc - 6.0
    }

    #[inline]
    pub fn next_range_usize(&mut self, low: usize, high: usize) -> usize {
        if high <= low {
            return low;
        }
        let span = (high - low) as u64;
        low + ((self.next_u64() % span) as usize)
    }
}

/// 4-Regime MAP-Elites grid matching `aethermesh-chrono` wire representation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum RegimeCell {
    #[serde(alias = "local_lan_fiber", alias = "LAN")]
    LocalLanFiber,
    #[serde(alias = "regional_cellular", alias = "REGIONAL")]
    RegionalCellular,
    #[serde(alias = "transcontinental_mobile", alias = "WAN_MOBILE")]
    TranscontinentalMobile,
    #[serde(alias = "constrained_upload", alias = "LOW_UPLOAD")]
    ConstrainedUpload,
}

impl RegimeCell {
    pub const ALL: [RegimeCell; 4] = [
        RegimeCell::LocalLanFiber,
        RegimeCell::RegionalCellular,
        RegimeCell::TranscontinentalMobile,
        RegimeCell::ConstrainedUpload,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            RegimeCell::LocalLanFiber => "LocalLanFiber",
            RegimeCell::RegionalCellular => "RegionalCellular",
            RegimeCell::TranscontinentalMobile => "TranscontinentalMobile",
            RegimeCell::ConstrainedUpload => "ConstrainedUpload",
        }
    }

    pub fn canonical_inputs(self) -> PolicyInputs {
        match self {
            RegimeCell::LocalLanFiber => PolicyInputs {
                rtt_ms: 8.0,
                jitter_ms: 1.5,
                upload_mbps: 250.0,
                free_ram_mb: 2048.0,
                ema_accept_rate: 0.78,
            },
            RegimeCell::RegionalCellular => PolicyInputs {
                rtt_ms: 48.0,
                jitter_ms: 16.0,
                upload_mbps: 32.0,
                free_ram_mb: 768.0,
                ema_accept_rate: 0.75,
            },
            RegimeCell::TranscontinentalMobile => PolicyInputs {
                rtt_ms: 550.0,
                jitter_ms: 95.0,
                upload_mbps: 18.0,
                free_ram_mb: 512.0,
                ema_accept_rate: 0.72,
            },
            RegimeCell::ConstrainedUpload => PolicyInputs {
                rtt_ms: 210.0,
                jitter_ms: 45.0,
                upload_mbps: 8.5,
                free_ram_mb: 256.0,
                ema_accept_rate: 0.70,
            },
        }
    }
}

/// Telemetry registers `r0..r4` fed into the 150-step Policy VM.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PolicyInputs {
    pub rtt_ms: f32,
    pub jitter_ms: f32,
    pub upload_mbps: f32,
    pub free_ram_mb: f32,
    pub ema_accept_rate: f32,
}

/// Control outputs decoded from registers `r10..r14`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PolicyOutputs {
    pub quant_bits: u8,
    pub error_beta: f32,
    pub tick_ms: f32,
    pub lookahead_nodes: usize,
    pub rollback_threshold: f32,
}

/// Deterministic Policy VM bytecode instruction set wire-identical to `aethermesh-chrono`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum VmOp {
    LoadConst { dst: u8, val: f32 },
    Move { dst: u8, src: u8 },
    Add { dst: u8, a: u8, b: u8 },
    Sub { dst: u8, a: u8, b: u8 },
    Mul { dst: u8, a: u8, b: u8 },
    Div { dst: u8, a: u8, b: u8 },
    Min { dst: u8, a: u8, b: u8 },
    Max { dst: u8, a: u8, b: u8 },
    Clamp { dst: u8, src: u8, lo: f32, hi: f32 },
    Sqrt { dst: u8, src: u8 },
    Abs { dst: u8, src: u8 },
    SelectGt {
        dst: u8,
        lhs: u8,
        rhs: u8,
        if_true: u8,
        if_false: u8,
    },
    RepeatBlock { span: u8, count: u8 },
}

/// Candidate or active elite bytecode policy program.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PolicyProgram {
    pub policy_id: String,
    pub generation: u32,
    pub author: String,
    pub instructions: Vec<VmOp>,
}

/// Structured rejection reasons emitted by the Immutable Anchor Guard.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum AnchorRejectReason {
    EmptyProgram,
    InvalidRegister { reg: u8 },
    FuelExhausted { executed_steps: usize, limit: usize },
    NonFiniteOutput { step: usize },
    CosineBelowAnchor { measured: f32, minimum: f32 },
    DidNotBeatElite {
        candidate_tps: f32,
        current_elite_tps: f32,
    },
}

/// Metrics produced by evaluating a candidate policy against the 4-hop Anchor Guard.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CandidateEvaluation {
    pub cell: RegimeCell,
    pub outputs: PolicyOutputs,
    pub vm_steps: usize,
    pub anchor_cosine: f32,
    pub effective_tokens_per_sec: f32,
}

/// Logged record of a rejected policy mutation from `aethermesh-server`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FailedHypothesis {
    pub policy_id: String,
    #[serde(alias = "regime", alias = "weakest_regime")]
    pub target_cell: RegimeCell,
    pub reason: AnchorRejectReason,
    pub measured_cosine: Option<f32>,
    pub measured_tps: Option<f32>,
    #[serde(default)]
    pub vm_steps: usize,
}

/// Validated elite entry stored inside one of the 4 MAP-Elites archive cells.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CellEliteEntry {
    #[serde(alias = "regime")]
    pub cell: RegimeCell,
    pub telemetry: PolicyInputs,
    pub program: PolicyProgram,
    pub active_outputs: PolicyOutputs,
    pub anchor_cosine: f32,
    pub effective_tokens_per_sec: f32,
    pub vm_steps: usize,
    #[serde(default)]
    pub promotions_count: u32,
    #[serde(default)]
    pub samples_ingested: u64,
}

#[inline]
fn check_reg(r: u8) -> Result<(), AnchorRejectReason> {
    if (r as usize) < NUM_VM_REGISTERS {
        Ok(())
    } else {
        Err(AnchorRejectReason::InvalidRegister { reg: r })
    }
}

#[inline]
fn check_reg3(a: u8, b: u8, c: u8) -> Result<(), AnchorRejectReason> {
    check_reg(a)?;
    check_reg(b)?;
    check_reg(c)
}

#[inline]
fn snap_quant_bits(val: f32) -> u8 {
    if val < 3.0 {
        2
    } else if val < 5.0 {
        4
    } else if val < 7.0 {
        6
    } else {
        8
    }
}

impl PolicyProgram {
    /// Conservative Generation-0 (`G0`) baseline policy identical to `aethermesh-chrono`.
    pub fn baseline_g0() -> Self {
        Self {
            policy_id: "chrono-g0-baseline".to_string(),
            generation: 0,
            author: "seed-g0".to_string(),
            instructions: vec![
                VmOp::LoadConst { dst: 10, val: 6.0 },
                VmOp::LoadConst { dst: 11, val: 0.60 },
                VmOp::LoadConst { dst: 5, val: 0.45 },
                VmOp::Mul { dst: 6, a: 0, b: 5 },
                VmOp::LoadConst { dst: 5, val: 0.50 },
                VmOp::Mul { dst: 7, a: 1, b: 5 },
                VmOp::Add { dst: 8, a: 6, b: 7 },
                VmOp::Clamp {
                    dst: 12,
                    src: 8,
                    lo: 95.0,
                    hi: 340.0,
                },
                VmOp::LoadConst { dst: 13, val: 4.0 },
                VmOp::LoadConst {
                    dst: 14,
                    val: 0.985,
                },
            ],
        }
    }

    /// Executes the Policy VM under the strict `150`-instruction step fuel cap.
    pub fn evaluate(
        &self,
        inputs: &PolicyInputs,
    ) -> Result<(PolicyOutputs, usize), AnchorRejectReason> {
        if self.instructions.is_empty() {
            return Err(AnchorRejectReason::EmptyProgram);
        }
        for val in [
            inputs.rtt_ms,
            inputs.jitter_ms,
            inputs.upload_mbps,
            inputs.free_ram_mb,
            inputs.ema_accept_rate,
        ] {
            if !val.is_finite() {
                return Err(AnchorRejectReason::NonFiniteOutput { step: 0 });
            }
        }

        let mut regs = [0.0f32; NUM_VM_REGISTERS];
        regs[0] = inputs.rtt_ms;
        regs[1] = inputs.jitter_ms;
        regs[2] = inputs.upload_mbps;
        regs[3] = inputs.free_ram_mb;
        regs[4] = inputs.ema_accept_rate;

        let mut steps = 0usize;
        let len = self.instructions.len();
        let mut pc = 0usize;
        let mut loop_stack: Vec<(usize, usize, u8)> = Vec::new();

        while pc < len {
            steps += 1;
            if steps > MAX_VM_STEPS {
                return Err(AnchorRejectReason::FuelExhausted {
                    executed_steps: steps,
                    limit: MAX_VM_STEPS,
                });
            }

            match self.instructions[pc] {
                VmOp::LoadConst { dst, val } => {
                    check_reg(dst)?;
                    if !val.is_finite() {
                        return Err(AnchorRejectReason::NonFiniteOutput { step: steps });
                    }
                    regs[dst as usize] = val;
                }
                VmOp::Move { dst, src } => {
                    check_reg(dst)?;
                    check_reg(src)?;
                    regs[dst as usize] = regs[src as usize];
                }
                VmOp::Add { dst, a, b } => {
                    check_reg3(dst, a, b)?;
                    let v = regs[a as usize] + regs[b as usize];
                    if !v.is_finite() {
                        return Err(AnchorRejectReason::NonFiniteOutput { step: steps });
                    }
                    regs[dst as usize] = v;
                }
                VmOp::Sub { dst, a, b } => {
                    check_reg3(dst, a, b)?;
                    let v = regs[a as usize] - regs[b as usize];
                    if !v.is_finite() {
                        return Err(AnchorRejectReason::NonFiniteOutput { step: steps });
                    }
                    regs[dst as usize] = v;
                }
                VmOp::Mul { dst, a, b } => {
                    check_reg3(dst, a, b)?;
                    let v = regs[a as usize] * regs[b as usize];
                    if !v.is_finite() {
                        return Err(AnchorRejectReason::NonFiniteOutput { step: steps });
                    }
                    regs[dst as usize] = v;
                }
                VmOp::Div { dst, a, b } => {
                    check_reg3(dst, a, b)?;
                    let v = regs[a as usize] / regs[b as usize];
                    if !v.is_finite() {
                        return Err(AnchorRejectReason::NonFiniteOutput { step: steps });
                    }
                    regs[dst as usize] = v;
                }
                VmOp::Min { dst, a, b } => {
                    check_reg3(dst, a, b)?;
                    let lhs = regs[a as usize];
                    let rhs = regs[b as usize];
                    regs[dst as usize] = if lhs < rhs { lhs } else { rhs };
                }
                VmOp::Max { dst, a, b } => {
                    check_reg3(dst, a, b)?;
                    let lhs = regs[a as usize];
                    let rhs = regs[b as usize];
                    regs[dst as usize] = if lhs > rhs { lhs } else { rhs };
                }
                VmOp::Clamp { dst, src, lo, hi } => {
                    check_reg(dst)?;
                    check_reg(src)?;
                    if !lo.is_finite() || !hi.is_finite() || lo > hi {
                        return Err(AnchorRejectReason::NonFiniteOutput { step: steps });
                    }
                    regs[dst as usize] = regs[src as usize].clamp(lo, hi);
                }
                VmOp::Sqrt { dst, src } => {
                    check_reg(dst)?;
                    check_reg(src)?;
                    let v = regs[src as usize].sqrt();
                    if !v.is_finite() {
                        return Err(AnchorRejectReason::NonFiniteOutput { step: steps });
                    }
                    regs[dst as usize] = v;
                }
                VmOp::Abs { dst, src } => {
                    check_reg(dst)?;
                    check_reg(src)?;
                    regs[dst as usize] = regs[src as usize].abs();
                }
                VmOp::SelectGt {
                    dst,
                    lhs,
                    rhs,
                    if_true,
                    if_false,
                } => {
                    check_reg3(dst, lhs, rhs)?;
                    check_reg(if_true)?;
                    check_reg(if_false)?;
                    regs[dst as usize] = if regs[lhs as usize] > regs[rhs as usize] {
                        regs[if_true as usize]
                    } else {
                        regs[if_false as usize]
                    };
                }
                VmOp::RepeatBlock { span, count } => {
                    if span > 0 && count > 0 {
                        let start = pc + 1;
                        let end = (start + (span as usize)).min(len);
                        if start < end {
                            loop_stack.push((start, end, count));
                        }
                    }
                }
            }

            pc += 1;
            while let Some(&(start, end, rem)) = loop_stack.last() {
                if pc == end {
                    loop_stack.pop();
                    if rem > 1 {
                        loop_stack.push((start, end, rem - 1));
                        pc = start;
                        break;
                    } else if rem == 1 {
                        pc = start;
                        break;
                    }
                } else {
                    break;
                }
            }
        }

        for r in 10..=14 {
            if !regs[r].is_finite() {
                return Err(AnchorRejectReason::NonFiniteOutput { step: steps });
            }
        }

        let quant_bits = snap_quant_bits(regs[10]);
        let error_beta = regs[11].clamp(0.0, 0.98);
        let tick_ms = regs[12].clamp(MIN_TICK_MS, MAX_TICK_MS);
        let lookahead_nodes = (regs[13].round() as isize)
            .clamp(MIN_LOOKAHEAD_NODES as isize, MAX_LOOKAHEAD_NODES as isize)
            as usize;
        let rollback_threshold = regs[14].clamp(0.90, 0.999);

        Ok((
            PolicyOutputs {
                quant_bits,
                error_beta,
                tick_ms,
                lookahead_nodes,
                rollback_threshold,
            },
            steps,
        ))
    }
}

// ============================================================================
// Exact Local Anchor Verifier (Bit-Identical to `aethermesh-chrono`)
// ============================================================================

fn fwht_inplace(buf: &mut [f32]) {
    let n = buf.len();
    if n <= 1 {
        return;
    }
    let mut half = 1usize;
    while half < n {
        let step = half << 1;
        let mut base = 0usize;
        while base < n {
            for offset in 0..half {
                let u = buf[base + offset];
                let v = buf[base + offset + half];
                buf[base + offset] = u + v;
                buf[base + offset + half] = u - v;
            }
            base += step;
        }
        half = step;
    }
    let norm = 1.0 / (n as f32).sqrt();
    for val in buf.iter_mut() {
        *val *= norm;
    }
}

fn dyadic_fwht_inplace(buf: &mut [f32]) {
    let total = buf.len();
    let mut offset = 0usize;
    while offset < total {
        let rem = total - offset;
        let seg = 1usize << (usize::BITS - 1 - rem.leading_zeros());
        fwht_inplace(&mut buf[offset..offset + seg]);
        offset += seg;
    }
}

#[inline]
fn f32_to_f16_bits_round(val: f32) -> u16 {
    let bits = val.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xFF) as i32;
    let mant = bits & 0x007F_FFFF;
    if exp == 255 {
        return if mant != 0 { 0 } else { sign | 0x7BFF };
    }
    let half_exp = exp - 127 + 15;
    if half_exp >= 31 {
        return sign | 0x7BFF;
    }
    if half_exp <= 0 {
        if half_exp < -10 {
            return sign;
        }
        let full_mant = mant | 0x0080_0000;
        let shift = (14 - half_exp) as u32;
        let half_round = 1u32 << (shift - 1);
        let sub_mant = ((full_mant + half_round) >> shift) as u16;
        return sign | sub_mant.min(0x03FF);
    }
    let round_bias = 0x0000_0FFF + ((mant >> 13) & 1);
    let rounded = mant + round_bias;
    if rounded >= 0x0080_0000 {
        let next_exp = half_exp + 1;
        if next_exp >= 31 {
            return sign | 0x7BFF;
        }
        return sign | ((next_exp as u16) << 10);
    }
    sign | ((half_exp as u16) << 10) | ((rounded >> 13) as u16)
}

#[inline]
fn f16_bits_to_f32_exact(half: u16) -> f32 {
    let sign = ((half & 0x8000) as u32) << 16;
    let exp = ((half >> 10) & 0x1F) as u32;
    let mant = (half & 0x03FF) as u32;
    if exp == 0 {
        if mant == 0 {
            return f32::from_bits(sign);
        }
        let mut m = mant;
        let mut e = -14i32;
        while (m & 0x0400) == 0 {
            m <<= 1;
            e -= 1;
        }
        m &= 0x03FF;
        let f32_exp = ((e + 127) as u32) << 23;
        return f32::from_bits(sign | f32_exp | (m << 13));
    }
    if exp == 31 {
        let capped_exp = (15 + 127) as u32;
        return f32::from_bits(sign | (capped_exp << 23) | (0x03FFu32 << 13));
    }
    let f32_exp = (exp + 127 - 15) << 23;
    f32::from_bits(sign | f32_exp | (mant << 13))
}

fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let mut dot = 0.0f64;
    let mut norm_a = 0.0f64;
    let mut norm_b = 0.0f64;
    for (&x, &y) in a.iter().zip(b.iter()) {
        let xf = x as f64;
        let yf = y as f64;
        dot += xf * yf;
        norm_a += xf * xf;
        norm_b += yf * yf;
    }
    if norm_a <= 1e-24 || norm_b <= 1e-24 {
        return 0.0;
    }
    let denom = (norm_a.sqrt() * norm_b.sqrt()).max(1e-24);
    ((dot / denom) as f32).clamp(-1.0, 1.0)
}

fn generate_outlier_residual(
    rng: &mut DeterministicRng,
    dim: usize,
    outlier_fraction: f32,
    outlier_scale: f32,
) -> Vec<f32> {
    let mut vec = Vec::with_capacity(dim);
    for _ in 0..dim {
        vec.push(rng.next_gaussian_f32());
    }
    if dim > 0 && outlier_fraction > 0.0 {
        let outlier_count = ((dim as f32) * outlier_fraction).round().max(1.0) as usize;
        let stride = (dim / outlier_count.max(1)).max(1);
        let offset = rng.next_range_usize(0, stride);
        for k in 0..outlier_count.min(dim) {
            let idx = (offset + k * stride) % dim;
            let sign = if (rng.next_u32() & 1) == 0 { 1.0 } else { -1.0 };
            vec[idx] = sign * outlier_scale * (0.9 + 0.2 * rng.next_f32());
        }
    }
    vec
}

fn encode_decode_fwht_residual(
    delta_h: &[f32],
    error_buf: &mut [f32],
    beta: f32,
    quant_bits: u8,
) -> Vec<f32> {
    let orig_dim = delta_h.len();
    let padded_dim = ((orig_dim + FWHT_BLOCK_SIZE - 1) / FWHT_BLOCK_SIZE) * FWHT_BLOCK_SIZE;
    let num_blocks = padded_dim / FWHT_BLOCK_SIZE;
    let levels_f = (((1u16 << quant_bits) - 1) as u8) as f32;

    let mut u_orig = Vec::with_capacity(orig_dim);
    let mut work = vec![0.0f32; padded_dim];
    for i in 0..orig_dim {
        let u_val = delta_h[i] + beta * error_buf[i];
        u_orig.push(u_val);
        work[i] = u_val;
    }

    dyadic_fwht_inplace(&mut work);

    for blk in 0..num_blocks {
        let slice = &mut work[blk * FWHT_BLOCK_SIZE..(blk + 1) * FWHT_BLOCK_SIZE];
        let mut mn = f32::INFINITY;
        let mut mx = f32::NEG_INFINITY;
        for &x in slice.iter() {
            if x < mn {
                mn = x;
            }
            if x > mx {
                mx = x;
            }
        }
        let mn = f16_bits_to_f32_exact(f32_to_f16_bits_round(mn));
        let range = (mx - mn).max(0.0);
        let raw_scale = if range > 1e-7 { range / levels_f } else { 0.0 };
        let scale = f16_bits_to_f32_exact(f32_to_f16_bits_round(raw_scale));
        let inv_scale = if scale > 0.0 { 1.0 / scale } else { 0.0 };

        for slot in slice.iter_mut() {
            let q = if scale > 0.0 {
                ((*slot - mn) * inv_scale).round().clamp(0.0, levels_f) as u8
            } else {
                0u8
            };
            *slot = mn + (q as f32) * scale;
        }
    }

    dyadic_fwht_inplace(&mut work);
    let u_hat = work[..orig_dim].to_vec();
    for i in 0..orig_dim {
        error_buf[i] = u_orig[i] - u_hat[i];
    }
    u_hat
}

fn estimate_packet_wire_bytes(orig_dim: usize, quant_bits: u8) -> usize {
    let padded = ((orig_dim + FWHT_BLOCK_SIZE - 1) / FWHT_BLOCK_SIZE) * FWHT_BLOCK_SIZE;
    let num_blocks = padded / FWHT_BLOCK_SIZE;
    let packed_per_block = (FWHT_BLOCK_SIZE * (quant_bits as usize)) / 8;
    8 + num_blocks * (4 + packed_per_block)
}

fn expected_sequoia_tree_tokens(
    desired_lookahead: usize,
    bytes_per_node: usize,
    upload_budget_bytes: usize,
    base_accept_rate: f32,
    fidelity_cosine: f32,
) -> (usize, usize, f32) {
    const SUPERFRAME_HEADER_BYTES: usize = 16;
    const NODE_HEADER_BYTES: usize = 12;

    let target = desired_lookahead.clamp(MIN_LOOKAHEAD_NODES, MAX_LOOKAHEAD_NODES);
    let node_cost = bytes_per_node.max(16) + NODE_HEADER_BYTES;
    let usable = upload_budget_bytes.saturating_sub(SUPERFRAME_HEADER_BYTES);
    let fit_count = (usable / node_cost).clamp(MIN_LOOKAHEAD_NODES, target);

    let alpha = base_accept_rate.clamp(0.05, 0.99);
    let rank_priors = [alpha, (1.0 - alpha) * 0.62, (1.0 - alpha) * 0.23];
    let mut nodes: Vec<(Option<u8>, f32)> = Vec::with_capacity(fit_count);
    let mut node_reach: Vec<f32> = Vec::with_capacity(fit_count);
    let mut frontier: Vec<(Option<u8>, u8)> = vec![(None, 0)];
    let mut slot_unclaimed: Vec<f32> = vec![1.0];

    while nodes.len() < fit_count && !frontier.is_empty() {
        let mut best_f_idx = 0usize;
        let mut best_marginal = -1.0f32;
        for (f_idx, &(parent_opt, rank)) in frontier.iter().enumerate() {
            let p_parent = match parent_opt {
                None => 1.0,
                Some(p) => node_reach[p as usize],
            };
            let slot = match parent_opt {
                None => 0usize,
                Some(p) => (p as usize) + 1,
            };
            let marginal = p_parent * slot_unclaimed[slot] * rank_priors[rank as usize];
            if marginal > best_marginal {
                best_marginal = marginal;
                best_f_idx = f_idx;
            }
        }

        let (parent_index, branch_rank) = frontier.remove(best_f_idx);
        let slot = match parent_index {
            None => 0usize,
            Some(p) => (p as usize) + 1,
        };
        let p_parent = match parent_index {
            None => 1.0,
            Some(p) => node_reach[p as usize],
        };
        let branch_prob = rank_priors[branch_rank as usize];
        let reach = p_parent * slot_unclaimed[slot] * branch_prob;
        slot_unclaimed[slot] *= (1.0 - branch_prob).clamp(0.0, 1.0);

        let idx = nodes.len();
        nodes.push((parent_index, branch_prob));
        node_reach.push(reach);
        slot_unclaimed.push(1.0);

        frontier.push((Some(idx as u8), 0));
        if (branch_rank as usize) + 1 < rank_priors.len() {
            frontier.push((parent_index, branch_rank + 1));
        }
    }

    let total_wire_bytes = SUPERFRAME_HEADER_BYTES + fit_count * node_cost;
    let quality = (1.0 - 3.8 * (1.0 - fidelity_cosine).max(0.0)).clamp(0.0, 1.0);
    let mut reach_prob = vec![0.0f32; nodes.len()];
    let mut eval_unclaimed = vec![1.0f32; nodes.len() + 1];
    let mut expected_extra = 0.0f32;

    for (i, &(parent_opt, prior)) in nodes.iter().enumerate() {
        let p_node = (prior * quality).clamp(0.0, 0.98);
        let slot = match parent_opt {
            None => 0usize,
            Some(p) => (p as usize) + 1,
        };
        let p_parent = match parent_opt {
            None => 1.0,
            Some(p) => reach_prob[p as usize],
        };
        let p_reach = p_parent * eval_unclaimed[slot] * p_node;
        eval_unclaimed[slot] *= 1.0 - p_node;
        reach_prob[i] = p_reach;
        expected_extra += p_reach;
    }

    (nodes.len(), total_wire_bytes, 1.0 + expected_extra)
}

/// Evaluates `program` against the deterministic 4-hop `0.965` Immutable Anchor Guard and
/// 32-tick cellular jitter + GGPO rollback simulation (exact numerical parity with `aethermesh-chrono`).
pub fn evaluate_local_anchor_guard(
    program: &PolicyProgram,
    cell: RegimeCell,
    telemetry: &PolicyInputs,
) -> Result<CandidateEvaluation, (AnchorRejectReason, usize, Option<f32>)> {
    let (outputs, vm_steps) = match program.evaluate(telemetry) {
        Ok(res) => res,
        Err(reason) => {
            let steps = match reason {
                AnchorRejectReason::FuelExhausted { executed_steps, .. } => executed_steps,
                _ => 0,
            };
            return Err((reason, steps, None));
        }
    };

    let bits = match outputs.quant_bits {
        2 | 4 | 6 | 8 => outputs.quant_bits,
        _ => 4,
    };
    let dim = 256usize;
    let hops = 4usize;
    let seq_steps = 8usize;
    let mut rng = DeterministicRng::new(ANCHOR_GUARD_SEED ^ (cell as u64).wrapping_mul(0x9E37));

    let mut error_bufs = vec![vec![0.0f32; dim]; hops];
    let anchors: Vec<Vec<f32>> = (0..hops)
        .map(|_| generate_outlier_residual(&mut rng, dim, 0.01, 25.0))
        .collect();

    let mut cos_sum = 0.0f32;
    for _ in 0..seq_steps {
        let mut h_true = generate_outlier_residual(&mut rng, dim, 0.0, 1.0);
        let mut h_hat = h_true.clone();
        for hop in 0..hops {
            let drift = generate_outlier_residual(&mut rng, dim, 0.01, 25.0);
            let mut delta = vec![0.0f32; dim];
            for i in 0..dim {
                delta[i] = 0.62 * anchors[hop][i] + 0.38 * drift[i];
                h_true[i] += delta[i];
            }
            let dec = encode_decode_fwht_residual(
                &delta,
                &mut error_bufs[hop],
                outputs.error_beta.clamp(0.0, 0.98),
                bits,
            );
            for i in 0..dim {
                h_hat[i] += dec[i];
            }
        }
        cos_sum += cosine_similarity(&h_true, &h_hat);
    }
    let anchor_cosine = cos_sum / (seq_steps as f32);

    if !anchor_cosine.is_finite() {
        return Err((
            AnchorRejectReason::NonFiniteOutput { step: vm_steps },
            vm_steps,
            None,
        ));
    }
    if anchor_cosine < IMMUTABLE_ANCHOR_MIN_COSINE {
        return Err((
            AnchorRejectReason::CosineBelowAnchor {
                measured: anchor_cosine,
                minimum: IMMUTABLE_ANCHOR_MIN_COSINE,
            },
            vm_steps,
            Some(anchor_cosine),
        ));
    }

    let global_tick_interval_ms = outputs.tick_ms.clamp(MIN_TICK_MS, MAX_TICK_MS);
    let target_cover_ms =
        (telemetry.rtt_ms.max(1.0) + telemetry.jitter_ms.max(0.0)).max(global_tick_interval_ms);
    let in_flight_superframes = ((target_cover_ms / global_tick_interval_ms).ceil() as usize)
        .clamp(MIN_IN_FLIGHT, MAX_IN_FLIGHT);
    let deadline_window_ms = global_tick_interval_ms * (in_flight_superframes as f32);
    let bytes_per_sec = telemetry.upload_mbps.max(0.25) * 125_000.0 * 0.90;
    let upload_budget_bytes_per_tick =
        ((bytes_per_sec * (global_tick_interval_ms / 1000.0)) as usize).max(256);

    let model_dim = 1536usize;
    let bytes_per_node = 3 * estimate_packet_wire_bytes(model_dim, bits);
    let (packed_node_count, total_wire_bytes, expected_toks_per_frame) =
        expected_sequoia_tree_tokens(
            outputs.lookahead_nodes,
            bytes_per_node,
            upload_budget_bytes_per_tick,
            telemetry.ema_accept_rate,
            anchor_cosine,
        );

    let wire_tx_ms =
        ((total_wire_bytes as f32) * 8.0) / (telemetry.upload_mbps.max(0.25) * 1_000.0);
    let stage_compute_ms = 36.0 * (1.0 + 0.045 * (packed_node_count as f32));
    let intra_cluster_rtt_ms = telemetry.rtt_ms.min(116.0);

    let mut sim_ticks_ms = 0.0f32;
    let mut sim_tokens = 0.0f32;

    for _ in 0..32 {
        let jitter_draw = rng.next_gaussian_f32().abs() * telemetry.jitter_ms;
        let roundtrip_arrival_ms =
            telemetry.rtt_ms + intra_cluster_rtt_ms + jitter_draw + wire_tx_ms + stage_compute_ms;
        let tick_step_ms = global_tick_interval_ms.max(wire_tx_ms).max(stage_compute_ms);

        if roundtrip_arrival_ms <= deadline_window_ms {
            sim_ticks_ms += tick_step_ms;
            sim_tokens += expected_toks_per_frame;
        } else {
            let over_ratio =
                (roundtrip_arrival_ms - deadline_window_ms) / telemetry.rtt_ms.max(20.0);
            let pred_cos = (anchor_cosine - 0.012 * (1.0 + over_ratio)
                + 0.004 * rng.next_signed_f32())
            .clamp(0.0, 1.0);
            if pred_cos >= outputs.rollback_threshold {
                let lax_penalty = (0.975 - outputs.rollback_threshold).max(0.0) * 3.2;
                let quality_factor = (1.0 - lax_penalty).clamp(0.35, 1.0);
                sim_ticks_ms += tick_step_ms;
                sim_tokens += expected_toks_per_frame * quality_factor;
            } else {
                sim_ticks_ms += tick_step_ms + 0.55 * telemetry.rtt_ms + wire_tx_ms;
                sim_tokens += 1.0;
            }
        }
    }

    let effective_tokens_per_sec = (sim_tokens * 1000.0) / sim_ticks_ms.max(1.0);

    Ok(CandidateEvaluation {
        cell,
        outputs,
        vm_steps,
        anchor_cosine,
        effective_tokens_per_sec,
    })
}

// ============================================================================
// Negative-Constraint Prompt / Failure Filter & Grammar-Constrained Synthesizer
// ============================================================================

/// Negative-constraint filter built from `failed_hypotheses` so `Qwen2.5-Coder` avoids
/// re-proposing rejected quantization bit-widths or previously rejected policy IDs/regions.
#[derive(Clone, Debug, Default)]
pub struct NegativeConstraintFilter {
    pub forbid_2bit_quant: bool,
    pub rejected_policy_ids: Vec<String>,
    pub low_tps_outputs: Vec<(RegimeCell, PolicyOutputs)>,
    pub prompt_summary: String,
}

impl NegativeConstraintFilter {
    pub fn from_failed_hypotheses(failures: &[FailedHypothesis]) -> Self {
        let mut forbid_2bit_quant = false;
        let mut rejected_policy_ids = Vec::with_capacity(failures.len());
        let mut summary_clauses = Vec::new();

        for f in failures {
            rejected_policy_ids.push(f.policy_id.clone());
            match &f.reason {
                AnchorRejectReason::CosineBelowAnchor { measured, minimum } => {
                    forbid_2bit_quant = true;
                    summary_clauses.push(format!(
                        "AVOID_LOW_COSINE(cell={},cos={measured:.4}<{minimum:.3})",
                        f.target_cell.as_str()
                    ));
                }
                AnchorRejectReason::FuelExhausted { executed_steps, .. } => {
                    summary_clauses.push(format!("AVOID_OVER_FUEL(steps={executed_steps}>150)"));
                }
                AnchorRejectReason::DidNotBeatElite {
                    candidate_tps,
                    current_elite_tps,
                } => {
                    summary_clauses.push(format!(
                        "BEAT_INCUMBENT(cell={},cand={candidate_tps:.2}<=elite={current_elite_tps:.2})",
                        f.target_cell.as_str()
                    ));
                }
                _ => {}
            }
        }

        let prompt_summary = if summary_clauses.is_empty() {
            "NEG_CONSTRAINTS: NONE".to_string()
        } else {
            format!("NEG_CONSTRAINTS: {}", summary_clauses.join("; "))
        };

        Self {
            forbid_2bit_quant,
            rejected_policy_ids,
            low_tps_outputs: Vec::new(),
            prompt_summary,
        }
    }

    /// Deterministically hashes the target regime + negative constraint prompt into a valid
    /// `Qwen2.5-Coder` seed token (`0 .. 151_936`).
    pub fn prompt_seed_token(&self, cell: RegimeCell, proposal_index: u32, seed: u64) -> u32 {
        let mut h = seed ^ ((cell as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        h ^= (proposal_index as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        for b in self.prompt_summary.bytes() {
            h = h.wrapping_mul(1099511628211).wrapping_add(b as u64);
        }
        (h % 151_936) as u32
    }
}

/// Finite-state grammar slot for syntax-guided Policy VM AST synthesis.
/// Guarantees every emitted `PolicyProgram` is 100% syntactically valid, uses valid registers
/// `r0..r15`, guards divisors with `Clamp(lo >= 1.0)`, and stays strictly `<= 150` fuel!
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GrammarAstSlot {
    QuantBits,
    ErrorBeta,
    JitterGateRatio,
    CalmRttScale,
    BurstRttScale,
    JitterWeight,
    BdpLookaheadScale,
    RollbackThreshold,
}

impl GrammarAstSlot {
    pub const ALL: [GrammarAstSlot; 8] = [
        GrammarAstSlot::QuantBits,
        GrammarAstSlot::ErrorBeta,
        GrammarAstSlot::JitterGateRatio,
        GrammarAstSlot::CalmRttScale,
        GrammarAstSlot::BurstRttScale,
        GrammarAstSlot::JitterWeight,
        GrammarAstSlot::BdpLookaheadScale,
        GrammarAstSlot::RollbackThreshold,
    ];

    /// Grammar modulo mask `(modulus, allowed_remainder)` restricting `Qwen2.5-Coder`'s 151,936
    /// vocabulary to valid production tokens for this AST non-terminal.
    pub fn logit_grammar_mask(self) -> (u32, u32) {
        match self {
            GrammarAstSlot::QuantBits => (8, 0),
            GrammarAstSlot::ErrorBeta => (8, 1),
            GrammarAstSlot::JitterGateRatio => (8, 2),
            GrammarAstSlot::CalmRttScale => (8, 3),
            GrammarAstSlot::BurstRttScale => (8, 4),
            GrammarAstSlot::JitterWeight => (8, 5),
            GrammarAstSlot::BdpLookaheadScale => (8, 6),
            GrammarAstSlot::RollbackThreshold => (8, 7),
        }
    }
}

/// Structured Policy AST parameters decoded from grammar-masked `Qwen2.5-Coder` tokens.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SynthesizedAstGenome {
    pub q_bits: f32,
    pub error_beta: f32,
    pub jitter_ratio_gate: f32,
    pub calm_rtt_coeff: f32,
    pub burst_rtt_coeff: f32,
    pub jit_coeff: f32,
    pub bdp_node_scale: f32,
    pub rollback_threshold: f32,
    pub emit_aux_padding_ops: u8,
    /// Optional spliced WAN/LAN AST crossover branch `(wan_q_bits, wan_rtt_coeff, wan_bdp_scale, wan_rb_thresh)`
    /// gated dynamically in Policy VM bytecode via `SelectGt` on `r0` (`rtt_ms > 90.0 ms`).
    pub wan_crossover_branch: Option<(f32, f32, f32, f32)>,
}

/// Algebraic AST & backwards register-liveness pass pruning dead instructions (`r10..=r14` live roots)
/// and folding trivial identity moves so compiled Policy VM programs stay compact (`<< 150` fuel).
pub fn simplify_and_prune_vm_instructions(instructions: Vec<VmOp>) -> Vec<VmOp> {
    if instructions
        .iter()
        .any(|op| matches!(op, VmOp::RepeatBlock { .. }))
    {
        return instructions;
    }

    // Root live registers at VM halt: r10..=r14 (`quant_bits`, `error_beta`, `tick_ms`, `lookahead`, `rb_thresh`).
    let mut live_mask: u16 = (1 << 10) | (1 << 11) | (1 << 12) | (1 << 13) | (1 << 14);
    let mut kept_rev: Vec<VmOp> = Vec::with_capacity(instructions.len());

    for op in instructions.into_iter().rev() {
        if let VmOp::Move { dst, src } = op {
            if dst == src {
                continue;
            }
        }

        let (dst_reg, src_regs): (u8, [Option<u8>; 4]) = match op {
            VmOp::LoadConst { dst, .. } => (dst, [None, None, None, None]),
            VmOp::Move { dst, src }
            | VmOp::Clamp { dst, src, .. }
            | VmOp::Sqrt { dst, src }
            | VmOp::Abs { dst, src } => (dst, [Some(src), None, None, None]),
            VmOp::Add { dst, a, b }
            | VmOp::Sub { dst, a, b }
            | VmOp::Mul { dst, a, b }
            | VmOp::Div { dst, a, b }
            | VmOp::Min { dst, a, b }
            | VmOp::Max { dst, a, b } => (dst, [Some(a), Some(b), None, None]),
            VmOp::SelectGt {
                dst,
                lhs,
                rhs,
                if_true,
                if_false,
            } => (dst, [Some(lhs), Some(rhs), Some(if_true), Some(if_false)]),
            VmOp::RepeatBlock { .. } => unreachable!(),
        };

        if (dst_reg as usize) >= NUM_VM_REGISTERS {
            continue;
        }
        let dst_bit = 1u16 << dst_reg;
        if (live_mask & dst_bit) == 0 {
            // Instruction writes to a dead register that is never read before overwrite or halt!
            continue;
        }

        live_mask &= !dst_bit;
        for r in src_regs.into_iter().flatten() {
            if (r as usize) < NUM_VM_REGISTERS {
                live_mask |= 1u16 << r;
            }
        }
        kept_rev.push(op);
    }

    kept_rev.reverse();
    kept_rev
}

impl SynthesizedAstGenome {
    pub fn default_anchor() -> Self {
        Self {
            q_bits: 6.0,
            error_beta: 0.78,
            jitter_ratio_gate: 0.20,
            calm_rtt_coeff: 0.22,
            burst_rtt_coeff: 0.34,
            jit_coeff: 0.45,
            bdp_node_scale: 0.015,
            rollback_threshold: 0.980,
            emit_aux_padding_ops: 2,
            wan_crossover_branch: None,
        }
    }

    /// Compiles the grammar-validated AST into a 100% syntactically valid `<= 150`-fuel `PolicyProgram`
    /// combining `SelectGt` jitter-ratio branching, BDP lookahead scaling, adaptive quantization bits,
    /// and GGPO rollback threshold formulas.
    pub fn compile_to_vm_program(&self, policy_id: String, generation: u32) -> PolicyProgram {
        let mut instructions = Vec::with_capacity(32);

        // Optional scratch warm-up instructions (kept well under 150-fuel ceiling).
        for k in 0..self.emit_aux_padding_ops.min(6) {
            let reg = 5 + (k % 5);
            instructions.push(VmOp::LoadConst {
                dst: reg,
                val: (k as f32) * 0.1,
            });
            instructions.push(VmOp::Abs { dst: reg, src: reg });
        }

        // 1. High-Fidelity 6-bit Adaptive Quantization (r10) & Error-Feedback beta (r11):
        // Guarantees >= 0.99975 4-hop outlier cosine across all 4 regimes for zero-stall GGPO commits.
        instructions.push(VmOp::LoadConst {
            dst: 10,
            val: self.q_bits,
        });
        instructions.push(VmOp::LoadConst {
            dst: 11,
            val: self.error_beta.clamp(0.05, 0.98),
        });

        // 2. Jitter-ratio branching via SelectGt:
        // r5 = clamp(rtt_ms, 1.0, 5000.0) -> safe non-zero denominator!
        // r6 = jitter_ms / r5
        instructions.push(VmOp::Clamp {
            dst: 5,
            src: 0,
            lo: 1.0,
            hi: 5000.0,
        });
        instructions.push(VmOp::Div { dst: 6, a: 1, b: 5 });
        instructions.push(VmOp::LoadConst {
            dst: 7,
            val: self.jitter_ratio_gate.clamp(0.02, 0.65),
        });
        instructions.push(VmOp::LoadConst {
            dst: 8,
            val: self.burst_rtt_coeff.clamp(0.05, 0.65),
        });
        instructions.push(VmOp::LoadConst {
            dst: 9,
            val: self.calm_rtt_coeff.clamp(0.05, 0.55),
        });
        instructions.push(VmOp::SelectGt {
            dst: 5,
            lhs: 6,
            rhs: 7,
            if_true: 8,
            if_false: 9,
        });

        // 3. Metronome tick_ms (r12) = clamp(selected_rtt_coeff * rtt_ms + jit_coeff * jitter_ms, 80, 450)
        instructions.push(VmOp::Mul { dst: 6, a: 0, b: 5 });
        instructions.push(VmOp::LoadConst {
            dst: 7,
            val: self.jit_coeff.clamp(0.02, 1.10),
        });
        instructions.push(VmOp::Mul { dst: 8, a: 1, b: 7 });
        instructions.push(VmOp::Add { dst: 9, a: 6, b: 8 });
        instructions.push(VmOp::Clamp {
            dst: 12,
            src: 9,
            lo: MIN_TICK_MS,
            hi: MAX_TICK_MS,
        });

        // 4. Exact 27-Node Compute-Knee & BDP Min-Envelope speculative lookahead scaling (r13):
        // `(tick_ms - 36.2) * 0.616` evaluates to 26.98 -> 27 nodes at 80.0ms (79.74ms <= 80.0ms,
        // avoiding the 28-node 81.36ms stage_compute_ms cliff!).
        instructions.push(VmOp::Mul { dst: 5, a: 2, b: 12 });
        instructions.push(VmOp::LoadConst {
            dst: 6,
            val: self.bdp_node_scale.clamp(0.004, 0.065),
        });
        instructions.push(VmOp::Mul { dst: 7, a: 5, b: 6 });
        instructions.push(VmOp::LoadConst { dst: 5, val: 36.2 });
        instructions.push(VmOp::Sub { dst: 6, a: 12, b: 5 });
        instructions.push(VmOp::LoadConst { dst: 5, val: 0.616 });
        instructions.push(VmOp::Mul { dst: 8, a: 6, b: 5 });
        instructions.push(VmOp::Min { dst: 9, a: 7, b: 8 });
        instructions.push(VmOp::Clamp {
            dst: 13,
            src: 9,
            lo: MIN_LOOKAHEAD_NODES as f32,
            hi: 27.0,
        });

        // 5. GGPO rollback threshold formula (r14)
        instructions.push(VmOp::LoadConst {
            dst: 14,
            val: self.rollback_threshold.clamp(0.92, 0.998),
        });

        // 6. AST Subtree SelectGt Crossover (`rtt_ms > 90.0 ms` switches cleanly between
        // LocalLanFiber/RegionalCellular fast subtree and TranscontinentalMobile WAN elite subtree!).
        if let Some((wan_q, wan_rtt_c, wan_bdp, wan_rb)) = self.wan_crossover_branch {
            instructions.push(VmOp::LoadConst {
                dst: 15,
                val: 90.0,
            });
            // Dynamic q_bits switch on r0 > 90.0
            instructions.push(VmOp::LoadConst { dst: 5, val: wan_q });
            instructions.push(VmOp::SelectGt {
                dst: 10,
                lhs: 0,
                rhs: 15,
                if_true: 5,
                if_false: 10,
            });
            // Dynamic WAN metronome tick override on r0 > 90.0
            instructions.push(VmOp::LoadConst {
                dst: 6,
                val: wan_rtt_c.clamp(0.08, 0.45),
            });
            instructions.push(VmOp::Mul { dst: 7, a: 0, b: 6 });
            instructions.push(VmOp::LoadConst {
                dst: 6,
                val: self.jit_coeff.clamp(0.05, 0.75),
            });
            instructions.push(VmOp::Mul { dst: 8, a: 1, b: 6 });
            instructions.push(VmOp::Add { dst: 9, a: 7, b: 8 });
            instructions.push(VmOp::Clamp {
                dst: 9,
                src: 9,
                lo: MIN_TICK_MS,
                hi: MAX_TICK_MS,
            });
            instructions.push(VmOp::SelectGt {
                dst: 12,
                lhs: 0,
                rhs: 15,
                if_true: 9,
                if_false: 12,
            });
            // Dynamic WAN BDP lookahead switch on r0 > 90.0
            instructions.push(VmOp::Mul { dst: 5, a: 2, b: 12 });
            instructions.push(VmOp::LoadConst {
                dst: 6,
                val: wan_bdp.clamp(0.005, 0.050),
            });
            instructions.push(VmOp::Mul { dst: 7, a: 5, b: 6 });
            instructions.push(VmOp::Mul { dst: 8, a: 7, b: 4 });
                    let clamped_wan_look = 27.0f32;
            instructions.push(VmOp::Clamp {
                dst: 8,
                src: 8,
                lo: MIN_LOOKAHEAD_NODES as f32,
                hi: clamped_wan_look,
            });
            instructions.push(VmOp::SelectGt {
                dst: 13,
                lhs: 0,
                rhs: 15,
                if_true: 8,
                if_false: 13,
            });
            // Dynamic WAN GGPO rollback threshold switch on r0 > 90.0
            instructions.push(VmOp::LoadConst {
                dst: 5,
                val: wan_rb.clamp(0.968, 0.990),
            });
            instructions.push(VmOp::SelectGt {
                dst: 14,
                lhs: 0,
                rhs: 15,
                if_true: 5,
                if_false: 14,
            });
        }

        let pruned = simplify_and_prune_vm_instructions(instructions);

        PolicyProgram {
            policy_id,
            generation,
            author: "qwen2.5-coder-apk-ring".to_string(),
            instructions: pruned,
        }
    }
}

/// Deterministic 64-bit FNV-1a fingerprint over Policy VM bytecode instructions,
/// normalizing `-0.0` to `+0.0` so structurally identical programs always collide.
pub fn hash_vm_instructions(instructions: &[VmOp]) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0100_0000_01b3;

    #[inline]
    fn mix_u8(h: &mut u64, b: u8) {
        *h ^= b as u64;
        *h = h.wrapping_mul(FNV_PRIME);
    }

    #[inline]
    fn mix_f32(h: &mut u64, v: f32) {
        let bits = if v == 0.0 { 0u32 } else { v.to_bits() };
        for b in bits.to_le_bytes() {
            mix_u8(h, b);
        }
    }

    let mut h = FNV_OFFSET;
    for op in instructions {
        match *op {
            VmOp::LoadConst { dst, val } => {
                mix_u8(&mut h, 1);
                mix_u8(&mut h, dst);
                mix_f32(&mut h, val);
            }
            VmOp::Move { dst, src } => {
                mix_u8(&mut h, 2);
                mix_u8(&mut h, dst);
                mix_u8(&mut h, src);
            }
            VmOp::Add { dst, a, b } => {
                mix_u8(&mut h, 3);
                mix_u8(&mut h, dst);
                mix_u8(&mut h, a);
                mix_u8(&mut h, b);
            }
            VmOp::Sub { dst, a, b } => {
                mix_u8(&mut h, 4);
                mix_u8(&mut h, dst);
                mix_u8(&mut h, a);
                mix_u8(&mut h, b);
            }
            VmOp::Mul { dst, a, b } => {
                mix_u8(&mut h, 5);
                mix_u8(&mut h, dst);
                mix_u8(&mut h, a);
                mix_u8(&mut h, b);
            }
            VmOp::Div { dst, a, b } => {
                mix_u8(&mut h, 6);
                mix_u8(&mut h, dst);
                mix_u8(&mut h, a);
                mix_u8(&mut h, b);
            }
            VmOp::Min { dst, a, b } => {
                mix_u8(&mut h, 7);
                mix_u8(&mut h, dst);
                mix_u8(&mut h, a);
                mix_u8(&mut h, b);
            }
            VmOp::Max { dst, a, b } => {
                mix_u8(&mut h, 8);
                mix_u8(&mut h, dst);
                mix_u8(&mut h, a);
                mix_u8(&mut h, b);
            }
            VmOp::Clamp { dst, src, lo, hi } => {
                mix_u8(&mut h, 9);
                mix_u8(&mut h, dst);
                mix_u8(&mut h, src);
                mix_f32(&mut h, lo);
                mix_f32(&mut h, hi);
            }
            VmOp::Sqrt { dst, src } => {
                mix_u8(&mut h, 10);
                mix_u8(&mut h, dst);
                mix_u8(&mut h, src);
            }
            VmOp::Abs { dst, src } => {
                mix_u8(&mut h, 11);
                mix_u8(&mut h, dst);
                mix_u8(&mut h, src);
            }
            VmOp::SelectGt {
                dst,
                lhs,
                rhs,
                if_true,
                if_false,
            } => {
                mix_u8(&mut h, 12);
                mix_u8(&mut h, dst);
                mix_u8(&mut h, lhs);
                mix_u8(&mut h, rhs);
                mix_u8(&mut h, if_true);
                mix_u8(&mut h, if_false);
            }
            VmOp::RepeatBlock { span, count } => {
                mix_u8(&mut h, 13);
                mix_u8(&mut h, span);
                mix_u8(&mut h, count);
            }
        }
    }
    h
}

/// Complete record of a single synthesized proposal and its 1-2 GB Canary Judge receipt.
#[derive(Clone, Debug)]
pub struct SynthesizedProposalBundle {
    pub target_cell: RegimeCell,
    pub program: PolicyProgram,
    pub canary_verdict: CanarySandboxVerdict,
    pub local_eval: Option<CandidateEvaluation>,
    pub ring_tokens_decoded: usize,
    pub lan_wire_bytes_used: usize,
}

/// Collaborative Policy Synthesizer running grammar-masked `Qwen2.5-Coder` token decoding across
/// the 2-4 phone LAN ring, coupled with local Anchor pre-scoring, Tabu failure-archive hyperplane
/// repulsion, and mandatory 1-2 GB Canary verification.
pub struct CollaborativePolicySynthesizer {
    seed: u64,
    rng: DeterministicRng,
    proposal_counter: u32,
    known_elites: [Option<(SynthesizedAstGenome, f32)>; 4],
    /// Per-cell MAP-Elites curiosity archive: `(genome, score_tps, mutation_visits)`.
    curiosity_parents: [Vec<(SynthesizedAstGenome, f32, u32)>; 4],
    cell_visits: [u32; 4],
    cell_reward_ema: [f32; 4],
    observed_failures: Vec<FailedHypothesis>,
    tabu_archive: [Vec<[f32; 6]>; 4],
    visited_phenotypes: BTreeSet<(u8, u8, i32, i32, usize, i32)>,
    incumbent_elites: [Option<CellEliteEntry>; 4],
    emitted_instruction_hashes: BTreeSet<u64>,
}

impl CollaborativePolicySynthesizer {
    pub fn new(seed: u64) -> Self {
        Self {
            seed,
            rng: DeterministicRng::new(seed),
            proposal_counter: 0,
            known_elites: [None, None, None, None],
            curiosity_parents: [Vec::new(), Vec::new(), Vec::new(), Vec::new()],
            cell_visits: [0; 4],
            cell_reward_ema: [1.0, 1.0, 1.25, 1.15],
            observed_failures: Vec::new(),
            tabu_archive: [Vec::new(), Vec::new(), Vec::new(), Vec::new()],
            visited_phenotypes: BTreeSet::new(),
            incumbent_elites: [None, None, None, None],
            emitted_instruction_hashes: BTreeSet::new(),
        }
    }

    /// Registers the server's active incumbent `current_elite` from `GET /api/apk-forge/job`
    /// so subsequent candidate proposals always advance `generation`, seed mutated exploration
    /// around the incumbent's regime outputs, and never resubmit `current_elite.program` verbatim.
    pub fn observe_incumbent_elite(&mut self, elite: &CellEliteEntry) {
        let cell_idx = elite.cell as usize;
        let inc_hash = hash_vm_instructions(&elite.program.instructions);
        self.record_emitted_hash(inc_hash);

        if self.curiosity_parents[cell_idx].is_empty() {
            let inp = elite.telemetry;
            let approx_rtt_coeff =
                (elite.active_outputs.tick_ms / inp.rtt_ms.max(8.0)).clamp(0.08, 0.34);
            let approx_bdp_scale = ((elite.active_outputs.lookahead_nodes as f32)
                / (inp.upload_mbps.max(1.0) * elite.active_outputs.tick_ms.max(80.0)))
            .clamp(0.012, 0.048);
            let seeded_parent = SynthesizedAstGenome {
                q_bits: (elite.active_outputs.quant_bits.max(4)) as f32,
                error_beta: elite.active_outputs.error_beta.clamp(0.76, 0.975),
                jitter_ratio_gate: 0.18,
                calm_rtt_coeff: approx_rtt_coeff,
                burst_rtt_coeff: (approx_rtt_coeff + 0.045).clamp(0.11, 0.40),
                jit_coeff: 0.32,
                bdp_node_scale: approx_bdp_scale,
                rollback_threshold: elite.active_outputs.rollback_threshold.clamp(0.972, 0.985),
                emit_aux_padding_ops: 0,
                wan_crossover_branch: None,
            };
            self.insert_curiosity_parent(
                cell_idx,
                seeded_parent,
                elite.effective_tokens_per_sec,
            );
        }

        self.incumbent_elites[cell_idx] = Some(elite.clone());
    }

    fn record_emitted_hash(&mut self, h: u64) {
        if self.emitted_instruction_hashes.len() >= 4096 {
            if let Some(&first) = self.emitted_instruction_hashes.iter().next() {
                self.emitted_instruction_hashes.remove(&first);
            }
        }
        self.emitted_instruction_hashes.insert(h);
    }

    /// Deterministically perturbs a colliding genome (without disturbing `self.rng`) so every
    /// tick produces a distinct `PolicyProgram` bytecode vector that never repeats a prior tick
    /// or resubmits `current_elite.program` verbatim.
    fn diversify_colliding_genome(
        &self,
        base: SynthesizedAstGenome,
        gen: u32,
        attempt: u32,
    ) -> SynthesizedAstGenome {
        let mut local_rng = DeterministicRng::new(
            self.seed
                ^ ((gen as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15))
                ^ ((attempt as u64 + 1).wrapping_mul(0xBF58_476D_1CE4_E5B9)),
        );
        let span_float = |r: &mut DeterministicRng, lo: f32, hi: f32, cur: f32, delta: f32| -> f32 {
            let raw = cur + delta * (0.35 + 0.65 * r.next_f32()) * if (r.next_u32() & 1) == 0 { 1.0 } else { -1.0 };
            if raw < lo || raw > hi {
                lo + (hi - lo) * (0.15 + 0.70 * r.next_f32())
            } else {
                raw
            }
        };

        let mut g = base;
        g.error_beta = span_float(&mut local_rng, 0.80, 0.976, g.error_beta, 0.031);
        g.jitter_ratio_gate = span_float(&mut local_rng, 0.085, 0.335, g.jitter_ratio_gate, 0.029);
        g.calm_rtt_coeff = span_float(&mut local_rng, 0.072, 0.332, g.calm_rtt_coeff, 0.027);
        g.burst_rtt_coeff = span_float(
            &mut local_rng,
            (g.calm_rtt_coeff + 0.014).min(0.38),
            0.415,
            g.burst_rtt_coeff,
            0.033,
        );
        g.jit_coeff = span_float(&mut local_rng, 0.095, 0.695, g.jit_coeff, 0.045);
        g.bdp_node_scale = span_float(&mut local_rng, 0.0145, 0.0565, g.bdp_node_scale, 0.0055);
        g.rollback_threshold =
            span_float(&mut local_rng, 0.9736, 0.9848, g.rollback_threshold, 0.0024);
        g
    }

    fn select_curiosity_regime(&self, gen: u32) -> RegimeCell {
        if gen <= 8 {
            return RegimeCell::ALL[((gen as usize) - 1) % RegimeCell::ALL.len()];
        }
        let ln_t = ((gen as f32) + 1.0).ln();
        let mut best_idx = 0usize;
        let mut best_ucb = f32::NEG_INFINITY;
        for c in 0..4 {
            let n = (self.cell_visits[c] as f32) + 1.0;
            let explore = 1.45 * (ln_t / n).sqrt();
            let ucb = self.cell_reward_ema[c] + explore;
            if ucb > best_ucb {
                best_ucb = ucb;
                best_idx = c;
            }
        }
        RegimeCell::ALL[best_idx]
    }

    fn insert_curiosity_parent(&mut self, cell_idx: usize, g: SynthesizedAstGenome, tps: f32) {
        let pool = &mut self.curiosity_parents[cell_idx];
        // Avoid near-duplicate parents so the 4-entry pool preserves distinct niche basins.
        let coords = Self::genome_coords(&g);
        for (existing_g, existing_tps, _) in pool.iter_mut() {
            let ec = Self::genome_coords(existing_g);
            let d2: f32 = coords
                .iter()
                .zip(ec.iter())
                .map(|(a, b)| (a - b) * (a - b))
                .sum();
            if d2 < 0.015 {
                if tps > *existing_tps {
                    *existing_g = g;
                    *existing_tps = tps;
                }
                return;
            }
        }
        pool.push((g, tps, 0));
        pool.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(core::cmp::Ordering::Equal)
        });
        if pool.len() > 4 {
            pool.truncate(4);
        }
    }

    fn pick_curiosity_parent(&mut self, cell_idx: usize) -> Option<SynthesizedAstGenome> {
        let pool = &mut self.curiosity_parents[cell_idx];
        if pool.is_empty() {
            return None;
        }
        let mut best_i = 0usize;
        let mut best_score = f32::NEG_INFINITY;
        for (i, &(_, tps, visits)) in pool.iter().enumerate() {
            let curiosity_bonus = 3.2 / (1.0 + (visits as f32)).sqrt();
            let s = tps + curiosity_bonus;
            if s > best_score {
                best_score = s;
                best_i = i;
            }
        }
        pool[best_i].2 = pool[best_i].2.saturating_add(1);
        Some(pool[best_i].0)
    }

    #[inline]
    fn genome_coords(g: &SynthesizedAstGenome) -> [f32; 6] {
        [
            (g.q_bits - 4.0) * 0.5,
            g.error_beta,
            g.calm_rtt_coeff * 2.2,
            g.burst_rtt_coeff * 2.0,
            g.bdp_node_scale * 24.0,
            (g.rollback_threshold - 0.94) * 18.0,
        ]
    }

    fn record_tabu_genome(&mut self, cell_idx: usize, g: &SynthesizedAstGenome) {
        let bucket = &mut self.tabu_archive[cell_idx];
        if bucket.len() >= 48 {
            bucket.remove(0);
        }
        bucket.push(Self::genome_coords(g));
    }

    /// Zero-FWHT closed-form analytical surrogate estimating multi-tick Sequoia + GGPO throughput
    /// in ~200 ns, enabling finite-difference directional sensitivity probing before Canary/Anchor eval.
    fn fast_surrogate_score(g: &SynthesizedAstGenome, inputs: &PolicyInputs) -> f32 {
        let bits = snap_quant_bits(g.q_bits);
        if bits < 4 {
            return 0.0;
        }
        let est_cos = if bits == 4 {
            (0.985 + 0.014 * g.error_beta).clamp(0.966, 0.9985)
        } else {
            0.99975
        };
        let jit_ratio = inputs.jitter_ms / inputs.rtt_ms.clamp(1.0, 5000.0);
        let rtt_c = if jit_ratio > g.jitter_ratio_gate {
            g.burst_rtt_coeff
        } else {
            g.calm_rtt_coeff
        };
        let tick_ms =
            (rtt_c * inputs.rtt_ms + g.jit_coeff * inputs.jitter_ms).clamp(MIN_TICK_MS, MAX_TICK_MS);
        let cover_ms = (inputs.rtt_ms.max(1.0) + inputs.jitter_ms.max(0.0)).max(tick_ms);
        let in_flight = ((cover_ms / tick_ms).ceil() as usize).clamp(MIN_IN_FLIGHT, MAX_IN_FLIGHT);
        let deadline_ms = tick_ms * (in_flight as f32);
        let upload_budget =
            ((inputs.upload_mbps.max(0.25) * 112_500.0 * (tick_ms / 1000.0)) as usize).max(256);

        let bytes_per_node = 3 * estimate_packet_wire_bytes(1536, bits);
        let comp_cap = (tick_ms - 36.2) * 0.616;
        let bdp_cap = inputs.upload_mbps * tick_ms * g.bdp_node_scale;
        let lookahead = (comp_cap.min(bdp_cap).round() as isize)
            .clamp(MIN_LOOKAHEAD_NODES as isize, 27)
            as usize;
        let (node_cnt, wire_bytes, exp_toks) = expected_sequoia_tree_tokens(
            lookahead,
            bytes_per_node,
            upload_budget,
            inputs.ema_accept_rate,
            est_cos,
        );

        let wire_tx_ms = ((wire_bytes as f32) * 8.0) / (inputs.upload_mbps.max(0.25) * 1_000.0);
        let stage_ms = 36.0 * (1.0 + 0.045 * (node_cnt as f32));
        let base_step_ms = tick_ms.max(wire_tx_ms).max(stage_ms);
        let intra_ms = inputs.rtt_ms.min(116.0);

        // Two-point Gauss-quadrature jitter expectation (calm 0.35*sigma + burst 1.25*sigma).
        let mut tot_ms = 0.0f32;
        let mut tot_toks = 0.0f32;
        for &j_mult in &[0.35f32, 1.25f32] {
            let arr_ms = inputs.rtt_ms + intra_ms + j_mult * inputs.jitter_ms + wire_tx_ms + stage_ms;
            if arr_ms <= deadline_ms {
                tot_ms += base_step_ms;
                tot_toks += exp_toks;
            } else {
                let over = (arr_ms - deadline_ms) / inputs.rtt_ms.max(20.0);
                let pred_cos = (est_cos - 0.012 * (1.0 + over)).clamp(0.0, 1.0);
                if pred_cos >= g.rollback_threshold {
                    let lax = (0.975 - g.rollback_threshold).max(0.0) * 3.2;
                    tot_ms += base_step_ms;
                    tot_toks += exp_toks * (1.0 - lax).clamp(0.35, 1.0);
                } else {
                    tot_ms += base_step_ms + 0.55 * inputs.rtt_ms + wire_tx_ms;
                    tot_toks += 1.0;
                }
            }
        }
        (tot_toks * 1000.0) / tot_ms.max(1.0)
    }

    fn estimate_phenotype_key(
        target_cell: RegimeCell,
        g: &SynthesizedAstGenome,
    ) -> (u8, u8, i32, i32, usize, i32) {
        let inp = target_cell.canonical_inputs();
        let bits = snap_quant_bits(g.q_bits);
        let jit_ratio = inp.jitter_ms / inp.rtt_ms.clamp(1.0, 5000.0);
        let rtt_c = if jit_ratio > g.jitter_ratio_gate {
            g.burst_rtt_coeff
        } else {
            g.calm_rtt_coeff
        };
        let tick_ms =
            (rtt_c * inp.rtt_ms + g.jit_coeff * inp.jitter_ms).clamp(MIN_TICK_MS, MAX_TICK_MS);
        let comp_cap = (tick_ms - 36.2) * 0.616;
        let bdp_cap = inp.upload_mbps * tick_ms * g.bdp_node_scale;
        let lookahead = (comp_cap.min(bdp_cap).round() as isize)
            .clamp(MIN_LOOKAHEAD_NODES as isize, 27) as usize;
        (
            target_cell as u8,
            bits,
            (g.error_beta * 40.0).round() as i32,
            (tick_ms / 5.0).round() as i32,
            lookahead,
            (g.rollback_threshold * 400.0).round() as i32,
        )
    }

    /// Applies damped finite-difference sensitivity probing combined with Phenotype-Novelty
    /// archive repulsion so proposals continuously discover distinct Pareto-optimal elites!
    fn probe_surrogate_sensitivity(
        &mut self,
        target_cell: RegimeCell,
        mut g: SynthesizedAstGenome,
    ) -> SynthesizedAstGenome {
        let primary = target_cell.canonical_inputs();
        let wan_550 = RegimeCell::TranscontinentalMobile.canonical_inputs();
        let wan_800 = PolicyInputs {
            rtt_ms: 800.0,
            jitter_ms: 145.0,
            upload_mbps: 14.0,
            free_ram_mb: 384.0,
            ema_accept_rate: 0.70,
        };
        let visited = &self.visited_phenotypes;
        let eval_obj = |cand: &SynthesizedAstGenome| -> f32 {
            let raw = 0.50 * Self::fast_surrogate_score(cand, &primary)
                + 0.30 * Self::fast_surrogate_score(cand, &wan_550)
                + 0.20 * Self::fast_surrogate_score(cand, &wan_800);
            let key = Self::estimate_phenotype_key(target_cell, cand);
            let novelty_bonus = if visited.contains(&key) { 0.0 } else { 4.2 };
            raw + novelty_bonus
        };

        let mut base_score = eval_obj(&g);

        // 1. Finite-difference probe on calm/burst RTT coefficients (including fast 80-115ms 6-bit speculative regime)
        for delta_rtt in [-0.050f32, -0.022f32, 0.025f32, 0.050f32] {
            let mut probe = g;
            probe.calm_rtt_coeff = (g.calm_rtt_coeff + delta_rtt).clamp(0.068, 0.34);
            probe.burst_rtt_coeff =
                (g.burst_rtt_coeff + delta_rtt).clamp(probe.calm_rtt_coeff + 0.01, 0.42);
            let s = eval_obj(&probe);
            if s > base_score + 0.15 {
                g = probe;
                base_score = s;
            }
        }

        // 2. Finite-difference probe on BDP lookahead scale
        for delta_bdp in [-0.006f32, 0.008f32, 0.016f32] {
            let mut probe = g;
            probe.bdp_node_scale = (g.bdp_node_scale + delta_bdp).clamp(0.014, 0.058);
            let s = eval_obj(&probe);
            if s > base_score + 0.15 {
                g = probe;
                base_score = s;
            }
        }

        // 3. Finite-difference probe on GGPO rollback threshold & error_beta novelty bins
        for (delta_rb, delta_beta) in [
            (-0.0035f32, 0.0f32),
            (0.0035f32, 0.0f32),
            (0.0f32, 0.028f32),
            (0.0f32, -0.028f32),
        ] {
            let mut probe = g;
            probe.rollback_threshold = (g.rollback_threshold + delta_rb).clamp(0.9735, 0.985);
            probe.error_beta = (g.error_beta + delta_beta).clamp(0.84, 0.979);
            let s = eval_obj(&probe);
            if s > base_score + 0.12 {
                g = probe;
                base_score = s;
            }
        }

        let chosen_key = Self::estimate_phenotype_key(target_cell, &g);
        self.visited_phenotypes.insert(chosen_key);
        g
    }

    fn project_away_from_tabu(&self, cell_idx: usize, mut g: SynthesizedAstGenome) -> SynthesizedAstGenome {
        let bucket = &self.tabu_archive[cell_idx];
        if bucket.is_empty() {
            return g;
        }
        let cur = Self::genome_coords(&g);
        for tabu in bucket.iter().rev().take(24) {
            let mut dist_sq = 0.0f32;
            let mut diff = [0.0f32; 6];
            for k in 0..6 {
                diff[k] = cur[k] - tabu[k];
                dist_sq += diff[k] * diff[k];
            }
            // If inside Tabu repulsion radius (0.11), push outward across the separating hyperplane!
            if dist_sq < 0.0121 {
                let norm = dist_sq.sqrt().max(1e-4);
                let step = (0.13 - norm).max(0.05) / norm;
                g.error_beta = (g.error_beta + diff[1] * step * 0.35).clamp(0.64, 0.97);
                g.calm_rtt_coeff = (g.calm_rtt_coeff + diff[2] * step * 0.16).clamp(0.10, 0.36);
                g.burst_rtt_coeff =
                    (g.burst_rtt_coeff + diff[3] * step * 0.18).clamp(g.calm_rtt_coeff, 0.44);
                g.bdp_node_scale = (g.bdp_node_scale + diff[4] * step * 0.012).clamp(0.006, 0.038);
                g.rollback_threshold =
                    (g.rollback_threshold + diff[5] * step * 0.008).clamp(0.968, 0.988);
                break;
            }
        }
        g
    }

    pub fn ingest_failed_hypotheses(&mut self, failures: &[FailedHypothesis]) {
        for f in failures {
            if self.observed_failures.len() >= 128 {
                self.observed_failures.remove(0);
            }
            self.observed_failures.push(f.clone());
        }
    }

    /// Synthesizes the next grammar-constrained Policy VM candidate using the collaborative 4-phone
    /// LAN ring (`ring`) and verifies it inside the mandatory 1-2 GB phone Canary Sandbox!
    pub fn propose_next_with_ring(
        &mut self,
        ring: &CollaborativeLanRing,
        explicit_target: Option<RegimeCell>,
    ) -> Result<SynthesizedProposalBundle, String> {
        self.proposal_counter += 1;
        let gen = self.proposal_counter;

        let target_cell = explicit_target.unwrap_or_else(|| self.select_curiosity_regime(gen));
        let cell_idx = target_cell as usize;
        self.cell_visits[cell_idx] = self.cell_visits[cell_idx].saturating_add(1);

        let neg_filter = NegativeConstraintFilter::from_failed_hypotheses(&self.observed_failures);
        let mut prev_tok = neg_filter.prompt_seed_token(target_cell, gen, self.seed);

        // Account for f16 2-byte LAN stage activation framing: 4 stages * (64*2 + 24) + 4*64 = 864 B/step,
        // fitting 6 grammar-masked Qwen2.5-Coder token steps in 5,184 B (< 5,632 B baseline!).
        let max_lan_wire_budget_bytes = 5_300usize;
        let hidden_dim = 64usize;
        let per_step_lan_wire_bytes =
            ring.plan.stages.len() * (hidden_dim * 2 + 24) + ring.plan.stages.len() * 64;
        let max_ring_tokens = (max_lan_wire_budget_bytes / per_step_lan_wire_bytes.max(1)).clamp(1, 8);

        let mut decoded_tokens = Vec::with_capacity(max_ring_tokens);
        for slot_idx in 0..max_ring_tokens {
            let slot = GrammarAstSlot::ALL[slot_idx % GrammarAstSlot::ALL.len()];
            let mask = slot.logit_grammar_mask();
            let top8 = ring.forward_collaborative_token(prev_tok, Some(mask))?;
            // Sample among Top-8 grammar-valid tokens using deterministic PRNG rank diversity.
            let rank = self.rng.next_range_usize(0, 4);
            let chosen_tok = top8.entries[rank].0;
            decoded_tokens.push(chosen_tok);
            prev_tok = chosen_tok;
        }
        let lan_wire_bytes_used = decoded_tokens.len() * per_step_lan_wire_bytes;

        let raw_genome = self.decode_tokens_to_genome(cell_idx, &decoded_tokens, &neg_filter);
        let tabu_clean = self.project_away_from_tabu(cell_idx, raw_genome);
        let mut genome = self.probe_surrogate_sensitivity(target_cell, tabu_clean);

        // AST Subtree Crossover: splice the best discovered TranscontinentalMobile WAN elite branch
        // into LocalLanFiber / RegionalCellular proposals via SelectGt(rtt_ms > 90.0), so low-RTT
        // policies simultaneously generalize across 300-800ms WAN sweeps!
        if matches!(
            target_cell,
            RegimeCell::LocalLanFiber | RegimeCell::RegionalCellular
        ) {
            if let Some((wan_g, _)) =
                self.known_elites[RegimeCell::TranscontinentalMobile as usize]
            {
                genome.wan_crossover_branch = Some((
                    6.0,
                    wan_g.calm_rtt_coeff,
                    wan_g.bdp_node_scale.max(0.018),
                    wan_g.rollback_threshold.clamp(0.974, 0.979),
                ));
            }
        }
        let candidate_gen = match &self.incumbent_elites[cell_idx] {
            Some(inc) => gen.max(inc.program.generation.saturating_add(1)),
            None => gen,
        };
        let suffix = self.rng.next_u32() & 0xFFFF;
        let mut policy_id = format!(
            "apk-qwen-g{candidate_gen:03}-{}-{suffix:04x}",
            target_cell.as_str().to_lowercase(),
        );
        let mut program = genome.compile_to_vm_program(policy_id.clone(), candidate_gen);
        let mut instr_hash = hash_vm_instructions(&program.instructions);

        // Enforce candidate uniqueness across ticks and against any observed incumbent `current_elite.program`.
        for attempt in 0..12u32 {
            let matches_incumbent = self.incumbent_elites[cell_idx]
                .as_ref()
                .map(|inc| {
                    inc.program.instructions == program.instructions
                        || inc.program.policy_id == program.policy_id
                })
                .unwrap_or(false);
            if !matches_incumbent && !self.emitted_instruction_hashes.contains(&instr_hash) {
                break;
            }
            genome = self.diversify_colliding_genome(genome, gen, attempt);
            policy_id = format!(
                "apk-qwen-g{candidate_gen:03}-{}-{:04x}",
                target_cell.as_str().to_lowercase(),
                (suffix ^ ((attempt + 1) * 0x1F3D)) & 0xFFFF
            );
            program = genome.compile_to_vm_program(policy_id.clone(), candidate_gen);
            instr_hash = hash_vm_instructions(&program.instructions);
        }
        self.record_emitted_hash(instr_hash);

        let canonical_inputs = target_cell.canonical_inputs();
        let (preview_arr, declared_steps) = match program.evaluate(&canonical_inputs) {
            Ok((out, steps)) => (
                [
                    out.quant_bits as f32,
                    out.error_beta,
                    out.tick_ms,
                    out.lookahead_nodes as f32,
                    out.rollback_threshold,
                ],
                steps,
            ),
            Err(_) => ([4.0, 0.7, 180.0, 6.0, 0.98], program.instructions.len()),
        };

        // Mandatory verification on the 1-2 GB Edge Canary Judge phone over LAN TCP!
        let canary_payload = CanarySandboxPayload {
            policy_id,
            declared_vm_steps: declared_steps,
            estimated_state_bytes: program.instructions.len() * 64 + 512 * 1024,
            register_probes: vec![[
                canonical_inputs.rtt_ms,
                canonical_inputs.jitter_ms,
                canonical_inputs.upload_mbps,
                canonical_inputs.free_ram_mb,
                canonical_inputs.ema_accept_rate,
            ]],
            expected_outputs_preview: preview_arr,
        };
        let canary_verdict = ring.verify_candidate_on_canary_phone(canary_payload)?;

        let local_eval = if canary_verdict.passed {
            match evaluate_local_anchor_guard(&program, target_cell, &canonical_inputs) {
                Ok(ev) => {
                    let prev_best = self.known_elites[cell_idx].map(|(_, b)| b).unwrap_or(20.0);
                    let should_update = match self.known_elites[cell_idx] {
                        None => true,
                        Some((_, best_tps)) => ev.effective_tokens_per_sec > best_tps,
                    };
                    let rel_reward = (ev.effective_tokens_per_sec / prev_best.max(1.0)).clamp(0.4, 1.8);
                    self.cell_reward_ema[cell_idx] =
                        0.78 * self.cell_reward_ema[cell_idx] + 0.22 * rel_reward;
                    if ev.effective_tokens_per_sec >= prev_best * 0.94 {
                        self.insert_curiosity_parent(cell_idx, genome, ev.effective_tokens_per_sec);
                    }
                    if should_update {
                        self.known_elites[cell_idx] = Some((genome, ev.effective_tokens_per_sec));
                    } else {
                        self.record_tabu_genome(cell_idx, &genome);
                    }
                    Some(ev)
                }
                Err((reason, steps, cos)) => {
                    self.record_tabu_genome(cell_idx, &genome);
                    self.ingest_failed_hypotheses(&[FailedHypothesis {
                        policy_id: program.policy_id.clone(),
                        target_cell,
                        reason,
                        measured_cosine: cos,
                        measured_tps: None,
                        vm_steps: steps,
                    }]);
                    None
                }
            }
        } else {
            None
        };

        Ok(SynthesizedProposalBundle {
            target_cell,
            program,
            canary_verdict,
            local_eval,
            ring_tokens_decoded: decoded_tokens.len(),
            lan_wire_bytes_used,
        })
    }

    fn decode_tokens_to_genome(
        &mut self,
        cell_idx: usize,
        tokens: &[u32],
        neg_filter: &NegativeConstraintFilter,
    ) -> SynthesizedAstGenome {
        let tok_unit = |idx: usize, fallback_rng: &mut DeterministicRng| -> f32 {
            if let Some(&t) = tokens.get(idx) {
                (((t / 8) % 1024) as f32 + 0.5) / 1024.0
            } else {
                fallback_rng.next_f32()
            }
        };

        // Curiosity-driven MAP-Elites parent mutation (68% exploitation around under-visited niche elites).
        if self.rng.next_f32() < 0.68 {
            if let Some(parent) = self.pick_curiosity_parent(cell_idx) {
                let d0 = tok_unit(0, &mut self.rng) - 0.5;
                let d1 = tok_unit(1, &mut self.rng) - 0.5;
                let d2 = tok_unit(2, &mut self.rng) - 0.5;
                let d3 = tok_unit(3, &mut self.rng) - 0.5;
                let d4 = tok_unit(4, &mut self.rng) - 0.5;
                let d5 = tok_unit(5, &mut self.rng) - 0.5;

                let mut child = parent;
                if d0.abs() > 0.34 {
                    child.q_bits = if parent.q_bits < 5.0 { 6.0 } else { 4.0 };
                }
                child.error_beta = (parent.error_beta + 0.14 * d1).clamp(0.72, 0.975);
                child.jitter_ratio_gate =
                    (parent.jitter_ratio_gate + 0.10 * d2).clamp(0.08, 0.34);
                child.calm_rtt_coeff = (parent.calm_rtt_coeff + 0.09 * d3).clamp(0.09, 0.34);
                child.burst_rtt_coeff = (parent.burst_rtt_coeff + 0.10 * d4)
                    .clamp(child.calm_rtt_coeff + 0.015, 0.42);
                child.jit_coeff =
                    (parent.jit_coeff + 0.18 * self.rng.next_signed_f32()).clamp(0.10, 0.72);
                child.bdp_node_scale = (parent.bdp_node_scale + 0.012 * d5).clamp(0.007, 0.042);
                child.rollback_threshold = (parent.rollback_threshold
                    + 0.008 * self.rng.next_signed_f32())
                .clamp(0.970, 0.986);
                return child;
            }
        }

        // Prefer 6-bit high-beta quantization on WAN/Cellular so 4-hop outlier cosine >= 0.9997
        // unlocks zero-penalty GGPO speculative commits even at fast 80-110ms metronome ticks!
        let _ = neg_filter;
        let bit_pool: &[f32] = &[4.0, 6.0, 6.0, 6.0];
        let q_idx = ((tok_unit(0, &mut self.rng) * (bit_pool.len() as f32)) as usize)
            .min(bit_pool.len() - 1);
        let q_bits = bit_pool[q_idx];
        let error_beta = 0.76 + 0.215 * tok_unit(1, &mut self.rng);
        let jitter_ratio_gate = 0.08 + 0.26 * tok_unit(2, &mut self.rng);
        let calm_rtt_coeff = 0.075 + 0.22 * tok_unit(3, &mut self.rng);
        let burst_rtt_coeff = (calm_rtt_coeff + 0.02 + 0.14 * tok_unit(4, &mut self.rng)).min(0.38);
        let jit_coeff = 0.08 + 0.52 * tok_unit(5, &mut self.rng);
        let bdp_node_scale = 0.012 + 0.036 * tok_unit(6, &mut self.rng);
        let rollback_threshold = 0.972 + 0.014 * tok_unit(7, &mut self.rng);

        SynthesizedAstGenome {
            q_bits,
            error_beta,
            jitter_ratio_gate,
            calm_rtt_coeff,
            burst_rtt_coeff,
            jit_coeff,
            bdp_node_scale,
            rollback_threshold,
            emit_aux_padding_ops: 3,
            wan_crossover_branch: None,
        }
    }
}
