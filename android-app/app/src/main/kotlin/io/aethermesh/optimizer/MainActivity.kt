// /android-app/app/src/main/kotlin/io/aethermesh/optimizer/MainActivity.kt
package io.aethermesh.optimizer

import android.app.Activity
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.os.BatteryManager
import android.os.Build
import android.os.Bundle
import android.view.View
import android.widget.Button
import android.widget.CheckBox
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import org.json.JSONObject
import java.io.File

class MainActivity : Activity() {

    private lateinit var serverInput: EditText
    private lateinit var webhookInput: EditText
    private lateinit var oledCheckbox: CheckBox

    // 2x2 Task Manager KPI header views
    private lateinit var kpiForgeLinkValue: TextView
    private lateinit var kpiForgeLinkSub: TextView
    private lateinit var kpiStepsValue: TextView
    private lateinit var kpiStepsSub: TextView
    private lateinit var kpiThroughputValue: TextView
    private lateinit var kpiThroughputSub: TextView
    private lateinit var kpiThermalValue: TextView
    private lateinit var kpiThermalSub: TextView

    // Two 60-tick HiDPI Task Manager Canvas charts
    private lateinit var throughputGraph: TaskManagerGraphView
    private lateinit var thermalGraph: TaskManagerGraphView

    // Compact collapsible raw JSON trace box
    private lateinit var traceHeaderView: TextView
    private lateinit var telemetryTraceView: TextView
    private var traceExpanded: Boolean = true

    private var suppressOledCheckboxDispatch: Boolean = false
    private var apkFileDecimalMb: Double = 0.0

    private val dashboardReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            when (intent?.action) {
                OptimizerForegroundService.ACTION_STATUS_BROADCAST -> {
                    val payload = intent.getStringExtra(OptimizerForegroundService.EXTRA_STATUS_JSON)
                    renderFromSnapshotAndPayload(payload, pushNewSampleFromBroadcast = true)
                }
                OptimizerForegroundService.ACTION_OLED_STATE_CHANGED -> {
                    val enabled = intent.getBooleanExtra(
                        OptimizerForegroundService.EXTRA_FORCE_OLED_PANEL,
                        false
                    )
                    setOledCheckboxSilently(enabled)
                }
            }
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        apkFileDecimalMb = runCatching {
            File(applicationInfo.sourceDir).length().toDouble() / 1_000_000.0
        }.getOrDefault(0.0)

        val dp = resources.displayMetrics.density
        val padOuter = (14f * dp).toInt()
        val gap = (8f * dp).toInt()

        val rootScroll = ScrollView(this).apply {
            setBackgroundColor(Color.parseColor("#080C12"))
            isFillViewport = true
        }
        val container = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(padOuter, (18f * dp).toInt(), padOuter, (22f * dp).toInt())
        }

        val title = TextView(this).apply {
            text = "COCURSIVE // AETHERMESH APK RING"
            textSize = 16.5f
            typeface = Typeface.create(Typeface.MONOSPACE, Typeface.BOLD)
            setTextColor(Color.parseColor("#5CE1E6"))
        }

        val subtitle = TextView(this).apply {
            text = "v0.3.1 • 1-8 GB RAM Qwen2.5-Coder Flash-mmap Forge • APK ${"%.2f".format(apkFileDecimalMb)} MB"
            textSize = 11f
            typeface = Typeface.MONOSPACE
            setTextColor(Color.parseColor("#8A99AD"))
            setPadding(0, (3f * dp).toInt(), 0, (10f * dp).toInt())
        }

        // Control Card (Server URL, Optional Smart-Plug Webhook, Live OLED Toggle, Start/Stop)
        val controlCard = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = createCardDrawable("#0E1420", "#1F2D40", 4f * dp)
            val p = (10f * dp).toInt()
            setPadding(p, p, p, p)
        }

        serverInput = EditText(this).apply {
            setText("https://cocursive.com")
            hint = "CoCursive Forge URL (https://cocursive.com or http:// LAN)"
            textSize = 12.5f
            typeface = Typeface.MONOSPACE
            setSingleLine(true)
            setTextColor(Color.WHITE)
            setHintTextColor(Color.parseColor("#5F6F82"))
        }

        webhookInput = EditText(this).apply {
            setText("")
            hint = "Optional Smart-Plug Webhook (http://192.168.1.50/plug)"
            textSize = 11.5f
            typeface = Typeface.MONOSPACE
            setSingleLine(true)
            setTextColor(Color.parseColor("#DCE3EC"))
            setHintTextColor(Color.parseColor("#5F6F82"))
        }

        oledCheckbox = CheckBox(this).apply {
            text = "OLED Black Keep-Alive (#000000 Zero-Flicker • Tap Screen to Wake)"
            textSize = 11.5f
            typeface = Typeface.MONOSPACE
            setTextColor(Color.parseColor("#D1D9E6"))
            isChecked = OptimizerForegroundService.isOledEnabled()
            setOnCheckedChangeListener { _, isChecked ->
                if (!suppressOledCheckboxDispatch) {
                    // Live-update running service immediately without requiring stop/restart!
                    OptimizerForegroundService.setOledEnabledFromUi(
                        this@MainActivity,
                        enabled = isChecked,
                        notifyUi = false
                    )
                }
            }
        }

        val buttonRow = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(0, (4f * dp).toInt(), 0, 0)
        }

        val startButton = Button(this).apply {
            text = "CONNECT COCURSIVE & START FORGE FGS"
            textSize = 11.5f
            typeface = Typeface.create(Typeface.MONOSPACE, Typeface.BOLD)
            setTextColor(Color.parseColor("#061018"))
            background = createCardDrawable("#5CE1E6", "#7CEBF0", 4f * dp)
            setOnClickListener { startRingService() }
        }

        val stopButton = Button(this).apply {
            text = "CHECKPOINT & STOP RING"
            textSize = 11f
            typeface = Typeface.MONOSPACE
            setTextColor(Color.parseColor("#D6DEE8"))
            background = createCardDrawable("#182232", "#2C3D55", 4f * dp)
            val lp = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply {
                topMargin = (6f * dp).toInt()
            }
            layoutParams = lp
            setOnClickListener { stopRingService() }
        }

        buttonRow.addView(startButton)
        buttonRow.addView(stopButton)
        controlCard.addView(serverInput)
        controlCard.addView(webhookInput)
        controlCard.addView(oledCheckbox)
        controlCard.addView(buttonRow)

        // =========================================================================
        // 2x2 Windows Task Manager KPI Header Grid
        // =========================================================================
        val kpiGrid = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            val lp = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply {
                topMargin = gap
            }
            layoutParams = lp
        }

        val kpiRow1 = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            weightSum = 2f
        }
        val (cardLink, linkVal, linkSub) = buildKpiTile("FORGE LINK", "IDLE", "https://cocursive.com", isLeft = true)
        val (cardSteps, stepsVal, stepsSub) = buildKpiTile("STEPS / PROMOTIONS", "0 / 0", "Canary: READY • Vault: 0.0 MB", isLeft = false)
        kpiForgeLinkValue = linkVal
        kpiForgeLinkSub = linkSub
        kpiStepsValue = stepsVal
        kpiStepsSub = stepsSub
        kpiRow1.addView(cardLink)
        kpiRow1.addView(cardSteps)

        val kpiRow2 = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            weightSum = 2f
            val lp = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply {
                topMargin = (6f * dp).toInt()
            }
            layoutParams = lp
        }
        val (cardTps, tpsVal, tpsSub) = buildKpiTile("THROUGHPUT / TPS", "0.00 tok/s", "Cosine: -- • Cell: WAN", isLeft = true)
        val (cardTherm, thermVal, thermSub) = buildKpiTile("THERMAL GUARD", "30.0°C / 37.5°C", "Battery: --% • READY", isLeft = false)
        kpiThroughputValue = tpsVal
        kpiThroughputSub = tpsSub
        kpiThermalValue = thermVal
        kpiThermalSub = thermSub
        kpiRow2.addView(cardTps)
        kpiRow2.addView(cardTherm)

        kpiGrid.addView(kpiRow1)
        kpiGrid.addView(kpiRow2)

        // =========================================================================
        // Two HiDPI 60-Tick Scrolling Windows Task Manager Canvas Charts
        // =========================================================================
        throughputGraph = TaskManagerGraphView(
            context = this,
            graphTitle = "FORGE COMPUTE & POLICY THROUGHPUT",
            unitSuffix = " tok/s",
            baseLineColor = Color.parseColor("#5CE1E6"),
            defaultMinY = 0f,
            defaultMaxFloorY = 50f
        ).apply {
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply {
                topMargin = gap
            }
        }

        thermalGraph = TaskManagerGraphView(
            context = this,
            graphTitle = "BATTERY THERMAL ENVELOPE (°C)",
            unitSuffix = "°C",
            baseLineColor = Color.parseColor("#A3F7BF"),
            defaultMinY = 22f,
            defaultMaxFloorY = 41f,
            throttleLineValue = 37.5f,
            throttleWarningStart = 35.5f
        ).apply {
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply {
                topMargin = gap
            }
        }

        // =========================================================================
        // Compact Collapsible Monospace Raw JSON Trace Box
        // =========================================================================
        val traceCard = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = createCardDrawable("#0B1019", "#1E2B3D", 4f * dp)
            val p = (9f * dp).toInt()
            setPadding(p, p, p, p)
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply {
                topMargin = gap
            }
        }

        traceHeaderView = TextView(this).apply {
            text = "[▼] RAW FORGE TELEMETRY JSON TRACE (tap to collapse)"
            textSize = 10.5f
            typeface = Typeface.create(Typeface.MONOSPACE, Typeface.BOLD)
            setTextColor(Color.parseColor("#7F91A8"))
            setOnClickListener {
                traceExpanded = !traceExpanded
                telemetryTraceView.visibility = if (traceExpanded) View.VISIBLE else View.GONE
                text = if (traceExpanded) {
                    "[▼] RAW FORGE TELEMETRY JSON TRACE (tap to collapse)"
                } else {
                    "[▶] RAW FORGE TELEMETRY JSON TRACE (tap to expand)"
                }
            }
        }

        telemetryTraceView = TextView(this).apply {
            text = buildInitialTelemetrySummary()
            textSize = 10.5f
            typeface = Typeface.MONOSPACE
            setTextColor(Color.parseColor("#A3F7BF"))
            setPadding(0, (6f * dp).toInt(), 0, 0)
            setTextIsSelectable(true)
        }

        traceCard.addView(traceHeaderView)
        traceCard.addView(telemetryTraceView)

        container.addView(title)
        container.addView(subtitle)
        container.addView(controlCard)
        container.addView(kpiGrid)
        container.addView(throughputGraph)
        container.addView(thermalGraph)
        container.addView(traceCard)

        rootScroll.addView(container)
        setContentView(rootScroll)
    }

    override fun onStart() {
        super.onStart()
        val filter = IntentFilter().apply {
            addAction(OptimizerForegroundService.ACTION_STATUS_BROADCAST)
            addAction(OptimizerForegroundService.ACTION_OLED_STATE_CHANGED)
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            registerReceiver(dashboardReceiver, filter, Context.RECEIVER_NOT_EXPORTED)
        } else {
            registerReceiver(dashboardReceiver, filter)
        }

        // Hydrate checkbox, 2x2 KPIs, and full 60-tick historical graphs immediately from service ring store!
        val snap = OptimizerForegroundService.readSnapshot()
        setOledCheckboxSilently(snap.oledEnabled)
        if (snap.historyCount > 0) {
            throughputGraph.setHistory(snap.tpsHistory, snap.historyCount)
            thermalGraph.setHistory(snap.tempHistory, snap.historyCount)
        } else {
            // Seed initial battery temperature reading before FGS starts so thermal card is live immediately.
            val (liveTempC, livePct) = probeLiveBattery()
            kpiThermalValue.text = "${"%.1f".format(liveTempC)}°C / 37.5°C"
            kpiThermalSub.text = "Battery: $livePct% • STANDBY"
        }
        renderFromSnapshotAndPayload(snap.lastRawJson.takeIf { it.isNotBlank() }, pushNewSampleFromBroadcast = false)
    }

    override fun onStop() {
        runCatching { unregisterReceiver(dashboardReceiver) }
        super.onStop()
    }

    private fun setOledCheckboxSilently(checked: Boolean) {
        if (oledCheckbox.isChecked == checked) return
        suppressOledCheckboxDispatch = true
        oledCheckbox.isChecked = checked
        suppressOledCheckboxDispatch = false
    }

    private fun renderFromSnapshotAndPayload(rawPayload: String?, pushNewSampleFromBroadcast: Boolean) {
        val snap = OptimizerForegroundService.readSnapshot()
        val parsed = rawPayload?.let { runCatching { JSONObject(it) }.getOrNull() }
        val eventName = parsed?.optString("event", "") ?: ""

        // 1. FORGE LINK KPI
        val linkState = when {
            snap.forgeLinkState == "ONLINE" -> "ONLINE"
            snap.forgeLinkState == "ERR" -> "ERR"
            snap.serviceRunning -> "SYNCING"
            else -> snap.forgeLinkState
        }
        kpiForgeLinkValue.text = linkState
        kpiForgeLinkValue.setTextColor(
            when (linkState) {
                "ONLINE" -> Color.parseColor("#59F09E")
                "SYNCING" -> Color.parseColor("#5CE1E6")
                "ERR" -> Color.parseColor("#FF6B6B")
                else -> Color.parseColor("#9AA5B4")
            }
        )
        val compactHost = snap.serverUrl.removePrefix("https://").removePrefix("http://")
            .substringBefore('/').ifBlank { "cocursive.com" }
        kpiForgeLinkSub.text = "$compactHost • ${abbreviateRegime(snap.activeRegime)}"

        // 2. STEPS / PROMOTIONS KPI
        kpiStepsValue.text = "${snap.steps} / ${snap.promotions}"
        val canaryTag = if (snap.canaryPassed) "PASS" else "WAIT"
        val vaultText = if (snap.vaultSizeDecimalMb > 0.0) {
            "${"%.1f".format(snap.vaultSizeDecimalMb)} MB"
        } else {
            "mmap ready"
        }
        kpiStepsSub.text = "Canary: $canaryTag • Vault: $vaultText"

        // 3. THROUGHPUT / TPS KPI
        kpiThroughputValue.text = "${"%.2f".format(snap.latestTps)} tok/s"
        val cosText = if (snap.anchorCosine > 0f) "%.4f".format(snap.anchorCosine) else "--"
        val incText = if (snap.incumbentTps > 0f) "%.1f".format(snap.incumbentTps) else "local"
        kpiThroughputSub.text = "Cos: $cosText • Inc: $incText"

        // 4. THERMAL GUARD KPI
        val tempC = if (snap.serviceRunning || snap.historyCount > 0) {
            snap.batteryTempC
        } else {
            probeLiveBattery().first
        }
        val battPct = if (snap.serviceRunning || snap.historyCount > 0) {
            snap.batteryPct
        } else {
            probeLiveBattery().second
        }
        kpiThermalValue.text = "${"%.1f".format(tempC)}°C / 37.5°C"
        kpiThermalValue.setTextColor(
            when {
                tempC >= 37.5f -> Color.parseColor("#FF5E5B")
                tempC >= 35.5f -> Color.parseColor("#FFB84D")
                else -> Color.parseColor("#A3F7BF")
            }
        )
        val thermTag = if (snap.thermalState.contains("Paused", ignoreCase = true)) {
            "COOLDOWN <=34°C"
        } else if (snap.serviceRunning) {
            "ACTIVE"
        } else {
            "STANDBY"
        }
        kpiThermalSub.text = "Battery: $battPct% • $thermTag"

        // Push new chart point only on step/cooldown broadcasts (hydration handles full buffer on resume).
        if (pushNewSampleFromBroadcast && (eventName == "forge_step" || eventName == "thermal_cooldown")) {
            throughputGraph.setHistory(snap.tpsHistory, snap.historyCount)
            thermalGraph.setHistory(snap.tempHistory, snap.historyCount)
        }

        if (!rawPayload.isNullOrBlank()) {
            telemetryTraceView.text = rawPayload
        }
    }

    private fun abbreviateRegime(regime: String): String = when (regime) {
        "TranscontinentalMobile" -> "WAN-Mobile"
        "ConstrainedUpload" -> "Low-Uplink"
        "RegionalCellular" -> "Regional-4G/5G"
        "LocalLanFiber" -> "LAN-Fiber"
        else -> regime
    }

    private fun buildKpiTile(
        label: String,
        initialValue: String,
        initialSub: String,
        isLeft: Boolean
    ): Triple<LinearLayout, TextView, TextView> {
        val dp = resources.displayMetrics.density
        val card = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = createCardDrawable("#0E1420", "#223044", 4f * dp)
            val p = (9f * dp).toInt()
            setPadding(p, (7f * dp).toInt(), p, (8f * dp).toInt())
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply {
                if (isLeft) {
                    rightMargin = (3f * dp).toInt()
                } else {
                    leftMargin = (3f * dp).toInt()
                }
            }
        }
        val hdr = TextView(this).apply {
            text = label
            textSize = 9.5f
            typeface = Typeface.create(Typeface.MONOSPACE, Typeface.BOLD)
            setTextColor(Color.parseColor("#73859C"))
        }
        val mainVal = TextView(this).apply {
            text = initialValue
            textSize = 14f
            typeface = Typeface.create(Typeface.MONOSPACE, Typeface.BOLD)
            setTextColor(Color.parseColor("#5CE1E6"))
            setSingleLine(true)
            setPadding(0, (2f * dp).toInt(), 0, (2f * dp).toInt())
        }
        val subVal = TextView(this).apply {
            text = initialSub
            textSize = 9.5f
            typeface = Typeface.MONOSPACE
            setTextColor(Color.parseColor("#8E9EB3"))
            setSingleLine(true)
        }
        card.addView(hdr)
        card.addView(mainVal)
        card.addView(subVal)
        return Triple(card, mainVal, subVal)
    }

    private fun createCardDrawable(fillHex: String, strokeHex: String, radiusPx: Float): GradientDrawable {
        val strokePx = (1.0f * resources.displayMetrics.density).toInt().coerceAtLeast(1)
        return GradientDrawable().apply {
            shape = GradientDrawable.RECTANGLE
            cornerRadius = radiusPx
            setColor(Color.parseColor(fillHex))
            setStroke(strokePx, Color.parseColor(strokeHex))
        }
    }

    private fun probeLiveBattery(): Pair<Float, Int> {
        val status = registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
        val tenths = status?.getIntExtra(BatteryManager.EXTRA_TEMPERATURE, 300) ?: 300
        val level = status?.getIntExtra(BatteryManager.EXTRA_LEVEL, 65) ?: 65
        val scale = (status?.getIntExtra(BatteryManager.EXTRA_SCALE, 100) ?: 100).coerceAtLeast(1)
        return Pair(tenths / 10.0f, ((level * 100) / scale).coerceIn(0, 100))
    }

    private fun buildInitialTelemetrySummary(): String {
        return "Native NDK Engine Loaded: ${NativeBridge.isNativeLoaded()}\n" +
            "CoCursive HTTPS Forge: https://cocursive.com\n" +
            "APK Package Size: ${"%.2f".format(apkFileDecimalMb)} MB (decimal)\n" +
            "Ready to join 2-4 phone Wi-Fi LAN ring."
    }

    private fun startRingService() {
        val url = serverInput.text.toString().trim().ifBlank { "https://cocursive.com" }
        val svcIntent = Intent(this, OptimizerForegroundService::class.java).apply {
            action = OptimizerForegroundService.ACTION_START_RING
            putExtra(OptimizerForegroundService.EXTRA_SERVER_URL, url)
            putExtra(OptimizerForegroundService.EXTRA_WEBHOOK_URL, webhookInput.text.toString().trim())
            putExtra(OptimizerForegroundService.EXTRA_FORCE_OLED_PANEL, oledCheckbox.isChecked)
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            startForegroundService(svcIntent)
        } else {
            startService(svcIntent)
        }
    }

    private fun stopRingService() {
        val stopIntent = Intent(this, OptimizerForegroundService::class.java).apply {
            action = OptimizerForegroundService.ACTION_STOP_RING
        }
        startService(stopIntent)
    }
}
