// /android-app/app/build.gradle.kts
plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "io.aethermesh.optimizer"
    compileSdk = 35

    defaultConfig {
        applicationId = "io.aethermesh.optimizer"
        // Android 6.0 Marshmallow support for legacy 1 GB RAM 32-bit armeabi-v7a phones.
        minSdk = 23
        // Android 15+ compliance (specialUse|connectedDevice FGS, no 6-hour dataSync crash).
        targetSdk = 35
        versionCode = 2
        versionName = "0.2.0-phase2"

        ndk {
            abiFilters += listOf("arm64-v8a", "armeabi-v7a")
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
        }
        debug {
            isMinifyEnabled = false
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
    commandLine(
        "cargo",
        "ndk",
        "-t", "arm64-v8a",
        "-t", "armeabi-v7a",
        "-o", file("src/main/jniLibs").absolutePath,
        "build",
        "--release",
        "-p", "apk-jni-bridge"
    )
    isIgnoreExitValue = true
}
