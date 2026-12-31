# CoCursive / AetherMesh Optimizer — Android NDK (`v0.4.5`)

[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](LICENSE)
[![Android API](https://img.shields.io/badge/Android-6.0--16%20(API%2023--35)-3DDC84.svg)](android-app/app/build.gradle.kts)
[![NDK Page Size](https://img.shields.io/badge/ELF%20Page%20Alignment-16%20KB-5CE1E6.svg)](android-app/app/build.gradle.kts)

Native Rust NDK + zero-dependency Kotlin Android client for distributed **MAP-Elites Policy VM bytecode synthesis** and **Sign-Coherent Fast Walsh-Hadamard Transform (FWHT) activation quantization benchmarking** on [`https://cocursive.com`](https://cocursive.com).

Built for complete auditability: **zero third-party Maven/AndroidX UI bloat**, **zero ad/analytics SDKs**, **~33.5 MB native peak RSS**, and **reproducible GitHub Actions CI builds** across `arm64-v8a`, `armeabi-v7a`, and `x86_64` (16 KB ELF page-aligned for Android 15/16+).

---

## 1. What This APK Actually Does Today

When the user taps **Start Phone Mining**, `OptimizerForegroundService` runs a thermally guarded optimization cycle (paced at `>= 5.4 s` wall-clock intervals, ~11 batches/min) calling into `libapk_jni_bridge.so`:

1. **Pulls Current Bottleneck Network Regime (`GET /api/apk-forge/job`)**:
   - Retrieves the weakest of the 4 distributed inference transport regimes (`LocalLanFiber`, `RegionalCellular`, `TranscontinentalMobile`, `ConstrainedUpload`), live network telemetry (`rtt_ms`, `jitter_ms`, `upload_mbps`, `free_ram_mb`, `ema_accept_rate`), the incumbent Policy VM program, and recent failed hypotheses over TLS (`rustls` + HTTP/1.1 Keep-Alive).
2. **Synthesizes & Prunes Candidate Policy VM Bytecode (`crates/apk-policy-synthesizer`)**:
   - Uses deterministic synthetic `Q4_0` flash-partition token seeding and a 2-node `127.0.0.1` loopback Canary sandbox (`crates/apk-mmap-coder` — a bounded-RAM synthetic PRNG `64`-dim flash-window fixture, **not** trained LLM weights or multi-phone Wi-Fi inference), coupled with `NegativeConstraintFilter` failure masking, Tabu failure-archive repulsion, finite-difference surrogate sensitivity probing on live telemetry, and backward register-liveness dead-store pruning (`r5..r9, r15` scratch and `r10..r14` output overwrites).
   - Explores adaptive `{4, 6, 8}`-bit quantization and sign-coherent error-feedback decay `error_beta` in `[0.10, 0.88]`, metronome tick scheduling (`80..450 ms`), speculative Sequoia tree lookahead (`2..27` nodes), and GGPO rollback thresholds.
3. **Verifies Locally Against the 4-Hop Sign-Coherent FWHT Anchor Guard**:
   - Simulates 4-hop `25x` outlier activation compression using Radix-4 dyadic FWHT + IEEE-754 `f16` block scales + sign-coherent error feedback (`w = |x| / (|x| + 1.25 * |x - prev| + 1e-7)` on sign-preserving steps, `0.0` on sign flips), requiring `cosine_similarity >= 0.965` (`IMMUTABLE_ANCHOR_MIN_COSINE`) within `<= 150` VM steps and `< 64 MB` Canary sandbox memory.
4. **Submits Verified Candidates (`POST /api/apk-forge/submit`)**:
   - Submits distinct Anchor-verified `PolicyProgram` JSON payloads over HTTPS to `cocursive.com`. If the user optionally linked a 6-character pairing code (`XXX-XXX`), the device authenticates with a scoped `ccw_...` (`MINE_ONLY`) bearer token to credit CoCursive Compute Tokens (`Ŧ`) to their account.
5. **Enforces Strict Hardware & Battery Safety (`crates/apk-hardware-guard`)**:
   - Automatically pauses compute whenever battery temperature reaches **`>= 37.5°C`** and waits until cooling to **`<= 34.0°C`** before resuming.
   - Includes an optional burn-in-safe `#000000` OLED keep-alive screen (`BlackOledKeepAliveActivity`) with 20-second 9-anchor pixel shifting, gated by Rust's `enable_black_oled_activity` hardware/thermal supervisor (automatically dismissed during `>= 37.5°C` thermal cooldown and disabled on IPS LCD / non-OLED-eligible devices).

---

## 2. What This APK Does NOT Do

- **NO Cryptocurrency / PoW Hashing**: Does not run SHA-256/RandomX/Ethash/blockchain hashing or connect to crypto mining pools. Every cycle synthesizes and evaluates real transport control policies for distributed LLM split-inference.
- **NO Arbitrary Code Execution**: Never downloads or executes native `.so` binaries, DEX classes, shell scripts, or Wasm modules from the internet. Network payloads are strictly JSON data structures evaluated inside a fixed 13-opcode, 16-register `f32` interpreter capped at 150 steps.
- **NO Self-Updating / Silent APK Installation**: Does **not** request `REQUEST_INSTALL_PACKAGES`. Version checks (`UpdateChecker.kt`) only read a small JSON metadata endpoint over HTTPS, require a valid 64-character hex `sha256` digest, and display a UI banner with a browser link strictly restricted to `https://cocursive.com` (`*.cocursive.com`) or `https://github.com/cocursive/`.
- **NO Background Boot Persistence**: Does **not** request `RECEIVE_BOOT_COMPLETED`. The service runs **only** when explicitly started by the user and stops immediately when **Pause** is tapped in the app or notification shade.
- **NO Access to Personal Data or Sensors**: Zero access to contacts, SMS, call logs, GPS/location, photos/files, microphone, camera, device IMEI/serial, or advertising IDs.
- **NO Third-Party Telemetry / Tracking SDKs**: Zero Firebase, Google Play Services, Crashlytics, Facebook, or analytics dependencies.

---

## 3. Repository Layout

```text
.
├── Cargo.toml                         # Rust workspace (v0.4.5, MIT OR Apache-2.0)
├── rust-toolchain.toml                # Pinned Rust 1.101.0 toolchain & Android NDK targets
├── crates/
│   ├── apk-hardware-guard/            # /proc/meminfo LMKD RAM budget, cpuset pinning & 37.5°C/34.0°C thermal hysteresis
│   ├── apk-mmap-coder/                # Synthetic 64d Q4_0xQ8_0 flash-window fixture & 127.0.0.1 loopback Canary sandbox
│   ├── apk-policy-synthesizer/        # 13-opcode Policy VM, sign-coherent FWHT verifier, evolutionary DSL & rustls client
│   ├── apk-jni-bridge/                # Lock-decoupled, UTF-16/MUTF-8 panic-guarded C-ABI JNI bridge
│   └── apk-ring-cli/                  # Desktop CLI test harness (--bench-ring & --self-test-forge)
├── android-app/
│   ├── app/build.gradle.kts           # Zero-dependency Android SDK build (minSdk 23, targetSdk 35, 16 KB NDK alignment)
│   ├── keystore.properties.example    # Template for local release signing (optional; builds cleanly without keystore)
│   └── app/src/main/
│       ├── AndroidManifest.xml        # Minimal audited manifest + network_security_config
│       ├── res/xml/network_security_config.xml
│       └── kotlin/io/aethermesh/optimizer/
│           ├── MainActivity.kt                # 3-zone native UI + SHA-256 update banner
│           ├── OptimizerForegroundService.kt  # 5.4s adaptive-paced Foreground Service
│           ├── BlackOledKeepAliveActivity.kt  # Burn-in-safe #000000 OLED screen saver
│           ├── TaskManagerGraphView.kt        # Zero-GC Canvas throughput & thermal charts
│           ├── UpdateChecker.kt               # Domain-allowlisted HTTPS version checker
│           └── NativeBridge.kt                # JNI declarations & token masking helpers
└── .github/workflows/
    └── build-and-verify.yml           # Reproducible CI build, cargo test & SHA-256 verification log
```

---

## 4. Complete `AndroidManifest.xml` Permissions Audit

Every single `<uses-permission>` declared in [`AndroidManifest.xml`](android-app/app/src/main/AndroidManifest.xml) maps directly to an auditable code path:

| Permission | Protection Level | Exact Technical Purpose & Source Location |
| :--- | :--- | :--- |
| `android.permission.INTERNET` | Normal | HTTPS JSON communication (`GET /api/apk-forge/job`, `POST /api/apk-forge/submit`, `/api/miner/*`, `/api/apk/version`) with `https://cocursive.com` + local `127.0.0.1` Canary ring sockets (`forge_client.rs`, `UpdateChecker.kt`, `lan_ring.rs`). |
| `android.permission.ACCESS_WIFI_STATE` | Normal | Required alongside `WifiManager` service access on Android OEM builds for local LAN ring mode (`OptimizerForegroundService.kt`). |
| `android.permission.CHANGE_WIFI_MULTICAST_STATE` | Normal | Reserved solely for scoped UDP peer beacon scans (`withScopedUdpDiscoveryMulticastLock`); **`MulticastLock` is never held during normal 24/7 mining** to preserve Wi-Fi hardware packet filtering and battery life (`OptimizerForegroundService.kt`). |
| `android.permission.WAKE_LOCK` | Normal | Acquires `PowerManager.PARTIAL_WAKE_LOCK` (`AetherMesh::RingCpuLock`) strictly while the user-started Foreground Service is running so Policy VM synthesis continues with the screen off or in OLED Saver mode (`OptimizerForegroundService.kt`). Released immediately on **Pause** / `onDestroy()`. |
| `android.permission.FOREGROUND_SERVICE` | Normal | Required on Android 9+ (API 28+) to run a user-visible ongoing Foreground Service with an immediate **Pause** action in the notification shade. |
| `android.permission.FOREGROUND_SERVICE_SPECIAL_USE` | Normal | **Android 14/15/16 Compliance**: Android 15+ enforces a hard 6-hour OS termination crash on `dataSync` foreground services. Continuous user-initiated distributed compute nodes that do not fit media/camera/location categories must declare `specialUse` with `<property android:name="android.app.PROPERTY_SPECIAL_USE_FGS_SUBTYPE" ... />` and handle `Service.onTimeout()`. |
| `android.permission.FOREGROUND_SERVICE_CONNECTED_DEVICE` | Normal | Paired with `specialUse` (`foregroundServiceType="specialUse|connectedDevice"`) for peer-to-peer LAN ring / optional local smart-plug battery-guard (`25%..80%`) socket coordination under Android 14–16 FGS rules. |
| `android.permission.POST_NOTIFICATIONS` | Runtime (API 33+) | Displays the silent (`IMPORTANCE_LOW`, `setOnlyAlertOnce(true)`) live status notification showing tok/s, battery temperature, `Pause` / `OLED Saver` buttons, and `[Update vX.Y.Z available]` notices. |

---

## 5. Reproducible Build & SHA-256 Verification from Source

### Prerequisites
- **Rust** (`stable`, 1.81+) with Android cross-compilation targets:
  ```bash
  rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android
  cargo install cargo-ndk --locked
  ```
- **JDK 17** (e.g. Eclipse Temurin 17)
- **Android SDK** (`compileSdk = 35`) and **Android NDK `27.2.12479018`** (`ANDROID_HOME` and `ANDROID_NDK_HOME` exported)

### Step 1: Run the Full Rust Test Suite & 4-Phone Benchmark
```bash
cargo test --workspace
cargo run --release -p apk-ring-cli -- --bench-ring
cargo run --release -p apk-ring-cli -- --self-test-forge
```

### Step 2: Compile 16 KB Page-Aligned Native JNI Libraries (`.so`)
```bash
export CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS="-C link-arg=-Wl,-z,max-page-size=16384"
export CARGO_TARGET_ARMV7_LINUX_ANDROIDEABI_RUSTFLAGS="-C link-arg=-Wl,-z,max-page-size=16384"
export CARGO_TARGET_X86_64_LINUX_ANDROID_RUSTFLAGS="-C link-arg=-Wl,-z,max-page-size=16384"

cargo ndk \
  --platform 23 \
  -t arm64-v8a \
  -t armeabi-v7a \
  -t x86_64 \
  -o android-app/app/src/main/jniLibs \
  build --release -p apk-jni-bridge
```

### Step 3: Build the APK (No Keystore Required!)
`build.gradle.kts` compiles cleanly out-of-the-box without `keystore.properties`:
```bash
cd android-app
./gradlew assembleDebug assembleRelease --no-daemon
```
- Debug-signed installable APK: `android-app/app/build/outputs/apk/debug/AetherMesh-Optimizer-debug.apk`
- Unsigned release APK: `android-app/app/build/outputs/apk/release/AetherMesh-Optimizer-release-unsigned.apk`
- *(Maintainers / custom signing)*: Copy `android-app/keystore.properties.example` to `android-app/keystore.properties` (or set `ANDROID_KEYSTORE_PATH`, `ANDROID_KEYSTORE_PASSWORD`, `ANDROID_KEY_ALIAS`, `ANDROID_KEY_PASSWORD`) to output a V1/V2/V3-signed `AetherMesh-Optimizer-release.apk`.

### Step 4: Auditing an Official `AetherMesh-Optimizer.apk` Binary

Anyone can verify an APK downloaded from `https://cocursive.com/AetherMesh-Optimizer.apk` or GitHub Releases:

1. **Verify the APK SHA-256 Digest & Signing Certificate**:
   ```bash
   sha256sum AetherMesh-Optimizer.apk
   apksigner verify --print-certs -v AetherMesh-Optimizer.apk
   ```
2. **Unpack & Compare Native `libapk_jni_bridge.so` Libraries and 16 KB ELF Alignment**:
   Because `useLegacyPackaging = false` stores uncompressed, 16 KB page-aligned native libraries inside the ZIP container, you can extract and inspect them directly:
   ```bash
   unzip -q AetherMesh-Optimizer.apk -d unpacked_apk
   sha256sum unpacked_apk/lib/*/libapk_jni_bridge.so
   llvm-readelf -l unpacked_apk/lib/arm64-v8a/libapk_jni_bridge.so | grep LOAD
   ```
   Every `LOAD` segment on `arm64-v8a` and `x86_64` will report alignment `0x4000` (`16384` bytes).
3. **Inspect Decompiled Kotlin / Manifest (Unobfuscated by Design)**:
   Release builds intentionally set `isMinifyEnabled = false` in [`app/build.gradle.kts`](android-app/app/build.gradle.kts) so every class, method, and field name in `classes.dex` (`MainActivity`, `OptimizerForegroundService`, `UpdateChecker`, `BlackOledKeepAliveActivity`, `TaskManagerGraphView`, `NativeBridge`) remains 100% readable in [`jadx`](https://github.com/skylot/jadx) and matches this repository line for line:
   ```bash
   apkanalyzer manifest print AetherMesh-Optimizer.apk
   jadx -d jadx_audit AetherMesh-Optimizer.apk
   ```

---

## License

Dual-licensed under **[MIT](LICENSE)** or **[Apache-2.0](LICENSE)** at your option.
