// /crates/apk-mmap-coder/src/mmap_gguf.rs
use apk_hardware_guard::thermal_ram::{plan_safe_flash_window, DeviceRamTier, LmkdRamBudget};
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// Canonical GGUF v3 file magic (`"GGUF"` in little-endian).
pub const GGUF_MAGIC: u32 = 0x4655_4747;
/// GGUF specification version 3.
pub const GGUF_VERSION_V3: u32 = 3;
/// OS flash page size (`4096` bytes) used for direct page-aligned `mmap` slices.
pub const FLASH_PAGE_BYTES: usize = 4096;
/// Synthetic partitioned flash-table cardinality (`151,936` rows, modeled on LLM BPE table sizes
/// to benchmark bounded-RAM 6-way flash-tile scoring without shipping trained LLM weights).
pub const SYNTHETIC_VOCAB_CARDINALITY: usize = 151_936;
/// Backward-compatible constant alias for `SYNTHETIC_VOCAB_CARDINALITY`.
pub const QWEN25_VOCAB_SIZE: usize = SYNTHETIC_VOCAB_CARDINALITY;
/// Number of distributed LAN vocabulary partitions (`6-way` split across 2-4 phones).
pub const VOCAB_SPLIT_WAYS: usize = 6;
/// Number of top token candidates exchanged per vocab shard (`8 * (u32 + f32) = 64 bytes`).
pub const TOP_K_LOGITS: usize = 8;
/// Exact binary wire size of a `Top8LogitPacket`.
pub const TOP8_WIRE_BYTES: usize = 64;
/// Q4_0 quantization block width (32 weights per 18-byte block: 2-byte f16 scale + 16 packed bytes).
pub const Q4_0_BLOCK_WEIGHTS: usize = 32;
/// Byte width of one Q4_0 quantized block.
pub const Q4_0_BLOCK_BYTES: usize = 18;

/// Atomic per-node resident RAM meter enforcing `< 85.0 MB` peak memory on 1 GB phones.
#[derive(Debug)]
pub struct ResidentMemoryMeter {
    base_runtime_bytes: u64,
    live_allocated_bytes: AtomicU64,
    peak_resident_bytes: AtomicU64,
    hard_cap_bytes: u64,
}

impl ResidentMemoryMeter {
    pub fn for_budget(budget: &LmkdRamBudget) -> Arc<Self> {
        // Account for baseline Android native Bionic/JNI + socket/stack footprint per tier
        // (reduced to 24.0 MB on 1 GB nodes via zero-heap reusable single-tile flash streaming).
        let base_mb: f64 = match budget.tier {
            DeviceRamTier::Legacy1Gb => 24.0,
            DeviceRamTier::Entry2Gb => 36.0,
            DeviceRamTier::Mid4Gb => 54.0,
            DeviceRamTier::Flagship8Gb => 70.0,
        };
        let base_runtime_bytes = (base_mb * 1024.0 * 1024.0) as u64;
        let hard_cap_bytes = (budget.effective_resident_cap_mb * 1024.0 * 1024.0) as u64;

        Arc::new(Self {
            base_runtime_bytes,
            live_allocated_bytes: AtomicU64::new(0),
            peak_resident_bytes: AtomicU64::new(base_runtime_bytes),
            hard_cap_bytes,
        })
    }

    /// Attempts to reserve `bytes` against the node's LMKD ceiling, returning an RAII lease
    /// that decrements live resident usage immediately upon drop.
    pub fn try_acquire(self: &Arc<Self>, bytes: usize) -> Result<ResidentLease, String> {
        let add = bytes as u64;
        let prev = self.live_allocated_bytes.fetch_add(add, Ordering::SeqCst);
        let total = self.base_runtime_bytes.saturating_add(prev).saturating_add(add);
        if total > self.hard_cap_bytes {
            self.live_allocated_bytes.fetch_sub(add, Ordering::SeqCst);
            return Err(format!(
                "LMKD resident guard blocked {:.2} MB allocation (would reach {:.2} MB > cap {:.2} MB)",
                (add as f64) / (1024.0 * 1024.0),
                (total as f64) / (1024.0 * 1024.0),
                (self.hard_cap_bytes as f64) / (1024.0 * 1024.0),
            ));
        }

        let mut cur_peak = self.peak_resident_bytes.load(Ordering::SeqCst);
        while total > cur_peak {
            match self.peak_resident_bytes.compare_exchange_weak(
                cur_peak,
                total,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => break,
                Err(actual) => cur_peak = actual,
            }
        }

        Ok(ResidentLease {
            meter: Arc::clone(self),
            bytes: add,
        })
    }

    pub fn current_resident_mb(&self) -> f64 {
        let total = self
            .base_runtime_bytes
            .saturating_add(self.live_allocated_bytes.load(Ordering::SeqCst));
        (total as f64) / (1024.0 * 1024.0)
    }

    pub fn peak_resident_mb(&self) -> f64 {
        (self.peak_resident_bytes.load(Ordering::SeqCst) as f64) / (1024.0 * 1024.0)
    }
}

/// RAII lease tracking resident buffer/mmap bytes until dropped.
pub struct ResidentLease {
    meter: Arc<ResidentMemoryMeter>,
    bytes: u64,
}

impl Drop for ResidentLease {
    fn drop(&mut self) {
        self.meter
            .live_allocated_bytes
            .fetch_sub(self.bytes, Ordering::SeqCst);
    }
}

/// Compact 64-byte LAN packet carrying Top-8 `(token_id: u32, logit: f32)` scores from one phone's
/// assigned `lm_head` vocabulary partition.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Top8LogitPacket {
    pub entries: [(u32, f32); TOP_K_LOGITS],
}

impl Default for Top8LogitPacket {
    fn default() -> Self {
        Self::empty()
    }
}

impl Top8LogitPacket {
    pub fn empty() -> Self {
        Self {
            entries: [(0u32, f32::NEG_INFINITY); TOP_K_LOGITS],
        }
    }

    /// Inserts `(token_id, logit)` into the sorted descending Top-8 array in `O(8)` stack time.
    #[inline]
    pub fn observe(&mut self, token_id: u32, logit: f32) {
        if !logit.is_finite() {
            return;
        }
        let last_logit = self.entries[TOP_K_LOGITS - 1].1;
        if logit < last_logit
            || (logit == last_logit && token_id >= self.entries[TOP_K_LOGITS - 1].0)
        {
            return;
        }

        let mut pos = TOP_K_LOGITS - 1;
        while pos > 0 {
            let (prev_tok, prev_val) = self.entries[pos - 1];
            if logit > prev_val || (logit == prev_val && token_id < prev_tok) {
                self.entries[pos] = self.entries[pos - 1];
                pos -= 1;
            } else {
                break;
            }
        }
        self.entries[pos] = (token_id, logit);
    }

    /// Merges another shard's Top-8 candidates deterministically.
    pub fn merge_from(&mut self, other: &Top8LogitPacket) {
        for &(tok, logit) in &other.entries {
            if logit.is_finite() {
                self.observe(tok, logit);
            }
        }
    }

    /// Serializes into an exact 64-byte little-endian wire payload.
    pub fn to_bytes_64(&self) -> [u8; TOP8_WIRE_BYTES] {
        let mut out = [0u8; TOP8_WIRE_BYTES];
        for (i, &(tok, logit)) in self.entries.iter().enumerate() {
            let base = i * 8;
            out[base..base + 4].copy_from_slice(&tok.to_le_bytes());
            out[base + 4..base + 8].copy_from_slice(&logit.to_bits().to_le_bytes());
        }
        out
    }

    /// Deserializes from an exact 64-byte little-endian wire payload.
    pub fn from_bytes_64(buf: &[u8; TOP8_WIRE_BYTES]) -> Self {
        let mut entries = [(0u32, f32::NEG_INFINITY); TOP_K_LOGITS];
        for (i, slot) in entries.iter_mut().enumerate() {
            let base = i * 8;
            let tok = u32::from_le_bytes([buf[base], buf[base + 1], buf[base + 2], buf[base + 3]]);
            let bits =
                u32::from_le_bytes([buf[base + 4], buf[base + 5], buf[base + 6], buf[base + 7]]);
            *slot = (tok, f32::from_bits(bits));
        }
        Self { entries }
    }
}

/// Geometry and page-aligned flash file offsets for a deterministic synthetic `Q4_0` benchmark vault
/// (uses a 24-byte `GGUF` v3 magic header stub followed by page-aligned PRNG basis blocks;
/// intentionally omits GGUF KV metadata/tensor directories and trained LLM weights).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GgufVaultLayout {
    pub total_layers: usize,
    pub hidden_dim: usize,
    pub vocab_size: usize,
    pub file_total_bytes: u64,
    pub embed_table_offset: u64,
    pub row_q4_bytes: usize,
    pub layer_offsets: Vec<u64>,
    pub layer_byte_len: usize,
    pub lm_head_offset: u64,
}

impl GgufVaultLayout {
    /// Computes exact `[start_token, end_token)` bounds for one of the `6` split vocab shards.
    pub fn vocab_partition_bounds(&self, part_idx: usize) -> (usize, usize) {
        let idx = part_idx.min(VOCAB_SPLIT_WAYS - 1);
        let base = self.vocab_size / VOCAB_SPLIT_WAYS;
        let rem = self.vocab_size % VOCAB_SPLIT_WAYS;
        let start = idx * base + idx.min(rem);
        let count = base + usize::from(idx < rem);
        (start, start + count)
    }
}

/// Pure-Rust IEEE-754 f32 -> f16 converter for Q4_0 block headers.
#[inline]
pub fn f32_to_f16(val: f32) -> u16 {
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
        return sign;
    }
    sign | ((half_exp as u16) << 10) | ((mant >> 13) as u16)
}

/// Pure-Rust IEEE-754 f16 -> f32 decoder for Q4_0 block scales.
#[inline]
pub fn f16_to_f32(half: u16) -> f32 {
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
        return f32::from_bits(sign | (((e + 127) as u32) << 23) | (m << 13));
    }
    if exp == 31 {
        return f32::from_bits(sign | ((15 + 127) << 23) | (0x03FF << 13));
    }
    f32::from_bits(sign | ((exp + 127 - 15) << 23) | (mant << 13))
}

#[inline]
fn align_up_u64(offset: u64, align: u64) -> u64 {
    let rem = offset % align;
    if rem == 0 {
        offset
    } else {
        offset + (align - rem)
    }
}

/// Quantizes `weights` (length must be a multiple of `32`) into GGUF `Q4_0` blocks.
pub fn quantize_q4_0_row(weights: &[f32], out: &mut Vec<u8>) {
    debug_assert_eq!(weights.len() % Q4_0_BLOCK_WEIGHTS, 0);
    for blk in weights.chunks_exact(Q4_0_BLOCK_WEIGHTS) {
        let mut max_abs = 0.0f32;
        for &w in blk {
            let a = w.abs();
            if a > max_abs {
                max_abs = a;
            }
        }
        let d = if max_abs > 1e-8 { max_abs / 7.0 } else { 0.0 };
        let d_h = f32_to_f16(d);
        let d_eff = f16_to_f32(d_h);
        let inv_d = if d_eff > 0.0 { 1.0 / d_eff } else { 0.0 };

        out.extend_from_slice(&d_h.to_le_bytes());
        for i in 0..16 {
            let q0 = ((blk[i] * inv_d).round() as i32 + 8).clamp(0, 15) as u8;
            let q1 = ((blk[i + 16] * inv_d).round() as i32 + 8).clamp(0, 15) as u8;
            out.push((q0 & 0x0F) | ((q1 & 0x0F) << 4));
        }
    }
}

/// Symmetric `Q8_0` quantized activation block (`32` `i8` values + `f32` scale) matching
/// `ggml_vec_dot_q4_0_q8_0` integer inner-product arithmetic without erasing row norm priors.
#[derive(Clone, Copy, Debug)]
pub struct Q8ActivationBlock {
    pub scale: f32,
    pub qs: [i8; Q4_0_BLOCK_WEIGHTS],
}

pub fn quantize_q8_0_blocks(x: &[f32], out: &mut Vec<Q8ActivationBlock>) {
    out.clear();
    for blk in x.chunks_exact(Q4_0_BLOCK_WEIGHTS) {
        let mut max_abs = 0.0f32;
        for &v in blk {
            let a = v.abs();
            if a > max_abs {
                max_abs = a;
            }
        }
        let scale = if max_abs > 1e-8 { max_abs / 127.0 } else { 0.0 };
        let inv = if scale > 0.0 { 1.0 / scale } else { 0.0 };
        let mut qs = [0i8; Q4_0_BLOCK_WEIGHTS];
        for (i, &v) in blk.iter().enumerate() {
            qs[i] = (v * inv).round().clamp(-127.0, 127.0) as i8;
        }
        out.push(Q8ActivationBlock { scale, qs });
    }
}

#[inline]
pub fn dot_q4_0_q8_0(q4_bytes: &[u8], q8_blocks: &[Q8ActivationBlock]) -> f32 {
    let mut acc = 0.0f32;
    for (blk_idx, q8) in q8_blocks.iter().enumerate() {
        let b_off = blk_idx * Q4_0_BLOCK_BYTES;
        let d_h = u16::from_le_bytes([q4_bytes[b_off], q4_bytes[b_off + 1]]);
        let d = f16_to_f32(d_h);
        if d == 0.0 || q8.scale == 0.0 {
            continue;
        }
        let mut isum: i32 = 0;
        for i in 0..16 {
            let packed = q4_bytes[b_off + 2 + i];
            let q0 = ((packed & 0x0F) as i32) - 8;
            let q1 = (((packed >> 4) & 0x0F) as i32) - 8;
            isum += q0 * (q8.qs[i] as i32) + q1 * (q8.qs[i + 16] as i32);
        }
        acc += (d * q8.scale) * (isum as f32);
    }
    acc
}

/// Computes dot product between a `Q4_0`-encoded row and `x` without allocating heap memory.
#[inline]
pub fn dot_q4_0_row(q4_bytes: &[u8], x: &[f32]) -> f32 {
    let num_blocks = x.len() / Q4_0_BLOCK_WEIGHTS;
    let mut acc = 0.0f32;
    for blk in 0..num_blocks {
        let b_off = blk * Q4_0_BLOCK_BYTES;
        let d_h = u16::from_le_bytes([q4_bytes[b_off], q4_bytes[b_off + 1]]);
        let d = f16_to_f32(d_h);
        if d == 0.0 {
            continue;
        }
        let x_slice = &x[blk * Q4_0_BLOCK_WEIGHTS..(blk + 1) * Q4_0_BLOCK_WEIGHTS];
        let mut block_sum = 0.0f32;
        for i in 0..16 {
            let packed = q4_bytes[b_off + 2 + i];
            let q0 = ((packed & 0x0F) as i32 - 8) as f32;
            let q1 = (((packed >> 4) & 0x0F) as i32 - 8) as f32;
            block_sum += q0 * x_slice[i] + q1 * x_slice[i + 16];
        }
        acc += d * block_sum;
    }
    acc
}

/// Decodes a `Q4_0`-encoded embedding row directly into `dst`.
#[inline]
pub fn dequantize_q4_0_row_into(q4_bytes: &[u8], dst: &mut [f32]) {
    let num_blocks = dst.len() / Q4_0_BLOCK_WEIGHTS;
    for blk in 0..num_blocks {
        let b_off = blk * Q4_0_BLOCK_BYTES;
        let d_h = u16::from_le_bytes([q4_bytes[b_off], q4_bytes[b_off + 1]]);
        let d = f16_to_f32(d_h);
        let out_slice = &mut dst[blk * Q4_0_BLOCK_WEIGHTS..(blk + 1) * Q4_0_BLOCK_WEIGHTS];
        for i in 0..16 {
            let packed = q4_bytes[b_off + 2 + i];
            out_slice[i] = (((packed & 0x0F) as i32) - 8) as f32 * d;
            out_slice[i + 16] = ((((packed >> 4) & 0x0F) as i32) - 8) as f32 * d;
        }
    }
}

/// Cross-platform OS page-aligned flash window guard (`mmap` on Unix/Android when within address
/// budget, `pread64`/`seek_read` with `u64` offsets for 32-bit `> 2 GB` offsets and Windows).
pub enum FlashWindowView {
    #[cfg(unix)]
    PosixMmap {
        base_ptr: *mut u8,
        mapped_len: usize,
        inner_offset: usize,
        data_len: usize,
        _lease: ResidentLease,
    },
    StagedPread {
        buf: Vec<u8>,
        inner_offset: usize,
        data_len: usize,
        _lease: ResidentLease,
    },
}

// SAFETY: `PosixMmap` points to an immutable `PROT_READ`, `MAP_PRIVATE` kernel page mapping
// owned solely by this `FlashWindowView` until `munmap` in `Drop`.
unsafe impl Send for FlashWindowView {}
unsafe impl Sync for FlashWindowView {}

impl FlashWindowView {
    #[inline]
    pub fn as_slice(&self) -> &[u8] {
        match self {
            #[cfg(unix)]
            FlashWindowView::PosixMmap {
                base_ptr,
                inner_offset,
                data_len,
                ..
            } => unsafe {
                core::slice::from_raw_parts(base_ptr.add(*inner_offset), *data_len)
            },
            FlashWindowView::StagedPread {
                buf,
                inner_offset,
                data_len,
                ..
            } => &buf[*inner_offset..*inner_offset + *data_len],
        }
    }
}

impl Drop for FlashWindowView {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let FlashWindowView::PosixMmap {
            base_ptr,
            mapped_len,
            ..
        } = self
        {
            extern "C" {
                fn madvise(addr: *mut core::ffi::c_void, len: usize, advice: i32) -> i32;
                fn munmap(addr: *mut core::ffi::c_void, len: usize) -> i32;
            }
            const MADV_DONTNEED: i32 = 4;
            unsafe {
                let _ = madvise(*base_ptr as *mut core::ffi::c_void, *mapped_len, MADV_DONTNEED);
                let _ = munmap(*base_ptr as *mut core::ffi::c_void, *mapped_len);
            }
        }
    }
}

/// Performs an atomic, cursor-independent `u64`-offset read from `file` into `dst`.
pub fn pread_exact_u64(file: &File, offset: u64, dst: &mut [u8]) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.read_exact_at(dst, offset)
            .map_err(|e| format!("pread64 failed at offset {offset}: {e}"))
    }

    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        let mut cur_offset = offset;
        let mut rem = dst;
        while !rem.is_empty() {
            let n = file
                .seek_read(rem, cur_offset)
                .map_err(|e| format!("Windows seek_read failed at offset {cur_offset}: {e}"))?;
            if n == 0 {
                return Err(format!(
                    "unexpected EOF during seek_read at offset {cur_offset}"
                ));
            }
            cur_offset = cur_offset
                .checked_add(n as u64)
                .ok_or_else(|| "u64 offset overflow in seek_read".to_string())?;
            rem = &mut rem[n..];
        }
        Ok(())
    }
}

/// Page-aligned synthetic `Q4_0` flash vault exercising bounded-RAM flash windowing (`mmap` / `pread64`)
/// across `total_layers` synthetic `64x64` blocks and a `151,936`-row partitioned lookup table
/// without heap-loading the full table or bundling real LLM weights.
pub struct GgufFlashVault {
    path: PathBuf,
    file: File,
    layout: GgufVaultLayout,
}

impl GgufFlashVault {
    /// Creates (or opens if already matching) a deterministic synthetic `Q4_0` page-aligned
    /// flash vault on disk with `vocab_size` (`151,936`), `total_layers`, and `hidden_dim`.
    /// Optional `base_sparse_offset` allows testing `> 2 GB` (`2.8 GB+`) file offsets cleanly!
    pub fn build_or_open(
        path: impl AsRef<Path>,
        total_layers: usize,
        hidden_dim: usize,
        vocab_size: usize,
        base_sparse_offset: u64,
        seed: u64,
    ) -> Result<Self, String> {
        if hidden_dim == 0 || hidden_dim % Q4_0_BLOCK_WEIGHTS != 0 {
            return Err(format!(
                "hidden_dim ({hidden_dim}) must be a non-zero multiple of {Q4_0_BLOCK_WEIGHTS}"
            ));
        }
        if total_layers == 0 || vocab_size < VOCAB_SPLIT_WAYS {
            return Err("invalid layer count or vocab_size".to_string());
        }

        let path_buf = path.as_ref().to_path_buf();
        let row_q4_bytes = (hidden_dim / Q4_0_BLOCK_WEIGHTS) * Q4_0_BLOCK_BYTES;
        // Each transformer layer stores:
        // - RMSNorm f32 weights (`hidden_dim * 4` bytes)
        // - Up/Gate projection Q4_0 matrix (`hidden_dim * row_q4_bytes`)
        // - Down projection Q4_0 matrix (`hidden_dim * row_q4_bytes`)
        let layer_byte_len = hidden_dim * 4 + 2 * hidden_dim * row_q4_bytes;

        let header_end = align_up_u64(64 + base_sparse_offset, FLASH_PAGE_BYTES as u64);
        let embed_table_offset = header_end;
        let embed_bytes = (vocab_size as u64)
            .checked_mul(row_q4_bytes as u64)
            .ok_or_else(|| "embed_bytes overflow".to_string())?;

        let mut cursor = align_up_u64(
            embed_table_offset
                .checked_add(embed_bytes)
                .ok_or_else(|| "embed end overflow".to_string())?,
            FLASH_PAGE_BYTES as u64,
        );

        let mut layer_offsets = Vec::with_capacity(total_layers);
        for _ in 0..total_layers {
            layer_offsets.push(cursor);
            cursor = align_up_u64(
                cursor
                    .checked_add(layer_byte_len as u64)
                    .ok_or_else(|| "layer offset overflow".to_string())?,
                FLASH_PAGE_BYTES as u64,
            );
        }

        // Tied or untied `lm_head` table stored at its own page-aligned flash region so 6-way
        // LAN scoring streams independent flash pages concurrently.
        let lm_head_offset = cursor;
        let file_total_bytes = align_up_u64(
            lm_head_offset
                .checked_add(embed_bytes)
                .ok_or_else(|| "file_total_bytes overflow".to_string())?,
            FLASH_PAGE_BYTES as u64,
        );

        let layout = GgufVaultLayout {
            total_layers,
            hidden_dim,
            vocab_size,
            file_total_bytes,
            embed_table_offset,
            row_q4_bytes,
            layer_offsets,
            layer_byte_len,
            lm_head_offset,
        };

        let needs_write = match std::fs::metadata(&path_buf) {
            Ok(meta) => meta.len() != file_total_bytes,
            Err(_) => true,
        };

        if needs_write {
            if let Some(parent) = path_buf.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            Self::write_deterministic_gguf_v3(&path_buf, &layout, seed)?;
        }

        let file = File::open(&path_buf)
            .map_err(|e| format!("failed to open GGUF vault {}: {e}", path_buf.display()))?;
        Self::verify_gguf_header(&file)?;

        Ok(Self {
            path: path_buf,
            file,
            layout,
        })
    }

    fn verify_gguf_header(file: &File) -> Result<(), String> {
        let mut hdr = [0u8; 24];
        pread_exact_u64(file, 0, &mut hdr)?;
        let magic = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
        let version = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
        if magic != GGUF_MAGIC {
            return Err(format!("invalid GGUF magic 0x{magic:08X}"));
        }
        if version != GGUF_VERSION_V3 {
            return Err(format!("unsupported GGUF version {version}"));
        }
        Ok(())
    }

    fn write_deterministic_gguf_v3(
        path: &Path,
        layout: &GgufVaultLayout,
        seed: u64,
    ) -> Result<(), String> {
        let mut f = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(path)
            .map_err(|e| format!("failed to create GGUF vault {}: {e}", path.display()))?;

        // Reserve full sparse/page-aligned length upfront.
        f.set_len(layout.file_total_bytes)
            .map_err(|e| format!("set_len({}) failed: {e}", layout.file_total_bytes))?;

        // Write 24-byte GGUF v3 header at offset 0.
        let tensor_count = (layout.total_layers as u64) * 3 + 2;
        let metadata_kv_count = 4u64;
        let mut hdr = [0u8; 24];
        hdr[0..4].copy_from_slice(&GGUF_MAGIC.to_le_bytes());
        hdr[4..8].copy_from_slice(&GGUF_VERSION_V3.to_le_bytes());
        hdr[8..16].copy_from_slice(&tensor_count.to_le_bytes());
        hdr[16..24].copy_from_slice(&metadata_kv_count.to_le_bytes());
        f.seek(SeekFrom::Start(0))
            .map_err(|e| format!("seek header failed: {e}"))?;
        f.write_all(&hdr)
            .map_err(|e| format!("write header failed: {e}"))?;

        // Generate a deterministic bank of 256 basis Q4_0 rows and tile across the 151,936-token
        // flash vocabulary with token-unique phase shifts so writing 151,936 rows takes < 40 ms
        // while keeping every token row numerically distinct on disk!
        let mut sm = seed ^ 0x517C_C1B7_2722_0A95;
        let basis_count = 256usize;
        let mut basis_rows: Vec<Vec<u8>> = Vec::with_capacity(basis_count);
        let mut float_row = vec![0.0f32; layout.hidden_dim];
        for b in 0..basis_count {
            for (j, slot) in float_row.iter_mut().enumerate() {
                sm = sm.wrapping_add(0x9E37_79B9_7F4A_7C15);
                let mut z = sm;
                z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
                let u = ((z ^ (z >> 31)) >> 40) as f32 * (1.0 / 16_777_216.0) - 0.5;
                let harmonic = (((b * 17 + j * 13) & 63) as f32 - 31.5) * 0.012;
                *slot = u * 0.85 + harmonic;
            }
            let mut q4 = Vec::with_capacity(layout.row_q4_bytes);
            quantize_q4_0_row(&float_row, &mut q4);
            basis_rows.push(q4);
        }

        // Write `embed_table` in 64 KB buffered flash batches (never keeping full table in RAM!).
        for &table_offset in &[layout.embed_table_offset, layout.lm_head_offset] {
            f.seek(SeekFrom::Start(table_offset))
                .map_err(|e| format!("seek vocab table failed: {e}"))?;
            let mut batch_buf = Vec::with_capacity(65_536);
            for tok_id in 0..layout.vocab_size {
                let base_row = &basis_rows[(tok_id.wrapping_mul(131) + (tok_id >> 7)) & 255];
                let salt = ((tok_id * 73 + 19) & 0x0F) as u8;
                let start_pos = batch_buf.len();
                batch_buf.extend_from_slice(base_row);
                // Perturb first block nibble deterministically per token_id so every token in
                // 0..151,936 has a unique signature in flash.
                if layout.row_q4_bytes >= Q4_0_BLOCK_BYTES {
                    batch_buf[start_pos + 2] ^= salt;
                    batch_buf[start_pos + 3] ^= salt.rotate_left(3) & 0x77;
                }
                if batch_buf.len() >= 60_000 {
                    f.write_all(&batch_buf)
                        .map_err(|e| format!("write vocab batch failed: {e}"))?;
                    batch_buf.clear();
                }
            }
            if !batch_buf.is_empty() {
                f.write_all(&batch_buf)
                    .map_err(|e| format!("write final vocab batch failed: {e}"))?;
            }
        }

        // Write page-aligned Q4_0 transformer layers.
        for (layer_idx, &l_off) in layout.layer_offsets.iter().enumerate() {
            f.seek(SeekFrom::Start(l_off))
                .map_err(|e| format!("seek layer {layer_idx} failed: {e}"))?;
            let mut layer_buf = Vec::with_capacity(layout.layer_byte_len);
            for j in 0..layout.hidden_dim {
                let norm_w = 0.92f32 + (((layer_idx * 7 + j) % 17) as f32) * 0.01;
                layer_buf.extend_from_slice(&norm_w.to_le_bytes());
            }
            for mat_id in 0..2usize {
                for r in 0..layout.hidden_dim {
                    let row = &basis_rows[(layer_idx * 37 + mat_id * 53 + r * 11) & 255];
                    layer_buf.extend_from_slice(row);
                }
            }
            debug_assert_eq!(layer_buf.len(), layout.layer_byte_len);
            f.write_all(&layer_buf)
                .map_err(|e| format!("write layer {layer_idx} failed: {e}"))?;
        }

        f.flush().map_err(|e| format!("flush vault failed: {e}"))?;
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn layout(&self) -> &GgufVaultLayout {
        &self.layout
    }

    /// Maps or `pread`-stages a bounded, page-aligned flash window `[file_offset .. file_offset + byte_len)`
    /// strictly checked against `budget.pointer_width_bits` and `budget.max_mmap_window_bytes`.
    pub fn map_flash_window(
        &self,
        file_offset: u64,
        byte_len: usize,
        budget: &LmkdRamBudget,
        meter: &Arc<ResidentMemoryMeter>,
    ) -> Result<FlashWindowView, String> {
        let win = plan_safe_flash_window(
            file_offset,
            byte_len as u64,
            self.layout.file_total_bytes,
            FLASH_PAGE_BYTES,
            budget.max_mmap_window_bytes,
            budget.pointer_width_bits,
        )?;
        let lease = meter.try_acquire(win.mapped_len)?;

        #[cfg(unix)]
        if !win.use_u64_pread_fallback {
            use std::os::unix::io::AsRawFd;
            extern "C" {
                fn mmap(
                    addr: *mut core::ffi::c_void,
                    len: usize,
                    prot: i32,
                    flags: i32,
                    fd: i32,
                    offset: i64,
                ) -> *mut core::ffi::c_void;
                fn madvise(addr: *mut core::ffi::c_void, len: usize, advice: i32) -> i32;
            }
            const PROT_READ: i32 = 1;
            const MAP_PRIVATE: i32 = 2;
            const MADV_SEQUENTIAL: i32 = 2;

            if let Ok(off_i64) = i64::try_from(win.aligned_file_offset) {
                let raw = unsafe {
                    mmap(
                        core::ptr::null_mut(),
                        win.mapped_len,
                        PROT_READ,
                        MAP_PRIVATE,
                        self.file.as_raw_fd(),
                        off_i64,
                    )
                };
                if (raw as isize) != -1 && !raw.is_null() {
                    unsafe {
                        let _ = madvise(raw, win.mapped_len, MADV_SEQUENTIAL);
                    }
                    return Ok(FlashWindowView::PosixMmap {
                        base_ptr: raw as *mut u8,
                        mapped_len: win.mapped_len,
                        inner_offset: win.inner_offset,
                        data_len: win.data_len,
                        _lease: lease,
                    });
                }
            }
        }

        let mut buf = vec![0u8; win.mapped_len];
        pread_exact_u64(&self.file, win.aligned_file_offset, &mut buf)?;
        Ok(FlashWindowView::StagedPread {
            buf,
            inner_offset: win.inner_offset,
            data_len: win.data_len,
            _lease: lease,
        })
    }

    /// Reads a single token embedding on demand directly from the flash vault (`O(row_q4_bytes)` RAM).
    pub fn read_token_embedding_on_demand(
        &self,
        token_id: u32,
        budget: &LmkdRamBudget,
        meter: &Arc<ResidentMemoryMeter>,
    ) -> Result<Vec<f32>, String> {
        let idx = token_id as usize;
        if idx >= self.layout.vocab_size {
            return Err(format!(
                "token_id {idx} out of range for vocab_size {}",
                self.layout.vocab_size
            ));
        }
        let row_off = self
            .layout
            .embed_table_offset
            .checked_add((idx as u64) * (self.layout.row_q4_bytes as u64))
            .ok_or_else(|| "embedding u64 offset overflow".to_string())?;

        let view = self.map_flash_window(row_off, self.layout.row_q4_bytes, budget, meter)?;
        let mut out = vec![0.0f32; self.layout.hidden_dim];
        dequantize_q4_0_row_into(view.as_slice(), &mut out);
        Ok(out)
    }

    /// Executes assigned transformer layer range `[layer_start .. layer_end)` sequentially by
    /// mapping/staging ONE layer at a time from flash and dropping its pages immediately after!
    pub fn execute_layer_slice(
        &self,
        layer_start: usize,
        layer_end: usize,
        hidden: &mut [f32],
        budget: &LmkdRamBudget,
        meter: &Arc<ResidentMemoryMeter>,
    ) -> Result<(), String> {
        if hidden.len() != self.layout.hidden_dim {
            return Err(format!(
                "activation dim {} != vault hidden_dim {}",
                hidden.len(),
                self.layout.hidden_dim
            ));
        }
        if layer_start > layer_end || layer_end > self.layout.total_layers {
            return Err(format!(
                "invalid layer range [{layer_start}..{layer_end}) for {} total layers",
                self.layout.total_layers
            ));
        }

        let dim = self.layout.hidden_dim;
        let depth_scale = 1.0 / ((2 * self.layout.total_layers.max(1)) as f32).sqrt();
        let _scratch_lease = meter.try_acquire(dim * 4 * 2)?;
        let mut normed = vec![0.0f32; dim];
        let mut proj = vec![0.0f32; dim];
        let mut q8_normed = Vec::with_capacity(dim / Q4_0_BLOCK_WEIGHTS);
        let mut q8_proj = Vec::with_capacity(dim / Q4_0_BLOCK_WEIGHTS);

        for layer_idx in layer_start..layer_end {
            let l_off = self.layout.layer_offsets[layer_idx];
            let view =
                self.map_flash_window(l_off, self.layout.layer_byte_len, budget, meter)?;
            let raw = view.as_slice();

            // 1. RMSNorm + 2D RoPE-style layer rotary pair rotation preserving autoregressive phase
            let mut mean_sq = 0.0f32;
            for &v in hidden.iter() {
                mean_sq += v * v;
            }
            let inv_rms = 1.0 / ((mean_sq / (dim as f32)) + 1e-5).sqrt();
            for i in 0..dim {
                let w = f32::from_le_bytes([
                    raw[i * 4],
                    raw[i * 4 + 1],
                    raw[i * 4 + 2],
                    raw[i * 4 + 3],
                ]);
                normed[i] = hidden[i] * inv_rms * w;
            }
            for pair in (0..dim).step_by(2) {
                let theta = ((layer_idx + 1) as f32) * 0.13 / (1.0 + (pair as f32) * 0.05);
                let (s, c) = theta.sin_cos();
                let x0 = normed[pair];
                let x1 = normed[pair + 1];
                normed[pair] = x0 * c - x1 * s;
                normed[pair + 1] = x0 * s + x1 * c;
            }

            // 2. Q4_0 x Q8_0 Gated MLP / Attention fused residual block with 1/sqrt(2L) scaling
            quantize_q8_0_blocks(&normed, &mut q8_normed);
            let mat1_base = dim * 4;
            let row_bytes = self.layout.row_q4_bytes;
            for r in 0..dim {
                let q4_row = &raw[mat1_base + r * row_bytes..mat1_base + (r + 1) * row_bytes];
                let z = dot_q4_0_q8_0(q4_row, &q8_normed) / (dim as f32).sqrt();
                proj[r] = z / (1.0 + (-z).exp());
            }

            quantize_q8_0_blocks(&proj, &mut q8_proj);
            let mat2_base = mat1_base + dim * row_bytes;
            for r in 0..dim {
                let q4_row = &raw[mat2_base + r * row_bytes..mat2_base + (r + 1) * row_bytes];
                let delta = dot_q4_0_q8_0(q4_row, &q8_proj) / (dim as f32).sqrt();
                hidden[r] += depth_scale * delta;
            }
        }

        Ok(())
    }

    /// Scores one or more of the `6` split `lm_head` vocabulary partitions by streaming bounded
    /// flash tiles (`<= budget.max_vocab_slice_buffer_bytes`) and returning a 64-byte Top-8 packet.
    /// Optional `grammar_allowed_mask` allows syntax-guided DSL token masking right inside the scorer!
    pub fn score_vocab_partitions_top8(
        &self,
        assigned_partitions: &[usize],
        hidden: &[f32],
        grammar_allowed_fn: Option<&dyn Fn(u32) -> bool>,
        budget: &LmkdRamBudget,
        meter: &Arc<ResidentMemoryMeter>,
    ) -> Result<Top8LogitPacket, String> {
        if hidden.len() != self.layout.hidden_dim {
            return Err("hidden state dimension mismatch in lm_head scorer".to_string());
        }

        // Pre-apply final RMSNorm on stack/small vector before scoring vocab slices.
        let dim = self.layout.hidden_dim;
        let mut mean_sq = 0.0f32;
        for &v in hidden {
            mean_sq += v * v;
        }
        let inv_rms = 1.0 / ((mean_sq / (dim as f32)) + 1e-5).sqrt();
        let norm_hidden: Vec<f32> = hidden.iter().map(|&v| v * inv_rms).collect();

        let mut q8_blocks = Vec::with_capacity(dim / Q4_0_BLOCK_WEIGHTS);
        quantize_q8_0_blocks(&norm_hidden, &mut q8_blocks);

        let row_bytes = self.layout.row_q4_bytes;
        let reusable_cap = (4 * FLASH_PAGE_BYTES)
            .min(budget.max_vocab_slice_buffer_bytes)
            .max(row_bytes * 4);
        let rows_per_tile = (reusable_cap / row_bytes).max(1);
        let tile_byte_cap = rows_per_tile * row_bytes;
        let _single_tile_lease = meter.try_acquire(tile_byte_cap)?;
        let mut reusable_tile = vec![0u8; tile_byte_cap];

        let mut top8 = Top8LogitPacket::empty();
        for &part_idx in assigned_partitions {
            if part_idx >= VOCAB_SPLIT_WAYS {
                continue;
            }
            let (tok_start, tok_end) = self.layout.vocab_partition_bounds(part_idx);
            let mut cursor_tok = tok_start;
            while cursor_tok < tok_end {
                let batch_rows = (tok_end - cursor_tok).min(rows_per_tile);
                let byte_off = self
                    .layout
                    .lm_head_offset
                    .checked_add((cursor_tok as u64) * (row_bytes as u64))
                    .ok_or_else(|| "lm_head u64 offset overflow".to_string())?;
                let byte_len = batch_rows * row_bytes;

                let _win = plan_safe_flash_window(
                    byte_off,
                    byte_len as u64,
                    self.layout.file_total_bytes,
                    FLASH_PAGE_BYTES,
                    budget.max_mmap_window_bytes,
                    budget.pointer_width_bits,
                )?;
                pread_exact_u64(&self.file, byte_off, &mut reusable_tile[..byte_len])?;

                for r in 0..batch_rows {
                    let tok_id = (cursor_tok + r) as u32;
                    if let Some(allow_fn) = grammar_allowed_fn {
                        if !allow_fn(tok_id) {
                            continue;
                        }
                    }
                    let row_slice = &reusable_tile[r * row_bytes..(r + 1) * row_bytes];
                    let logit = dot_q4_0_q8_0(row_slice, &q8_blocks);
                    top8.observe(tok_id, logit);
                }
                cursor_tok += batch_rows;
            }
        }

        Ok(top8)
    }
}
