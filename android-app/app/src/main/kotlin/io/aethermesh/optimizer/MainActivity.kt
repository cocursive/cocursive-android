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
import android.os.Handler
import android.os.Looper
import android.text.InputFilter
import android.text.InputType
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

    // MINER ACCOUNT // COMPUTE TOKENS (Ŧ) card views
    private lateinit var minerCardHeader: TextView
    private lateinit var minerUnlinkedGroup: LinearLayout
    private lateinit var pairingCodeInput: EditText
    private lateinit var linkAccountButton: Button
    private lateinit var minerUnlinkedStatus: TextView

    private lateinit var minerLinkedGroup: LinearLayout
    private lateinit var minerAccountHandleText: TextView
    private lateinit var minerAccountBalanceText: TextView
    private lateinit var minerPhoneEarnedText: TextView
    private lateinit var unlinkAccountButton: Button

    // 2x2 Task Manager KPI header views
    private lateinit var kpiForgeLinkHeader: TextView
    private lateinit var kpiForgeLinkValue: TextView
    private lateinit var kpiForgeLinkSub: TextView
    private lateinit var kpiStepsHeader: TextView
    private lateinit var kpiStepsValue: TextView
    private lateinit var kpiStepsSub: TextView
    private lateinit var kpiThroughputHeader: TextView
    private lateinit var kpiThroughputValue: TextView
    private lateinit var kpiThroughputSub: TextView
    private lateinit var kpiThermalHeader: TextView
    private lateinit var kpiThermalValue: TextView
    private lateinit var kpiThermalSub: TextView

    // Two 60-tick HiDPI Task Manager Canvas charts
    private lateinit var throughputGraph: TaskManagerGraphView
    private lateinit var thermalGraph: TaskManagerGraphView

    // Compact collapsible raw JSON trace box
    private lateinit var traceHeaderView: TextView
    private lateinit var telemetryTraceView: TextView
    private var traceExpanded: Boolean = true

    private val mainHandler = Handler(Looper.getMainLooper())
    private var suppressOledCheckboxDispatch: Boolean = false
    private var unlinkConfirmArmed: Boolean = false
    private var apkFileDecimalMb: Double = 0.0

    private val resetUnlinkConfirmRunnable = Runnable {
        unlinkConfirmArmed = false
        if (::unlinkAccountButton.isInitialized) {
            val dp = resources.displayMetrics.density
            unlinkAccountButton.text = "UNLINK"
            unlinkAccountButton.setTextColor(Color.parseColor("#E3E8F0"))
            unlinkAccountButton.background = createCardDrawable("#1E2838", "#344761", 4f * dp)
        }
    }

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
        OptimizerForegroundService.loadMinerCredentials(this)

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
            text = "v0.4.1 • 1-8 GB RAM Qwen2.5-Coder Forge • Compute Tokens (${NativeBridge.TOKEN_SYMBOL}) • ${"%.2f".format(apkFileDecimalMb)} MB"
            textSize = 10.8f
            typeface = Typeface.MONOSPACE
            setTextColor(Color.parseColor("#8A99AD"))
            setPadding(0, (3f * dp).toInt(), 0, (10f * dp).toInt())
        }

        // Control Card (Server URL, Smart-Plug Webhook, OLED Toggle, Miner Account Card, Start/Stop)
        val controlCard = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = createCardDrawable("#0E1420", "#1F2D40", 4f * dp)
            val p = (10f * dp).toInt()
            setPadding(p, p, p, p)
        }

        serverInput = EditText(this).apply {
            setText(OptimizerForegroundService.loadSavedServerUrl(this@MainActivity))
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
            textSize = 11.2f
            typeface = Typeface.MONOSPACE
            setTextColor(Color.parseColor("#D1D9E6"))
            isChecked = OptimizerForegroundService.isOledEnabled()
            setOnCheckedChangeListener { _, isChecked ->
                if (!suppressOledCheckboxDispatch) {
                    OptimizerForegroundService.setOledEnabledFromUi(
                        this@MainActivity,
                        enabled = isChecked,
                        notifyUi = false
                    )
                }
            }
        }

        // =========================================================================
        // Compact "MINER ACCOUNT // COMPUTE TOKENS (Ŧ)" Card right above Start buttons
        // =========================================================================
        val minerCard = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = createCardDrawable("#121A29", "#2C3E58", 4f * dp)
            val p = (9f * dp).toInt()
            setPadding(p, (8f * dp).toInt(), p, (9f * dp).toInt())
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply {
                topMargin = (6f * dp).toInt()
                bottomMargin = (4f * dp).toInt()
            }
        }

        minerCardHeader = TextView(this).apply {
            text = "MINER ACCOUNT // COMPUTE TOKENS (${NativeBridge.TOKEN_SYMBOL})"
            textSize = 10.5f
            typeface = Typeface.create(Typeface.MONOSPACE, Typeface.BOLD)
            setTextColor(Color.parseColor("#FFD166"))
        }

        // Unlinked sub-panel
        minerUnlinkedGroup = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(0, (4f * dp).toInt(), 0, 0)
        }

        val pairRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            weightSum = 10f
        }

        pairingCodeInput = EditText(this).apply {
            hint = "Code (e.g. K9P-4X2)"
            textSize = 12f
            typeface = Typeface.MONOSPACE
            setSingleLine(true)
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_CAP_CHARACTERS or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
            filters = arrayOf(InputFilter.AllCaps(), InputFilter.LengthFilter(16))
            setTextColor(Color.WHITE)
            setHintTextColor(Color.parseColor("#6B7C93"))
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 4.4f).apply {
                rightMargin = (6f * dp).toInt()
            }
        }

        linkAccountButton = Button(this).apply {
            text = "LINK DEVICE TO ACCOUNT"
            textSize = 10.5f
            typeface = Typeface.create(Typeface.MONOSPACE, Typeface.BOLD)
            setTextColor(Color.parseColor("#161204"))
            background = createCardDrawable("#FFD166", "#FFE094", 4f * dp)
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 5.6f)
            setOnClickListener { claimPairingCodeAsync() }
        }

        pairRow.addView(pairingCodeInput)
        pairRow.addView(linkAccountButton)

        minerUnlinkedStatus = TextView(this).apply {
            text = "Enter 6-char pairing code from cocursive.com to mine ${NativeBridge.TOKEN_SYMBOL} (anonymous unlinked contribution still works)."
            textSize = 9.8f
            typeface = Typeface.MONOSPACE
            setTextColor(Color.parseColor("#8E9EB3"))
            setPadding(0, (4f * dp).toInt(), 0, 0)
        }

        minerUnlinkedGroup.addView(pairRow)
        minerUnlinkedGroup.addView(minerUnlinkedStatus)

        // Linked sub-panel
        minerLinkedGroup = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            visibility = View.GONE
            setPadding(0, (5f * dp).toInt(), 0, 0)
        }

        val linkedTopRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            weightSum = 10f
        }

        val linkedDetailsCol = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 7.2f)
        }

        minerAccountHandleText = TextView(this).apply {
            text = "Account: cc1_..."
            textSize = 11f
            typeface = Typeface.MONOSPACE
            setTextColor(Color.parseColor("#C7D4E6"))
        }

        minerAccountBalanceText = TextView(this).apply {
            text = "Account Balance: ${NativeBridge.TOKEN_SYMBOL} 0.0000 Tokens"
            textSize = 13f
            typeface = Typeface.create(Typeface.MONOSPACE, Typeface.BOLD)
            setTextColor(Color.parseColor("#FFD166"))
            setPadding(0, (2f * dp).toInt(), 0, (2f * dp).toInt())
        }

        minerPhoneEarnedText = TextView(this).apply {
            text = "This Phone Earned: ${NativeBridge.TOKEN_SYMBOL} 0.0000"
            textSize = 10.5f
            typeface = Typeface.MONOSPACE
            setTextColor(Color.parseColor("#7EF2B1"))
        }

        linkedDetailsCol.addView(minerAccountHandleText)
        linkedDetailsCol.addView(minerAccountBalanceText)
        linkedDetailsCol.addView(minerPhoneEarnedText)

        unlinkAccountButton = Button(this).apply {
            text = "UNLINK"
            textSize = 10f
            typeface = Typeface.create(Typeface.MONOSPACE, Typeface.BOLD)
            setTextColor(Color.parseColor("#E3E8F0"))
            background = createCardDrawable("#1E2838", "#344761", 4f * dp)
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 2.8f)
            setOnClickListener { handleUnlinkButtonTap() }
        }

        linkedTopRow.addView(linkedDetailsCol)
        linkedTopRow.addView(unlinkAccountButton)
        minerLinkedGroup.addView(linkedTopRow)

        minerCard.addView(minerCardHeader)
        minerCard.addView(minerUnlinkedGroup)
        minerCard.addView(minerLinkedGroup)

        // Start / Stop Ring Action Buttons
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
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply {
                topMargin = (6f * dp).toInt()
            }
            setOnClickListener { stopRingService() }
        }

        buttonRow.addView(startButton)
        buttonRow.addView(stopButton)

        controlCard.addView(serverInput)
        controlCard.addView(webhookInput)
        controlCard.addView(oledCheckbox)
        controlCard.addView(minerCard)
        controlCard.addView(buttonRow)

        // =========================================================================
        // 2x2 Windows Task Manager KPI Header Grid
        // =========================================================================
        val kpiGrid = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply {
                topMargin = gap
            }
        }

        val kpiRow1 = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            weightSum = 2f
        }
        val tileLink = buildKpiTile("FORGE LINK", "IDLE", "https://cocursive.com", isLeft = true)
        val tileSteps = buildKpiTile("STEPS / PROMOTIONS", "0 / 0", "Canary: READY • Vault: 0.0 MB", isLeft = false)
        kpiForgeLinkHeader = tileLink.headerView
        kpiForgeLinkValue = tileLink.valueView
        kpiForgeLinkSub = tileLink.subView
        kpiStepsHeader = tileSteps.headerView
        kpiStepsValue = tileSteps.valueView
        kpiStepsSub = tileSteps.subView
        kpiRow1.addView(tileLink.cardView)
        kpiRow1.addView(tileSteps.cardView)

        val kpiRow2 = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            weightSum = 2f
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply {
                topMargin = (6f * dp).toInt()
            }
        }
        val tileTps = buildKpiTile("THROUGHPUT / TPS", "0.00 tok/s", "Cosine: -- • Cell: WAN", isLeft = true)
        val tileTherm = buildKpiTile("THERMAL GUARD", "30.0°C / 37.5°C", "Battery: --% • READY", isLeft = false)
        kpiThroughputHeader = tileTps.headerView
        kpiThroughputValue = tileTps.valueView
        kpiThroughputSub = tileTps.subView
        kpiThermalHeader = tileTherm.headerView
        kpiThermalValue = tileTherm.valueView
        kpiThermalSub = tileTherm.subView
        kpiRow2.addView(tileTps.cardView)
        kpiRow2.addView(tileTherm.cardView)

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

        val creds = OptimizerForegroundService.loadMinerCredentials(this)
        val snap = OptimizerForegroundService.readSnapshot()
        setOledCheckboxSilently(snap.oledEnabled)
        if (snap.historyCount > 0) {
            throughputGraph.setHistory(snap.tpsHistory, snap.historyCount)
            thermalGraph.setHistory(snap.tempHistory, snap.historyCount)
        } else {
            val (liveTempC, livePct) = probeLiveBattery()
            kpiThermalValue.text = "${"%.1f".format(liveTempC)}°C / 37.5°C"
            kpiThermalSub.text = "Battery: $livePct% • STANDBY"
        }
        renderFromSnapshotAndPayload(snap.lastRawJson.takeIf { it.isNotBlank() }, pushNewSampleFromBroadcast = false)

        // Refresh authoritative Compute Tokens (Ŧ) balance off-thread when linked!
        if (creds.isLinked && NativeBridge.isNativeLoaded()) {
            refreshWorkerMinerStatusAsync(creds.workerToken)
        }
    }

    override fun onStop() {
        mainHandler.removeCallbacks(resetUnlinkConfirmRunnable)
        runCatching { unregisterReceiver(dashboardReceiver) }
        super.onStop()
    }

    private fun claimPairingCodeAsync() {
        val code = pairingCodeInput.text.toString().trim().uppercase()
        if (code.length < 4) {
            minerUnlinkedStatus.setTextColor(Color.parseColor("#FF7B78"))
            minerUnlinkedStatus.text = "Enter a valid 6-character pairing code from cocursive.com (e.g. K9P-4X2)."
            return
        }
        if (!NativeBridge.isNativeLoaded()) {
            minerUnlinkedStatus.setTextColor(Color.parseColor("#FF7B78"))
            minerUnlinkedStatus.text = "Native NDK library not loaded on this ABI."
            return
        }

        val url = serverInput.text.toString().trim().ifBlank { "https://cocursive.com" }
        OptimizerForegroundService.saveServerUrl(this, url)
        val deviceName = OptimizerForegroundService.defaultDeviceNodeId()

        linkAccountButton.isEnabled = false
        linkAccountButton.text = "LINKING..."
        minerUnlinkedStatus.setTextColor(Color.parseColor("#5CE1E6"))
        minerUnlinkedStatus.text = "Claiming pairing code $code on $url..."

        Thread({
            val respJson = NativeBridge.nativeClaimPairingCode(url, code, deviceName)
            val parsed = runCatching { JSONObject(respJson) }.getOrNull()

            if (parsed != null && parsed.optBoolean("ok", false)) {
                val workerTok = parsed.optString("worker_token", "")
                val accountHandle = parsed.optString("account_handle", "")
                val deviceId = parsed.optString("device_id", "")
                val label = parsed.optString("label", deviceName)

                // Store secret token exclusively in MODE_PRIVATE SharedPreferences (never logged or broadcast).
                OptimizerForegroundService.saveClaimedMinerCredentials(
                    context = this@MainActivity,
                    workerToken = workerTok,
                    accountHandle = accountHandle,
                    deviceId = deviceId,
                    deviceLabel = label
                )

                // Immediately fetch initial Ŧ account & device balances.
                val statusJson = NativeBridge.nativeFetchWorkerStatus(url, workerTok)
                val statusParsed = runCatching { JSONObject(statusJson) }.getOrNull()
                if (statusParsed?.optBoolean("ok", false) == true) {
                    OptimizerForegroundService.persistCachedMinerBalances(
                        context = this@MainActivity,
                        accountBalanceMicro = statusParsed.optLong("account_balance_micro", 0L),
                        deviceEarnedMicro = statusParsed.optLong("device_earned_micro", 0L),
                        verifiedBatches = statusParsed.optLong("verified_batches", 0L),
                        promotionsWon = statusParsed.optLong("promotions_won", 0L)
                    )
                }

                mainHandler.post {
                    pairingCodeInput.setText("")
                    linkAccountButton.isEnabled = true
                    linkAccountButton.text = "LINK DEVICE TO ACCOUNT"
                    renderFromSnapshotAndPayload(null, pushNewSampleFromBroadcast = false)
                }
            } else {
                val errMsg = parsed?.optString("error", "Unknown pairing error") ?: respJson
                mainHandler.post {
                    linkAccountButton.isEnabled = true
                    linkAccountButton.text = "LINK DEVICE TO ACCOUNT"
                    minerUnlinkedStatus.setTextColor(Color.parseColor("#FF7B78"))
                    minerUnlinkedStatus.text = "Link failed: $errMsg"
                }
            }
        }, "cocursive-pair-claim-worker").start()
    }

    private fun refreshWorkerMinerStatusAsync(workerToken: String) {
        val url = serverInput.text.toString().trim().ifBlank { "https://cocursive.com" }
        Thread({
            val statusJson = NativeBridge.nativeFetchWorkerStatus(url, workerToken)
            val parsed = runCatching { JSONObject(statusJson) }.getOrNull()
            if (parsed?.optBoolean("ok", false) == true) {
                OptimizerForegroundService.persistCachedMinerBalances(
                    context = this@MainActivity,
                    accountBalanceMicro = parsed.optLong("account_balance_micro", 0L),
                    deviceEarnedMicro = parsed.optLong("device_earned_micro", 0L),
                    verifiedBatches = parsed.optLong("verified_batches", 0L),
                    promotionsWon = parsed.optLong("promotions_won", 0L)
                )
                mainHandler.post {
                    renderFromSnapshotAndPayload(statusJson, pushNewSampleFromBroadcast = false)
                }
            }
        }, "cocursive-status-refresh").start()
    }

    private fun handleUnlinkButtonTap() {
        val dp = resources.displayMetrics.density
        if (!unlinkConfirmArmed) {
            unlinkConfirmArmed = true
            unlinkAccountButton.text = "CONFIRM?"
            unlinkAccountButton.setTextColor(Color.parseColor("#180606"))
            unlinkAccountButton.background = createCardDrawable("#FF6B6B", "#FF9494", 4f * dp)
            mainHandler.removeCallbacks(resetUnlinkConfirmRunnable)
            mainHandler.postDelayed(resetUnlinkConfirmRunnable, 4_000L)
            return
        }

        mainHandler.removeCallbacks(resetUnlinkConfirmRunnable)
        resetUnlinkConfirmRunnable.run()
        OptimizerForegroundService.clearMinerCredentials(this)
        minerUnlinkedStatus.setTextColor(Color.parseColor("#8E9EB3"))
        minerUnlinkedStatus.text =
            "Device unlinked. Anonymous Forge contribution remains active; link a code anytime to earn ${NativeBridge.TOKEN_SYMBOL}."
        renderFromSnapshotAndPayload(null, pushNewSampleFromBroadcast = false)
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

        // Update Miner Account // Compute Tokens (Ŧ) Card
        if (snap.minerLinked) {
            minerCardHeader.text = "MINER ACCOUNT // COMPUTE TOKENS (${NativeBridge.TOKEN_SYMBOL})  [LINKED]"
            minerUnlinkedGroup.visibility = View.GONE
            minerLinkedGroup.visibility = View.VISIBLE

            val devTag = snap.deviceLabel.takeIf { it.isNotBlank() }
                ?: snap.deviceId.takeIf { it.isNotBlank() }
                ?: "ANDROID-NDK"
            minerAccountHandleText.text = "Account: ${snap.accountHandle}  •  $devTag"
            minerAccountBalanceText.text =
                "Account Balance: ${NativeBridge.formatComputeTokens(snap.accountBalanceMicro)} Tokens"
            val batchSuffix = if (snap.verifiedBatches > 0L) {
                "  (${snap.verifiedBatches} batches • ${snap.promotions} wins)"
            } else {
                ""
            }
            minerPhoneEarnedText.text =
                "This Phone Earned: ${NativeBridge.formatComputeTokens(snap.deviceEarnedMicro)}$batchSuffix"
        } else {
            minerCardHeader.text = "MINER ACCOUNT // COMPUTE TOKENS (${NativeBridge.TOKEN_SYMBOL})"
            minerLinkedGroup.visibility = View.GONE
            minerUnlinkedGroup.visibility = View.VISIBLE
        }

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
        kpiForgeLinkSub.text = if (snap.minerLinked) {
            "$compactHost • ${snap.accountHandle}"
        } else {
            "$compactHost • ${abbreviateRegime(snap.activeRegime)}"
        }

        // 2. COMPUTE TOKENS (Ŧ) / STEPS KPI
        if (snap.minerLinked) {
            kpiStepsHeader.text = "COMPUTE TOKENS (${NativeBridge.TOKEN_SYMBOL})"
            kpiStepsValue.text = NativeBridge.formatComputeTokens(snap.accountBalanceMicro)
            kpiStepsValue.setTextColor(Color.parseColor("#FFD166"))
            kpiStepsSub.text =
                "Phone: ${NativeBridge.formatComputeTokens(snap.deviceEarnedMicro)} • ${snap.steps}/${snap.promotions}"
        } else {
            kpiStepsHeader.text = "STEPS / PROMOTIONS"
            kpiStepsValue.text = "${snap.steps} / ${snap.promotions}"
            kpiStepsValue.setTextColor(Color.parseColor("#5CE1E6"))
            val canaryTag = if (snap.canaryPassed) "PASS" else "WAIT"
            val vaultText = if (snap.vaultSizeDecimalMb > 0.0) {
                "${"%.1f".format(snap.vaultSizeDecimalMb)} MB"
            } else {
                "mmap ready"
            }
            kpiStepsSub.text = "Canary: $canaryTag • Vault: $vaultText"
        }

        // 3. THROUGHPUT / TPS KPI
        kpiThroughputValue.text = "${"%.2f".format(snap.latestTps)} tok/s"
        val cosText = if (snap.anchorCosine > 0f) "%.4f".format(snap.anchorCosine) else "--"
        kpiThroughputSub.text = "Cos: $cosText • ${abbreviateRegime(snap.activeRegime)}"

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

    private data class KpiTileViews(
        val cardView: LinearLayout,
        val headerView: TextView,
        val valueView: TextView,
        val subView: TextView
    )

    private fun buildKpiTile(
        label: String,
        initialValue: String,
        initialSub: String,
        isLeft: Boolean
    ): KpiTileViews {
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
        return KpiTileViews(card, hdr, mainVal, subVal)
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
        val creds = OptimizerForegroundService.loadMinerCredentials(this)
        val authStatus = if (creds.isLinked) {
            "Linked (${creds.accountHandle} • ${NativeBridge.maskWorkerToken(creds.workerToken)})"
        } else {
            "Anonymous / Unlinked"
        }
        return "Native NDK Engine Loaded: ${NativeBridge.isNativeLoaded()}\n" +
            "CoCursive HTTPS Forge: https://cocursive.com\n" +
            "Miner Ledger Auth: $authStatus\n" +
            "APK Package Size: ${"%.2f".format(apkFileDecimalMb)} MB (decimal)\n" +
            "Ready to join 2-4 phone Wi-Fi LAN ring."
    }

    private fun startRingService() {
        val url = serverInput.text.toString().trim().ifBlank { "https://cocursive.com" }
        OptimizerForegroundService.saveServerUrl(this, url)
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
