// /android-app/app/build.gradle.kts
import org.gradle.api.GradleException
import java.io.File
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.Properties

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

val keystorePropsRelPath = providers.gradleProperty("keystorePropertiesFile")
    .orNull
    ?.trim()
    ?.takeIf { it.isNotEmpty() }
    ?: "keystore.properties"
val keystorePropsFile = rootProject.file(keystorePropsRelPath)
val keystoreProps = Properties().apply {
    if (keystorePropsFile.exists()) {
        keystorePropsFile.inputStream().use { load(it) }
    }
}

val propStorePath = keystoreProps.getProperty("storeFile")?.trim().orEmpty()
val propStoreFile = if (propStorePath.isNotEmpty()) rootProject.file(propStorePath) else null

val envStorePath = System.getenv("ANDROID_KEYSTORE_PATH")?.trim().orEmpty()
val envStoreFile = if (envStorePath.isNotEmpty()) File(envStorePath) else null

val resolvedStoreFile: File? = when {
    propStoreFile != null && propStoreFile.exists() -> propStoreFile
    envStoreFile != null && envStoreFile.exists() -> envStoreFile
    else -> null
}
val resolvedStorePassword: String? = keystoreProps.getProperty("storePassword")?.trim()
    ?.takeIf { it.isNotEmpty() }
    ?: System.getenv("ANDROID_KEYSTORE_PASSWORD")?.trim()?.takeIf { it.isNotEmpty() }
val resolvedKeyAlias: String? = keystoreProps.getProperty("keyAlias")?.trim()
    ?.takeIf { it.isNotEmpty() }
    ?: System.getenv("ANDROID_KEY_ALIAS")?.trim()?.takeIf { it.isNotEmpty() }
val resolvedKeyPassword: String? = keystoreProps.getProperty("keyPassword")?.trim()
    ?.takeIf { it.isNotEmpty() }
    ?: System.getenv("ANDROID_KEY_PASSWORD")?.trim()?.takeIf { it.isNotEmpty() }

val hasReleaseSigning = resolvedStoreFile != null &&
    !resolvedStorePassword.isNullOrEmpty() &&
    !resolvedKeyAlias.isNullOrEmpty() &&
    !resolvedKeyPassword.isNullOrEmpty()

android {
    namespace = "io.aethermesh.optimizer"
    compileSdk = 35
    ndkVersion = "27.2.12479018"

    defaultConfig {
        applicationId = "io.aethermesh.optimizer"
        minSdk = 23
        targetSdk = 35
        versionCode = 10
        versionName = "0.4.5"

        ndk {
            abiFilters += listOf("arm64-v8a", "armeabi-v7a", "x86_64")
        }
    }

    signingConfigs {
        if (hasReleaseSigning) {
            create("release") {
                storeFile = resolvedStoreFile
                storePassword = resolvedStorePassword
                keyAlias = resolvedKeyAlias
                keyPassword = resolvedKeyPassword
                enableV1Signing = true
                enableV2Signing = true
                enableV3Signing = true
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            isShrinkResources = false
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro"
            )
            if (hasReleaseSigning) {
                signingConfig = signingConfigs.getByName("release")
            }
        }
        debug {
            isMinifyEnabled = false
        }
    }

    packaging {
        jniLibs {
            useLegacyPackaging = false
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_11
        targetCompatibility = JavaVersion.VERSION_11
    }

    kotlinOptions {
        jvmTarget = "11"
    }

    sourceSets {
        getByName("main") {
            java.srcDirs("src/main/kotlin")
            jniLibs.srcDirs("src/main/jniLibs")
        }
    }
}

base {
    archivesName.set("AetherMesh-Optimizer")
}

val repoRootDir: File = rootProject.projectDir.parentFile
val jniLibsDir: File = file("src/main/jniLibs")
val requiredAbis = mapOf(
    "arm64-v8a" to Triple(2, 183, "ELF64 AArch64"),
    "armeabi-v7a" to Triple(1, 40, "ELF32 ARM"),
    "x86_64" to Triple(2, 62, "ELF64 x86-64")
)
val skipCargoNdkBuild: Boolean = providers.gradleProperty("skipCargoNdkBuild")
    .orNull
    ?.trim()
    ?.equals("true", ignoreCase = true) == true

fun resolveCargoExecutable(): String {
    val isWin = System.getProperty("os.name").lowercase().contains("win")
    val exeName = if (isWin) "cargo.exe" else "cargo"
    val cargoHome = System.getenv("CARGO_HOME")?.trim().orEmpty()
    if (cargoHome.isNotEmpty()) {
        val candidate = File(cargoHome, "bin/$exeName")
        if (candidate.exists()) return candidate.absolutePath
    }
    val homeDir = System.getProperty("user.home").orEmpty()
    if (homeDir.isNotEmpty()) {
        val stdCargo = File(homeDir, ".cargo/bin/$exeName")
        if (stdCargo.exists()) return stdCargo.absolutePath
        val scoopCargo = File(homeDir, "scoop/persist/rustup-gnu/.cargo/bin/$exeName")
        if (scoopCargo.exists()) return scoopCargo.absolutePath
    }
    return "cargo"
}

val buildRustJniLibs = tasks.register<Exec>("buildRustJniLibs") {
    workingDir = repoRootDir
    val cargoExe = resolveCargoExecutable()
    val cargoBinDir = File(cargoExe).parentFile
    if (cargoBinDir != null && cargoBinDir.exists()) {
        val existingPath = System.getenv("PATH").orEmpty()
        environment("PATH", "${cargoBinDir.absolutePath}${File.pathSeparator}$existingPath")
    }

    val userHome = System.getProperty("user.home").orEmpty()
    val cargoHomePath = System.getenv("CARGO_HOME")?.takeIf { it.isNotBlank() }
        ?: File(userHome, ".cargo").absolutePath
    val rustupHomePath = System.getenv("RUSTUP_HOME")?.takeIf { it.isNotBlank() }
        ?: File(userHome, ".rustup").absolutePath

    val reproRustFlags = listOf(
        "-C link-arg=-Wl,-z,max-page-size=16384",
        "--remap-path-prefix=${repoRootDir.absolutePath}=/workspace",
        "--remap-path-prefix=$cargoHomePath=/cargo",
        "--remap-path-prefix=$rustupHomePath=/rustup"
    ).joinToString(" ")

    environment("CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS", reproRustFlags)
    environment("CARGO_TARGET_ARMV7_LINUX_ANDROIDEABI_RUSTFLAGS", reproRustFlags)
    environment("CARGO_TARGET_X86_64_LINUX_ANDROID_RUSTFLAGS", reproRustFlags)

    inputs.file(File(repoRootDir, "Cargo.toml"))
    inputs.file(File(repoRootDir, "Cargo.lock"))
    if (File(repoRootDir, "rust-toolchain.toml").exists()) {
        inputs.file(File(repoRootDir, "rust-toolchain.toml"))
    }
    inputs.files(
        fileTree(File(repoRootDir, "crates")) {
            include("**/Cargo.toml", "**/src/**/*.rs")
        }
    )
    outputs.files(requiredAbis.keys.map { abi -> File(jniLibsDir, "$abi/libapk_jni_bridge.so") })

    commandLine(
        cargoExe,
        "ndk",
        "--platform", "23",
        "-t", "arm64-v8a",
        "-t", "armeabi-v7a",
        "-t", "x86_64",
        "-o", jniLibsDir.absolutePath,
        "build",
        "--release",
        "--locked",
        "-p", "apk-jni-bridge"
    )
    isIgnoreExitValue = false
}

/**
 * Pure-JVM ELF binary verifier wired into `assembleDebug` & `assembleRelease`:
 * confirms all 3 ABI `.so` files exist, match expected ELF class & architecture, and enforce
 * `PT_LOAD` `p_align >= 16384` (`0x4000`, 16 KB page alignment for Android 15/16+) on every `LOAD` segment.
 */
val verifyRustJniLibs = tasks.register("verifyRustJniLibs") {
    if (!skipCargoNdkBuild) {
        dependsOn(buildRustJniLibs)
    }
    inputs.files(requiredAbis.keys.map { abi -> File(jniLibsDir, "$abi/libapk_jni_bridge.so") })

    doLast {
        for ((abi, expected) in requiredAbis) {
            val (expectedElfClass, expectedMachine, label) = expected
            val soFile = File(jniLibsDir, "$abi/libapk_jni_bridge.so")
            if (!soFile.exists() || soFile.length() < 64L) {
                throw GradleException("Missing or truncated JNI library for $abi: ${soFile.absolutePath}")
            }
            val bytes = soFile.readBytes()
            if (bytes[0] != 0x7F.toByte() ||
                bytes[1] != 'E'.code.toByte() ||
                bytes[2] != 'L'.code.toByte() ||
                bytes[3] != 'F'.code.toByte()
            ) {
                throw GradleException("Invalid ELF magic in ${soFile.absolutePath}")
            }
            val elfClass = bytes[4].toInt() and 0xFF
            val endian = bytes[5].toInt() and 0xFF
            if (elfClass != expectedElfClass || endian != 1) {
                throw GradleException(
                    "Unexpected ELF class/endian ($elfClass/$endian) in ${soFile.absolutePath}; expected $label"
                )
            }

            val buf = ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN)
            val machine = buf.getShort(18).toInt() and 0xFFFF
            if (machine != expectedMachine) {
                throw GradleException(
                    "Unexpected ELF e_machine=$machine in ${soFile.absolutePath}; expected $expectedMachine ($label)"
                )
            }

            val phoff: Int
            val phentsize: Int
            val phnum: Int
            if (elfClass == 2) {
                phoff = buf.getLong(32).toInt()
                phentsize = buf.getShort(54).toInt() and 0xFFFF
                phnum = buf.getShort(56).toInt() and 0xFFFF
            } else {
                phoff = buf.getInt(28)
                phentsize = buf.getShort(42).toInt() and 0xFFFF
                phnum = buf.getShort(44).toInt() and 0xFFFF
            }

            var loadSegments = 0
            for (i in 0 until phnum) {
                val base = phoff + i * phentsize
                val pType = buf.getInt(base)
                if (pType == 1) { // PT_LOAD
                    loadSegments += 1
                    val pAlign: Long = if (elfClass == 2) {
                        buf.getLong(base + 48)
                    } else {
                        buf.getInt(base + 28).toLong() and 0xFFFF_FFFFL
                    }
                    if (pAlign < 16384L || (pAlign % 16384L) != 0L) {
                        throw GradleException(
                            "16 KB ELF alignment check FAILED for $abi (${soFile.name}): PT_LOAD #$loadSegments has p_align=0x${pAlign.toString(16)} (< 0x4000)"
                        )
                    }
                }
            }
            if (loadSegments == 0) {
                throw GradleException("No PT_LOAD segments found in ${soFile.absolutePath}")
            }
            logger.lifecycle(
                "Verified $abi ($label): $loadSegments PT_LOAD segments aligned >= 16 KB (0x4000), size=${soFile.length()} B"
            )
        }
    }
}

tasks.matching {
    it.name == "mergeReleaseJniLibFolders" || it.name == "mergeDebugJniLibFolders"
}.configureEach {
    dependsOn(verifyRustJniLibs)
}
