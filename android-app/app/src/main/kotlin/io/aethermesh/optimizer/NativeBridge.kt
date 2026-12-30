// /android-app/app/src/main/kotlin/io/aethermesh/optimizer/NativeBridge.kt
package io.aethermesh.optimizer

import java.util.Locale

object NativeBridge {
    const val TOKEN_SYMBOL = "\u0166"

    private var libraryLoaded: Boolean = false

    init {
        try {
            System.loadLibrary("apk_jni_bridge")
            libraryLoaded = true
        } catch (_: UnsatisfiedLinkError) {
            libraryLoaded = false
        }
    }

    fun isNativeLoaded(): Boolean = libraryLoaded

    /**
     * Formats micro-tokens (`1 Ŧ = 1_000_000` micro-tokens) as `Ŧ X.XXXX`.
     */
    fun formatComputeTokens(microTokens: Long): String {
        val units = microTokens.coerceAtLeast(0L).toDouble() / 1_000_000.0
        return String.format(Locale.US, "%s %.4f", TOKEN_SYMBOL, units)
    }

    /**
     * Masks a `ccw_...` worker secret as `ccw_****...` for UI/debug safety.
     */
    fun maskWorkerToken(token: String?): String {
        val t = token?.trim().orEmpty()
        if (t.isEmpty()) return ""
        return if (t.startsWith("ccw_")) {
            if (t.length > 8) "ccw_****${t.takeLast(4)}" else "ccw_****"
        } else if (t.length > 6) {
            "${t.take(3)}****${t.takeLast(2)}"
        } else {
            "****"
        }
    }

    external fun nativeInitRingNode(configJson: String): String

    external fun nativeUpdateRuntimeConfig(
        serverUrl: String,
        displayIsOled: Boolean
    ): String

    external fun nativeClaimPairingCode(
        serverUrl: String,
        pairingCode: String,
        deviceName: String
    ): String

    external fun nativeFetchWorkerStatus(
        serverUrl: String,
        workerToken: String
    ): String

    external fun nativeSetWorkerToken(
        workerToken: String,
        accountHandle: String,
        deviceId: String
    ): String

    external fun nativeEvaluateHardwareTick(
        batteryTempCelsius: Float,
        batteryPercent: Int,
        activeComputeBatch: Boolean
    ): String

    external fun nativeRunForgeOptimizationStep(): String

    external fun nativeCheckpointAndShutdown(): String

    external fun nativeParseUpdateManifest(
        rawJson: String,
        currentVersionCode: Int
    ): String
}
