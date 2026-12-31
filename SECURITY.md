# Security Policy & Audit Guide

This document outlines the security architecture, sandboxing invariants, network transport guarantees, and vulnerability reporting procedure for the **CoCursive / AetherMesh Optimizer** Android NDK application (`io.aethermesh.optimizer`).

---

## 1. Execution Model & Strict Policy VM Sandboxing

A legitimate concern when auditing any sideloaded distributed-compute APK is whether the server can push arbitrary executable code to user devices. **By design, this application cannot download or execute native machine code, DEX bytecode, WebAssembly, or shell commands from the network.**

- **Fixed 13-Opcode Register Machine (`VmOp`)**: Candidates exchanged with `https://cocursive.com/api/apk-forge/*` are serialized JSON syntax trees (`PolicyProgram`) over a deterministic 16-register (`r0..r15`, `f32`) mathematical DSL consisting exclusively of 13 arithmetic/control opcodes:
  `LoadConst`, `Move`, `Add`, `Sub`, `Mul`, `Div`, `Min`, `Max`, `Clamp`, `Sqrt`, `Abs`, `SelectGt`, and `RepeatBlock`.
- **Hard 150-Step Fuel Meter**: Every Policy VM execution is strictly bounded to `MAX_VM_STEPS = 150` operations (`< 2.5 ms` even on legacy 32-bit Cortex-A53 cores). Unbounded loops are impossible.
- **No Syscalls, I/O, or Pointers in VM**: The Policy VM operates exclusively on a stack-allocated `[f32; 16]` array (`r0..r4` network telemetry inputs -> `r10..r14` transport control scalars). Any `NaN`, `Inf`, or out-of-range register index (`>= 16`) aborts evaluation immediately.

---

## 2. Network & TLS Transport Security

- **TLS Enforcement (`rustls` + `webpki-roots` & Android `network_security_config.xml`)**:
  - In Rust (`crates/apk-policy-synthesizer/src/forge_client.rs`), all public hosts automatically normalize to `https://` using pure-Rust `rustls` (`ring` crypto provider + Mozilla root certificates) and strict `256 KiB` response size caps (`MAX_HTTP_RESPONSE_BYTES`) with 8-second socket read/write timeouts.
  - In Android (`res/xml/network_security_config.xml`), `<base-config cleartextTrafficPermitted="false" />` blocks cleartext HTTP across the internet, allowing cleartext only on local device loopback (`127.0.0.1` / `localhost`).
- **Bearer Credential Protection**:
  - Pairing a device via a 6-character code (`POST /api/miner/pair/claim`) issues a scoped `ccw_...` (`MINE_ONLY`) worker bearer token. This token cannot access account settings, email, sessions, or token transfers on `cocursive.com`.
  - Stored exclusively in app-private `Context.MODE_PRIVATE` `SharedPreferences` (`android:allowBackup="false"`).
  - Automatically scrubbed/masked (`ccw_****xxxx`) in `Debug` implementations, UI views, and local broadcast telemetry JSON.
  - `ForgeHttpClient` refuses to attach `Authorization: Bearer` headers (or claim pairing tokens) on any non-loopback cleartext HTTP endpoint—strictly limiting cleartext loopback auth to `127.0.0.1`, `::1`, and `localhost` (excluding `10.0.2.2` and RFC1918 LAN IPs) and enforcing `network_security_config.xml` parity on Android POSIX sockets.
  - Optional smart-plug battery-guard webhooks (`dispatch_smart_plug_webhook`) are restricted strictly to private RFC1918 LAN / link-local / loopback IPs and cap inbound socket reads to `4,096` bytes (`.take(4096)`).

---

## 3. Safe Update Notification (Zero Self-Install Permissions)

- **No `REQUEST_INSTALL_PACKAGES`**: This application intentionally omits `REQUEST_INSTALL_PACKAGES` and never silently downloads or installs APK binaries in the background.
- **Mandatory SHA-256 & Prefix-Allowlisted HTTPS Intent**: `UpdateChecker.kt` queries `https://cocursive.com/api/apk/version` (5-second timeout, at startup and at most once every 6 hours), requires a valid 64-character hex `sha256` digest, and displays a banner with the expected **SHA-256** checksum. Tapping **Download Update (APK)** opens the user's system browser via `Intent.ACTION_VIEW` ONLY after verifying that the URL scheme is `https://`, contains no userinfo (`@`) or path traversal, and targets `cocursive.com` (`*.cocursive.com`) or `https://github.com/cocursive/...`.

---

## 4. Hardware & Battery Protection

- **Thermal Hysteresis**: Continuous battery sensor monitoring (`BatteryManager.EXTRA_TEMPERATURE`) automatically suspends native synthesis at `>= 37.5°C` and waits until the battery cools to `<= 34.0°C` before resuming.
- **Bounded Native Memory**: Native Flash-`mmap` windowing and LMKD budgeting cap resident memory (~33.5 MB peak RSS on 1 GB RAM tiers) to prevent Android Low-Memory Killer thrashing.

---

## 5. Reporting a Vulnerability

If you discover a security issue in either the Rust NDK crates or the Android Kotlin application:

1. **Do not** post live exploit payloads or active credentials in public issues.
2. Open a security advisory via GitHub's **Report a vulnerability** tab on this repository (or contact the CoCursive maintainers via `https://cocursive.com`), including reproduction steps, affected crate/file, and impact assessment.
3. We aim to acknowledge reports within 48 hours and publish verified fixes along with reproducible release SHA-256 hashes.
