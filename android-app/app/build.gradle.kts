// /android-app/app/build.gradle.kts
import java.io.File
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
        versionCode = 9
        versionName = "0.4.4"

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

tasks.register<Exec>("buildRustJniLibs") {
    workingDir = rootProject.projectDir.parentFile
    environment("CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS", "-C link-arg=-Wl,-z,max-page-size=16384")
    environment("CARGO_TARGET_ARMV7_LINUX_ANDROIDEABI_RUSTFLAGS", "-C link-arg=-Wl,-z,max-page-size=16384")
    environment("CARGO_TARGET_X86_64_LINUX_ANDROID_RUSTFLAGS", "-C link-arg=-Wl,-z,max-page-size=16384")
    commandLine(
        "cargo",
        "ndk",
        "--platform", "23",
        "-t", "arm64-v8a",
        "-t", "armeabi-v7a",
        "-t", "x86_64",
        "-o", file("src/main/jniLibs").absolutePath,
        "build",
        "--release",
        "-p", "apk-jni-bridge"
    )
    isIgnoreExitValue = false
}
