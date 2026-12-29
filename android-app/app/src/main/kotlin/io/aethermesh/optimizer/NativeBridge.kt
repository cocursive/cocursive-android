// /android-app/app/src/main/kotlin/io/aethermesh/optimizer/NativeBridge.kt
package io.aethermesh.optimizer

object NativeBridge {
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

    external fun nativeInitRingNode(configJson: String): String

    external fun nativeUpdateRuntimeConfig(
        serverUrl: String,
        displayIsOled: Boolean
    ): String

    external fun nativeEvaluateHardwareTick(
        batteryTempCelsius: Float,
        batteryPercent: Int,
        activeComputeBatch: Boolean
    ): String

    external fun nativeRunForgeOptimizationStep(): String

    external fun nativeCheckpointAndShutdown(): String
}
