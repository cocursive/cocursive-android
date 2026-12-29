// /android-app/app/src/main/kotlin/io/aethermesh/optimizer/BlackOledKeepAliveActivity.kt
package io.aethermesh.optimizer

import android.app.Activity
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.graphics.Color
import android.graphics.Typeface
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.view.Gravity
import android.view.View
import android.view.WindowInsets
import android.view.WindowInsetsController
import android.view.WindowManager
import android.widget.FrameLayout
import android.widget.TextView

/**
 * Steady `#000000` zero-flicker OLED keep-alive screen with a tiny, ultra-dim monospace status line
 * (including live `Ŧ` Compute Tokens balance when linked) that shifts position every 20 seconds
 * to prevent OLED burn-in. Tapping anywhere exits OLED mode cleanly.
 */
class BlackOledKeepAliveActivity : Activity() {

    companion object {
        const val ACTION_CLOSE_BLACK_OLED = "io.aethermesh.optimizer.ACTION_CLOSE_BLACK_OLED"
        private const val PIXEL_SHIFT_INTERVAL_MS = 20_000L
    }

    private lateinit var rootFrame: FrameLayout
    private lateinit var dimStatusLine: TextView
    private val mainHandler = Handler(Looper.getMainLooper())
    private var shiftIndex: Int = 0

    // 9-point burn-in drift slots: (Gravity, horizontalOffsetDp, verticalOffsetDp)
    private val driftAnchors = arrayOf(
        Triple(Gravity.TOP or Gravity.START, 20, 28),
        Triple(Gravity.TOP or Gravity.CENTER_HORIZONTAL, 0, 44),
        Triple(Gravity.TOP or Gravity.END, 22, 32),
        Triple(Gravity.CENTER_VERTICAL or Gravity.START, 24, -36),
        Triple(Gravity.CENTER, 0, 18),
        Triple(Gravity.CENTER_VERTICAL or Gravity.END, 24, 42),
        Triple(Gravity.BOTTOM or Gravity.START, 22, 38),
        Triple(Gravity.BOTTOM or Gravity.CENTER_HORIZONTAL, 0, 52),
        Triple(Gravity.BOTTOM or Gravity.END, 20, 34)
    )

    private val burnInShiftRunnable = object : Runnable {
        override fun run() {
            applyNextBurnInPosition()
            mainHandler.postDelayed(this, PIXEL_SHIFT_INTERVAL_MS)
        }
    }

    private val oledReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            when (intent?.action) {
                ACTION_CLOSE_BLACK_OLED -> {
                    finishSilently()
                }
                OptimizerForegroundService.ACTION_STATUS_BROADCAST -> {
                    refreshDimHudLine()
                }
            }
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        suppressActivityTransition(isClosing = false)

        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        val params = window.attributes
        params.screenBrightness = 0.0f
        window.attributes = params

        dimStatusLine = TextView(this).apply {
            textSize = 10f
            typeface = Typeface.MONOSPACE
            // Ultra-dim neutral slate (#2B3742 on #000000) so >99.9% of pixels emit 0 nits.
            setTextColor(Color.parseColor("#2B3742"))
            isClickable = false
            isFocusable = false
        }

        rootFrame = FrameLayout(this).apply {
            setBackgroundColor(Color.BLACK)
            addView(
                dimStatusLine,
                FrameLayout.LayoutParams(
                    FrameLayout.LayoutParams.WRAP_CONTENT,
                    FrameLayout.LayoutParams.WRAP_CONTENT
                )
            )
            setOnClickListener { exitOledModeByUserTap() }
        }

        setContentView(rootFrame)
        applyImmersiveFullscreen()
        applyNextBurnInPosition()
        refreshDimHudLine()
    }

    override fun onStart() {
        super.onStart()
        applyImmersiveFullscreen()
        refreshDimHudLine()

        val filter = IntentFilter().apply {
            addAction(ACTION_CLOSE_BLACK_OLED)
            addAction(OptimizerForegroundService.ACTION_STATUS_BROADCAST)
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            registerReceiver(oledReceiver, filter, Context.RECEIVER_NOT_EXPORTED)
        } else {
            registerReceiver(oledReceiver, filter)
        }

        mainHandler.removeCallbacks(burnInShiftRunnable)
        mainHandler.postDelayed(burnInShiftRunnable, PIXEL_SHIFT_INTERVAL_MS)
    }

    override fun onStop() {
        mainHandler.removeCallbacks(burnInShiftRunnable)
        runCatching { unregisterReceiver(oledReceiver) }
        super.onStop()
    }

    @Deprecated("Deprecated in Java")
    override fun onBackPressed() {
        exitOledModeByUserTap()
    }

    private fun exitOledModeByUserTap() {
        OptimizerForegroundService.setOledEnabledFromUi(this, enabled = false, notifyUi = true)
        finishSilently()
    }

    private fun finishSilently() {
        if (!isFinishing) {
            finish()
            suppressActivityTransition(isClosing = true)
        }
    }

    private fun suppressActivityTransition(isClosing: Boolean) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            val mode = if (isClosing) OVERRIDE_TRANSITION_CLOSE else OVERRIDE_TRANSITION_OPEN
            overrideActivityTransition(mode, 0, 0)
        } else {
            @Suppress("DEPRECATION")
            overridePendingTransition(0, 0)
        }
    }

    private fun refreshDimHudLine() {
        val snap = OptimizerForegroundService.readSnapshot()
        val hostLabel = extractCompactHost(snap.serverUrl)
        val tokenSegment = if (snap.minerLinked) {
            "  •  ${NativeBridge.formatComputeTokens(snap.accountBalanceMicro)}"
        } else {
            ""
        }
        dimStatusLine.text =
            "step ${snap.steps}$tokenSegment  •  ${"%.1f".format(snap.batteryTempC)}°C  •  ${snap.batteryPct}%  •  $hostLabel ${snap.forgeLinkState}  [tap to wake UI]"
    }

    private fun extractCompactHost(url: String): String {
        val noScheme = url.removePrefix("https://").removePrefix("http://")
        return noScheme.substringBefore('/').ifBlank { "cocursive.com" }
    }

    private fun applyNextBurnInPosition() {
        val density = resources.displayMetrics.density
        val (grav, dxDp, dyDp) = driftAnchors[shiftIndex % driftAnchors.size]
        shiftIndex = (shiftIndex + 1) % driftAnchors.size

        val dxPx = (dxDp * density).toInt()
        val dyPx = (dyDp * density).toInt()

        val lp = (dimStatusLine.layoutParams as? FrameLayout.LayoutParams)
            ?: FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.WRAP_CONTENT,
                FrameLayout.LayoutParams.WRAP_CONTENT
            )
        lp.gravity = grav
        val leftMargin = if ((grav and Gravity.START) == Gravity.START) dxPx else 0
        val rightMargin = if ((grav and Gravity.END) == Gravity.END) dxPx else 0
        val topMargin = when {
            (grav and Gravity.TOP) == Gravity.TOP -> dyPx
            dyPx < 0 -> -dyPx
            else -> 0
        }
        val bottomMargin = when {
            (grav and Gravity.BOTTOM) == Gravity.BOTTOM -> dyPx
            (grav and Gravity.TOP) != Gravity.TOP && dyPx > 0 -> dyPx
            else -> 0
        }
        lp.setMargins(leftMargin, topMargin, rightMargin, bottomMargin)
        dimStatusLine.layoutParams = lp
    }

    private fun applyImmersiveFullscreen() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.VANILLA_ICE_CREAM) {
                @Suppress("DEPRECATION")
                window.setDecorFitsSystemWindows(false)
            }
            window.insetsController?.let { controller ->
                controller.hide(WindowInsets.Type.statusBars() or WindowInsets.Type.navigationBars())
                controller.systemBarsBehavior =
                    WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
            }
        } else {
            @Suppress("DEPRECATION")
            rootFrame.systemUiVisibility = (
                View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY
                    or View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                    or View.SYSTEM_UI_FLAG_FULLSCREEN
                    or View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
                    or View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                )
        }
    }
}
