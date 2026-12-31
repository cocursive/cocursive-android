// /android-app/app/src/main/kotlin/io/aethermesh/optimizer/BlackOledKeepAliveActivity.kt
package io.aethermesh.optimizer

import android.app.Activity
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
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
import org.json.JSONObject

/**
 * Steady `#000000` zero-flicker OLED keep-alive screen with a drifting status HUD
 * (including live `Ŧ` Compute Tokens balance and thermal cooldown status) that shifts position
 * every 20 seconds to prevent OLED burn-in.
 *
 * Entry & Exit UX:
 * - Shows a 2.5s entry confirmation hint so the screen never looks crashed or powered off.
 * - 1st tap brightens the status pill for 3.0s ("peek" mode); 2nd tap within 3.0s (or Back) exits cleanly.
 */
class BlackOledKeepAliveActivity : Activity() {

    companion object {
        const val ACTION_CLOSE_BLACK_OLED = "io.aethermesh.optimizer.ACTION_CLOSE_BLACK_OLED"
        private const val PIXEL_SHIFT_INTERVAL_MS = 20_000L
        private const val ENTRY_HINT_DURATION_MS = 2_500L
        private const val PEEK_EXIT_WINDOW_MS = 3_000L
    }

    private lateinit var rootFrame: FrameLayout
    private lateinit var dimStatusLine: TextView
    private val mainHandler = Handler(Looper.getMainLooper())
    private var shiftIndex: Int = 0
    private var entryHintActive: Boolean = false
    private var peekArmedForExit: Boolean = false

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

    private val expireOverlayHintRunnable = Runnable {
        entryHintActive = false
        peekArmedForExit = false
        refreshDimHudLine()
    }

    private val oledReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            when (intent?.action) {
                ACTION_CLOSE_BLACK_OLED -> {
                    releaseKeepScreenOnAndFinish()
                }
                OptimizerForegroundService.ACTION_STATUS_BROADCAST -> {
                    val payload = intent.getStringExtra(OptimizerForegroundService.EXTRA_STATUS_JSON)
                    if (shouldDismissForThermalOrHardwareGuard(payload)) {
                        releaseKeepScreenOnAndFinish()
                    } else {
                        refreshDimHudLine()
                    }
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
            setTextColor(Color.parseColor("#2E3B47"))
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
            setOnClickListener { handleScreenTap() }
        }

        setContentView(rootFrame)
        applyImmersiveFullscreen()
        syncServiceOledFlagIfLaunchedDirectly()
        startEntryHintWindow()
    }

    override fun onNewIntent(intent: Intent?) {
        super.onNewIntent(intent)
        setIntent(intent)
        syncServiceOledFlagIfLaunchedDirectly()
        startEntryHintWindow()
    }

    override fun onStart() {
        super.onStart()
        if (shouldDismissForThermalOrHardwareGuard(null)) {
            OptimizerForegroundService.setOledEnabledFromUi(this, enabled = false, notifyUi = true)
            releaseKeepScreenOnAndFinish()
            return
        }
        applyImmersiveFullscreen()
        syncServiceOledFlagIfLaunchedDirectly()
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
        mainHandler.removeCallbacks(expireOverlayHintRunnable)
        peekArmedForExit = false
        entryHintActive = false
        runCatching { unregisterReceiver(oledReceiver) }
        super.onStop()
    }

    @Deprecated("Deprecated in Java")
    override fun onBackPressed() {
        exitOledModeByUserTap()
    }

    private fun syncServiceOledFlagIfLaunchedDirectly() {
        if (!OptimizerForegroundService.isOledEnabled()) {
            OptimizerForegroundService.setOledEnabledFromUi(
                context = this,
                enabled = true,
                notifyUi = true,
                alreadyShowingActivity = true
            )
        }
    }

    private fun startEntryHintWindow() {
        entryHintActive = true
        peekArmedForExit = false
        // Center the 2.5s entry confirmation so the user immediately sees OLED Saver is alive,
        // then drift across the 9 burn-in anchors every 20 seconds.
        shiftIndex = 4
        applyNextBurnInPosition()
        refreshDimHudLine()
        mainHandler.removeCallbacks(expireOverlayHintRunnable)
        mainHandler.postDelayed(expireOverlayHintRunnable, ENTRY_HINT_DURATION_MS)
    }

    private fun handleScreenTap() {
        if (peekArmedForExit) {
            mainHandler.removeCallbacks(expireOverlayHintRunnable)
            exitOledModeByUserTap()
            return
        }
        entryHintActive = false
        peekArmedForExit = true
        refreshDimHudLine()
        mainHandler.removeCallbacks(expireOverlayHintRunnable)
        mainHandler.postDelayed(expireOverlayHintRunnable, PEEK_EXIT_WINDOW_MS)
    }

    private fun shouldDismissForThermalOrHardwareGuard(rawJson: String?): Boolean {
        val snap = OptimizerForegroundService.readSnapshot()
        if (!snap.serviceRunning) return true
        if (snap.thermalState.contains("Paused", ignoreCase = true) || snap.batteryTempC >= 37.5f) {
            return true
        }
        if (!OptimizerForegroundService.isBlackOledAllowedByGuard()) {
            return true
        }
        val parsed = rawJson?.let { runCatching { JSONObject(it) }.getOrNull() }
        if (parsed != null && parsed.has("enable_black_oled_activity") &&
            !parsed.optBoolean("enable_black_oled_activity", true)
        ) {
            return true
        }
        return false
    }

    private fun exitOledModeByUserTap() {
        OptimizerForegroundService.setOledEnabledFromUi(this, enabled = false, notifyUi = true)
        releaseKeepScreenOnAndFinish()
    }

    private fun releaseKeepScreenOnAndFinish() {
        runCatching { window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON) }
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
        val isCooling = snap.thermalState.contains("Paused", ignoreCase = true) ||
            snap.batteryTempC >= 37.5f
        val battSegment = if (snap.isCharging) {
            "⚡ ${snap.batteryPct}%"
        } else {
            "${snap.batteryPct}%"
        }
        val tokenSegment = if (snap.minerLinked) {
            "  •  ${NativeBridge.formatComputeTokens(snap.accountBalanceMicro)}"
        } else {
            ""
        }

        val coreStatus = if (isCooling) {
            "⏸ Cooling ${"%.1f".format(snap.batteryTempC)}°C -> <=34°C$tokenSegment  •  $battSegment"
        } else {
            "● Mining$tokenSegment  •  ${"%.1f".format(snap.latestTps)} tok/s  •  ${"%.1f".format(snap.batteryTempC)}°C  •  $battSegment"
        }

        val dp = resources.displayMetrics.density
        when {
            peekArmedForExit -> {
                dimStatusLine.textSize = 11.5f
                dimStatusLine.setTextColor(Color.parseColor("#D0E2F4"))
                val padH = (12f * dp).toInt()
                val padV = (8f * dp).toInt()
                dimStatusLine.setPadding(padH, padV, padH, padV)
                dimStatusLine.background = createPillDrawable("#0B131E", "#2C425C", 6f * dp)
                dimStatusLine.text = "$coreStatus\nTap again within 3s to exit OLED Saver"
            }
            entryHintActive -> {
                dimStatusLine.textSize = 11f
                dimStatusLine.setTextColor(Color.parseColor("#98AFC7"))
                val padH = (12f * dp).toInt()
                val padV = (8f * dp).toInt()
                dimStatusLine.setPadding(padH, padV, padH, padV)
                dimStatusLine.background = createPillDrawable("#080E17", "#1F3044", 6f * dp)
                dimStatusLine.text =
                    "🌙 OLED Screen Saver Active\n$coreStatus\nTap once to peek • Tap twice to exit"
            }
            else -> {
                // Ultra-dim neutral slate (#2E3B47 on pure #000000) so >99.9% of pixels emit 0 nits.
                dimStatusLine.textSize = 10f
                dimStatusLine.setTextColor(Color.parseColor("#2E3B47"))
                dimStatusLine.setPadding(0, 0, 0, 0)
                dimStatusLine.background = null
                dimStatusLine.text = "$coreStatus  [tap to peek]"
            }
        }
    }

    private fun createPillDrawable(fillHex: String, strokeHex: String, radiusPx: Float): GradientDrawable {
        val strokePx = (1.0f * resources.displayMetrics.density).toInt().coerceAtLeast(1)
        return GradientDrawable().apply {
            shape = GradientDrawable.RECTANGLE
            cornerRadius = radiusPx
            setColor(Color.parseColor(fillHex))
            setStroke(strokePx, Color.parseColor(strokeHex))
        }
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
