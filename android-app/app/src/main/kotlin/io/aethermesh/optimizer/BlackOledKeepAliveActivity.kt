// /android-app/app/src/main/kotlin/io/aethermesh/optimizer/BlackOledKeepAliveActivity.kt
package io.aethermesh.optimizer

import android.app.Activity
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.graphics.Color
import android.os.Build
import android.os.Bundle
import android.view.View
import android.view.WindowManager

/**
 * Pure `#000000` zero-emission OLED pixel-off keep-alive screen.
 * Strictly gated by `apk-hardware-guard` to launch ONLY when:
 * `SoC == Qualcomm Snapdragon` AND `display_is_oled == true` AND an active compute batch is running.
 * Immediately finishes on IPS LCD phones, thermal pause, or idle polling.
 */
class BlackOledKeepAliveActivity : Activity() {

    companion object {
        const val ACTION_CLOSE_BLACK_OLED = "io.aethermesh.optimizer.ACTION_CLOSE_BLACK_OLED"
    }

    private val closeReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            if (intent?.action == ACTION_CLOSE_BLACK_OLED) {
                finish()
            }
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        val params = window.attributes
        params.screenBrightness = 0.0f
        window.attributes = params

        val pureBlackView = View(this).apply {
            setBackgroundColor(Color.BLACK)
            @Suppress("DEPRECATION")
            systemUiVisibility = (
                View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY
                    or View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                    or View.SYSTEM_UI_FLAG_FULLSCREEN
                )
            setOnClickListener { finish() }
        }
        setContentView(pureBlackView)
    }

    override fun onStart() {
        super.onStart()
        val filter = IntentFilter(ACTION_CLOSE_BLACK_OLED)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            registerReceiver(closeReceiver, filter, Context.RECEIVER_NOT_EXPORTED)
        } else {
            registerReceiver(closeReceiver, filter)
        }
    }

    override fun onStop() {
        runCatching { unregisterReceiver(closeReceiver) }
        super.onStop()
    }
}
