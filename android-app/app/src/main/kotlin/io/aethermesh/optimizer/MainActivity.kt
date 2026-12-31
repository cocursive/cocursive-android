// /android-app/app/src/main/kotlin/io/aethermesh/optimizer/MainActivity.kt
package io.aethermesh.optimizer

import android.Manifest
import android.app.Activity
import android.content.BroadcastReceiver
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.text.Editable
import android.text.InputFilter
import android.text.InputType
import android.text.Selection
import android.text.TextUtils
import android.text.TextWatcher
import android.view.Gravity
import android.view.KeyEvent
import android.view.View
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputMethodManager
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import org.json.JSONObject
import java.io.File
import java.util.Locale

class MainActivity : Activity() {

    companion object {
        private const val DEFAULT_SERVER_URL = "https://cocursive.com"
        private const val REQ_POST_NOTIFICATIONS = 4203
        private val HYPHENATED_PAIR_REGEX =
            Regex("(?<![A-Za-z0-9])([A-Za-z0-9]{3})\\s*-\\s*([A-Za-z0-9]{3})(?![A-Za-z0-9])")
        private val SIX_ALNUM_TOKEN_REGEX =
            Regex("(?<![A-Za-z0-9])([A-Za-z0-9]{6})(?![A-Za-z0-9])")
        private val URL_STRIP_REGEX = Regex("https?://\\S+")
    }

    // Optional Top Update Notification Card (shown only when version_code > currentVersionCode)
    private lateinit var updateBannerCard: LinearLayout
    private lateinit var updateBannerTitle: TextView
    private lateinit var updateBannerNotes: TextView
    private lateinit var updateShaBadge: TextView
    private lateinit var updateDownloadButton: Button
    private lateinit var updateGithubButton: Button

    // Zone 1: Hero Card views (Status + Live Ŧ Balance + 1-Tap Morphing Primary CTA + OLED Saver)
    private lateinit var heroCard: LinearLayout
    private lateinit var heroStatusPill: TextView
    private lateinit var heroPowerBadge: TextView
    private lateinit var heroBalanceLabel: TextView
    private lateinit var heroBalanceValue: TextView
    private lateinit var heroPhoneEarnedText: TextView
    private lateinit var primaryMiningButton: Button
    private lateinit var oledSaverButton: Button

    // Zone 2: Adaptive Account Pairing Card views
    private lateinit var pairingCard: LinearLayout
    private lateinit var minerUnlinkedGroup: LinearLayout
    private lateinit var pairingCodeInput: EditText
    private lateinit var linkAccountButton: Button
    private lateinit var minerUnlinkedStatus: TextView

    private lateinit var minerLinkedGroup: LinearLayout
    private lateinit var minerAccountHandleText: TextView
    private lateinit var unlinkAccountButton: Button

    // Zone 3: Plain-English 2x2 Performance & Safety Grid + 2 HiDPI Canvas Charts
    private lateinit var kpiSpeedValue: TextView
    private lateinit var kpiSpeedSub: TextView
    private lateinit var kpiThermalValue: TextView
    private lateinit var kpiThermalSub: TextView
    private lateinit var kpiWorkValue: TextView
    private lateinit var kpiWorkSub: TextView
    private lateinit var kpiPowerValue: TextView
    private lateinit var kpiPowerSub: TextView

    private lateinit var throughputGraph: TaskManagerGraphView
    private lateinit var thermalGraph: TaskManagerGraphView

    // Collapsible Advanced Diagnostics & Server Settings Drawer (collapsed by default)
    private lateinit var advancedHeaderTitle: TextView
    private lateinit var advancedCustomBadge: TextView
    private lateinit var advancedBody: LinearLayout
    private lateinit var serverInput: EditText
    private lateinit var webhookInput: EditText
    private lateinit var applySettingsStatus: TextView
    private lateinit var engineDiagView: TextView
    private lateinit var telemetryTraceView: TextView

    private val mainHandler = Handler(Looper.getMainLooper())
    private var isFormattingPairingCode: Boolean = false
    private var isClaimingPairingCode: Boolean = false
    private var startingOptimistic: Boolean = false
    private var advancedExpanded: Boolean = false
    private var unlinkConfirmArmed: Boolean = false
    private var apkFileDecimalMb: Double = 0.0

    private val clearStartingOptimisticRunnable = Runnable {
        if (startingOptimistic) {
            startingOptimistic = false
            renderFromSnapshotAndPayload(null, pushNewSampleFromBroadcast = false)
        }
    }

    private val resetUnlinkConfirmRunnable = Runnable {
        unlinkConfirmArmed = false
        if (::unlinkAccountButton.isInitialized) {
            val dp = resources.displayMetrics.density
            unlinkAccountButton.text = "Unlink"
            unlinkAccountButton.setTextColor(Color.parseColor("#C9D5E6"))
            unlinkAccountButton.background = createCardDrawable("#182334", "#2F425C", 6f * dp)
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
                    renderFromSnapshotAndPayload(null, pushNewSampleFromBroadcast = false)
                }
                UpdateChecker.ACTION_UPDATE_STATE_CHANGED -> {
                    refreshUpdateBanner()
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
        UpdateChecker.checkAtAppStartupAsync(this)

        val dp = resources.displayMetrics.density
        val padOuter = (14f * dp).toInt()
        val sectionGap = (10f * dp).toInt()

        val rootScroll = ScrollView(this).apply {
            setBackgroundColor(Color.parseColor("#080C12"))
            isFillViewport = true
        }
        val container = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(padOuter, (14f * dp).toInt(), padOuter, (22f * dp).toInt())
        }

        // =========================================================================
        // Compact Brand Header
        // =========================================================================
        val topHeaderRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }

        val titleView = TextView(this).apply {
            text = "CoCursive Miner"
            textSize = 18.5f
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(Color.parseColor("#F2F6FC"))
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
        }

        val versionPill = TextView(this).apply {
            text = "v${UpdateChecker.currentVersionName(this@MainActivity)}"
            textSize = 11f
            typeface = Typeface.create(Typeface.MONOSPACE, Typeface.BOLD)
            setTextColor(Color.parseColor("#5CE1E6"))
            background = createCardDrawable("#0F222E", "#1F4459", 999f)
            setPadding((9f * dp).toInt(), (3f * dp).toInt(), (9f * dp).toInt(), (3f * dp).toInt())
        }

        topHeaderRow.addView(titleView)
        topHeaderRow.addView(versionPill)

        val subtitleView = TextView(this).apply {
            text = "Earn Compute Tokens (${NativeBridge.TOKEN_SYMBOL}) on cocursive.com"
            textSize = 12f
            typeface = Typeface.DEFAULT
            setTextColor(Color.parseColor("#8C9DB3"))
            setPadding(0, (2f * dp).toInt(), 0, (10f * dp).toInt())
        }

        // =========================================================================
        // TOP UPDATE BANNER CARD (Hidden unless version_code > currentVersionCode)
        // =========================================================================
        updateBannerCard = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = createCardDrawable("#102233", "#5CE1E6", 10f * dp)
            val p = (12f * dp).toInt()
            setPadding(p, (11f * dp).toInt(), p, p)
            visibility = View.GONE
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply {
                bottomMargin = sectionGap
            }
        }

        updateBannerTitle = TextView(this).apply {
            text = "⬆  UPDATE AVAILABLE"
            textSize = 12.5f
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(Color.parseColor("#5CE1E6"))
        }

        updateBannerNotes = TextView(this).apply {
            text = ""
            textSize = 11.5f
            typeface = Typeface.DEFAULT
            setTextColor(Color.parseColor("#DCE7F5"))
            maxLines = 4
            ellipsize = TextUtils.TruncateAt.END
            setPadding(0, (4f * dp).toInt(), 0, (8f * dp).toInt())
        }

        updateShaBadge = TextView(this).apply {
            text = ""
            textSize = 10.5f
            typeface = Typeface.create(Typeface.MONOSPACE, Typeface.BOLD)
            setTextColor(Color.parseColor("#FFD166"))
            background = createCardDrawable("#09131F", "#2B435E", 6f * dp)
            val padH = (9f * dp).toInt()
            val padV = (6f * dp).toInt()
            setPadding(padH, padV, padH, padV)
            visibility = View.GONE
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply {
                bottomMargin = (9f * dp).toInt()
            }
        }

        val updateButtonsRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }

        updateDownloadButton = Button(this).apply {
            text = "Download Update (APK)"
            isAllCaps = false
            textSize = 12.5f
            typeface = Typeface.DEFAULT_BOLD
            minHeight = (40f * dp).toInt()
            setTextColor(Color.parseColor("#04131A"))
            background = createCardDrawable("#5CE1E6", "#84F2F6", 7f * dp)
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
        }

        updateGithubButton = Button(this).apply {
            text = "GitHub Release"
            isAllCaps = false
            textSize = 11.5f
            typeface = Typeface.DEFAULT_BOLD
            minHeight = (40f * dp).toInt()
            setTextColor(Color.parseColor("#D6E3F2"))
            background = createCardDrawable("#162538", "#355070", 7f * dp)
            visibility = View.GONE
            setPadding((12f * dp).toInt(), 0, (12f * dp).toInt(), 0)
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply {
                leftMargin = (8f * dp).toInt()
            }
        }

        updateButtonsRow.addView(updateDownloadButton)
        updateButtonsRow.addView(updateGithubButton)

        updateBannerCard.addView(updateBannerTitle)
        updateBannerCard.addView(updateBannerNotes)
        updateBannerCard.addView(updateShaBadge)
        updateBannerCard.addView(updateButtonsRow)

        // =========================================================================
        // ZONE 1: TOP HERO CARD (Status + Live Ŧ Balance + 1-Tap CTA + OLED Saver)
        // =========================================================================
        heroCard = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = createCardDrawable("#101826", "#24364E", 10f * dp)
            val p = (14f * dp).toInt()
            setPadding(p, (13f * dp).toInt(), p, p)
        }

        val heroTopRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }

        heroStatusPill = TextView(this).apply {
            text = "○  IDLE"
            textSize = 11.5f
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(Color.parseColor("#9AA8BA"))
            background = createCardDrawable("#172233", "#2B3D57", 999f)
            setPadding((10f * dp).toInt(), (4f * dp).toInt(), (10f * dp).toInt(), (4f * dp).toInt())
        }

        val heroSpacer = View(this).apply {
            layoutParams = LinearLayout.LayoutParams(0, 1, 1f)
        }

        heroPowerBadge = TextView(this).apply {
            text = "Battery --%"
            textSize = 11.5f
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(Color.parseColor("#A8B7CA"))
            gravity = Gravity.END
        }

        heroTopRow.addView(heroStatusPill)
        heroTopRow.addView(heroSpacer)
        heroTopRow.addView(heroPowerBadge)

        heroBalanceLabel = TextView(this).apply {
            text = "ACCOUNT BALANCE"
            textSize = 10.5f
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(Color.parseColor("#8A9BB0"))
            setPadding(0, (11f * dp).toInt(), 0, (1f * dp).toInt())
        }

        heroBalanceValue = TextView(this).apply {
            text = NativeBridge.formatComputeTokens(0L)
            textSize = 27f
            typeface = Typeface.create(Typeface.MONOSPACE, Typeface.BOLD)
            setTextColor(Color.parseColor("#FFD166"))
            setSingleLine(true)
        }

        heroPhoneEarnedText = TextView(this).apply {
            text = "Link your 6-character code below to earn ${NativeBridge.TOKEN_SYMBOL}"
            textSize = 12f
            typeface = Typeface.DEFAULT
            setTextColor(Color.parseColor("#9AA8BA"))
            setPadding(0, (2f * dp).toInt(), 0, (12f * dp).toInt())
        }

        primaryMiningButton = Button(this).apply {
            text = "▶  Start Phone Mining"
            isAllCaps = false
            textSize = 14.5f
            typeface = Typeface.DEFAULT_BOLD
            minHeight = (46f * dp).toInt()
            setTextColor(Color.parseColor("#04131A"))
            background = createCardDrawable("#5CE1E6", "#84F2F6", 8f * dp)
            setOnClickListener {
                if (OptimizerForegroundService.isServiceRunning()) {
                    stopRingService()
                } else {
                    handlePrimaryStartTap()
                }
            }
        }

        oledSaverButton = Button(this).apply {
            text = "🌙  OLED Screen Saver (Burn-In Safe)"
            isAllCaps = false
            textSize = 12.5f
            typeface = Typeface.DEFAULT_BOLD
            minHeight = (40f * dp).toInt()
            setTextColor(Color.parseColor("#D6E3F2"))
            background = createCardDrawable("#080D15", "#293B52", 8f * dp)
            visibility = View.GONE
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply {
                topMargin = (8f * dp).toInt()
            }
            setOnClickListener { enterOledScreenSaver() }
        }

        heroCard.addView(heroTopRow)
        heroCard.addView(heroBalanceLabel)
        heroCard.addView(heroBalanceValue)
        heroCard.addView(heroPhoneEarnedText)
        heroCard.addView(primaryMiningButton)
        heroCard.addView(oledSaverButton)

        // =========================================================================
        // ZONE 2: ADAPTIVE ACCOUNT PAIRING CARD (Unlinked Form <-> 1-Row Linked Pill)
        // =========================================================================
        pairingCard = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = createCardDrawable("#111A28", "#2B3E59", 10f * dp)
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply {
                topMargin = sectionGap
            }
        }

        // State 2A: Unlinked prominent pairing form
        minerUnlinkedGroup = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            val p = (12f * dp).toInt()
            setPadding(p, (11f * dp).toInt(), p, p)
        }

        val unlinkedHeader = TextView(this).apply {
            text = "LINK PHONE TO EARN ${NativeBridge.TOKEN_SYMBOL}"
            textSize = 11.5f
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(Color.parseColor("#FFD166"))
        }

        val unlinkedSub = TextView(this).apply {
            text = "Enter 6-character pairing code from cocursive.com"
            textSize = 11.5f
            typeface = Typeface.DEFAULT
            setTextColor(Color.parseColor("#95A5BA"))
            setPadding(0, (2f * dp).toInt(), 0, (8f * dp).toInt())
        }

        val pairRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            weightSum = 10f
        }

        pairingCodeInput = EditText(this).apply {
            hint = "XXX-XXX"
            textSize = 15f
            typeface = Typeface.create(Typeface.MONOSPACE, Typeface.BOLD)
            gravity = Gravity.CENTER
            setSingleLine(true)
            minHeight = (44f * dp).toInt()
            inputType = InputType.TYPE_CLASS_TEXT or
                InputType.TYPE_TEXT_FLAG_CAP_CHARACTERS or
                InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
            imeOptions = EditorInfo.IME_ACTION_DONE
            filters = arrayOf(InputFilter.LengthFilter(7))
            setTextColor(Color.WHITE)
            setHintTextColor(Color.parseColor("#586A80"))
            background = createCardDrawable("#080D15", "#2F425C", 7f * dp)
            setPadding((8f * dp).toInt(), (8f * dp).toInt(), (8f * dp).toInt(), (8f * dp).toInt())
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 4.7f).apply {
                rightMargin = (8f * dp).toInt()
            }

            addTextChangedListener(object : TextWatcher {
                override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) {}
                override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) {}
                override fun afterTextChanged(s: Editable?) {
                    if (isFormattingPairingCode || s == null) return
                    val formatted = formatAsPairingCode(s.toString())
                    if (formatted != s.toString()) {
                        isFormattingPairingCode = true
                        s.replace(0, s.length, formatted)
                        Selection.setSelection(s, s.length)
                        isFormattingPairingCode = false
                    }
                    updateLinkButtonLabelForInput(formatted)
                }
            })

            setOnEditorActionListener { _, actionId, event ->
                val isEnter = event?.keyCode == KeyEvent.KEYCODE_ENTER &&
                    event.action == KeyEvent.ACTION_DOWN
                if (actionId == EditorInfo.IME_ACTION_DONE || isEnter) {
                    handlePasteOrLinkTap(fromKeyboardDone = true)
                    true
                } else {
                    false
                }
            }
        }

        linkAccountButton = Button(this).apply {
            text = "📋  Paste & Link"
            isAllCaps = false
            textSize = 12.5f
            typeface = Typeface.DEFAULT_BOLD
            minHeight = (44f * dp).toInt()
            setTextColor(Color.parseColor("#171203"))
            background = createCardDrawable("#FFD166", "#FFE194", 7f * dp)
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 5.3f)
            setOnClickListener { handlePasteOrLinkTap(fromKeyboardDone = false) }
        }

        pairRow.addView(pairingCodeInput)
        pairRow.addView(linkAccountButton)

        minerUnlinkedStatus = TextView(this).apply {
            text = ""
            textSize = 11f
            typeface = Typeface.DEFAULT
            setTextColor(Color.parseColor("#8E9EB3"))
            visibility = View.GONE
            setPadding(0, (6f * dp).toInt(), 0, 0)
        }

        minerUnlinkedGroup.addView(unlinkedHeader)
        minerUnlinkedGroup.addView(unlinkedSub)
        minerUnlinkedGroup.addView(pairRow)
        minerUnlinkedGroup.addView(minerUnlinkedStatus)

        // State 2B: Linked 1-row compact account badge
        minerLinkedGroup = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            visibility = View.GONE
            val padH = (12f * dp).toInt()
            val padV = (8f * dp).toInt()
            setPadding(padH, padV, padH, padV)
        }

        minerAccountHandleText = TextView(this).apply {
            text = "🔗 cc1_..."
            textSize = 12.5f
            typeface = Typeface.create(Typeface.MONOSPACE, Typeface.BOLD)
            setTextColor(Color.parseColor("#D6E2F0"))
            setSingleLine(true)
            ellipsize = TextUtils.TruncateAt.END
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply {
                rightMargin = (8f * dp).toInt()
            }
        }

        unlinkAccountButton = Button(this).apply {
            text = "Unlink"
            isAllCaps = false
            textSize = 11.5f
            typeface = Typeface.DEFAULT_BOLD
            minWidth = 0
            minimumWidth = 0
            minHeight = (32f * dp).toInt()
            minimumHeight = (32f * dp).toInt()
            setPadding((12f * dp).toInt(), (5f * dp).toInt(), (12f * dp).toInt(), (5f * dp).toInt())
            setTextColor(Color.parseColor("#C9D5E6"))
            background = createCardDrawable("#182334", "#2F425C", 6f * dp)
            setOnClickListener { handleUnlinkButtonTap() }
        }

        minerLinkedGroup.addView(minerAccountHandleText)
        minerLinkedGroup.addView(unlinkAccountButton)

        pairingCard.addView(minerUnlinkedGroup)
        pairingCard.addView(minerLinkedGroup)

        // =========================================================================
        // ZONE 3: CLEAN PERFORMANCE CARDS & HI-DPI CHARTS
        // =========================================================================
        val kpiGrid = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply {
                topMargin = sectionGap
            }
        }

        val kpiRow1 = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            weightSum = 2f
        }
        val tileSpeed = buildKpiTile("LIVE SPEED", "0.0 tok/s", "Network: Standby", isLeft = true)
        val tileThermal = buildKpiTile("THERMAL SAFETY", "30.0°C  SAFE", "Auto-pauses at 37.5°C", isLeft = false)
        kpiSpeedValue = tileSpeed.valueView
        kpiSpeedSub = tileSpeed.subView
        kpiThermalValue = tileThermal.valueView
        kpiThermalSub = tileThermal.subView
        kpiRow1.addView(tileSpeed.cardView)
        kpiRow1.addView(tileThermal.cardView)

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
        val tileWork = buildKpiTile("VERIFIED WORK", "0 batches", "0 breakthroughs", isLeft = true)
        val tilePower = buildKpiTile("BATTERY & POWER", "--%  Battery", "Plug in for OLED mode", isLeft = false)
        kpiWorkValue = tileWork.valueView
        kpiWorkSub = tileWork.subView
        kpiPowerValue = tilePower.valueView
        kpiPowerSub = tilePower.subView
        kpiRow2.addView(tileWork.cardView)
        kpiRow2.addView(tilePower.cardView)

        kpiGrid.addView(kpiRow1)
        kpiGrid.addView(kpiRow2)

        throughputGraph = TaskManagerGraphView(
            context = this,
            graphTitle = "COMPUTE SPEED (tok/s)",
            unitSuffix = " tok/s",
            baseLineColor = Color.parseColor("#5CE1E6"),
            defaultMinY = 0f,
            defaultMaxFloorY = 50f
        ).apply {
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply {
                topMargin = (8f * dp).toInt()
            }
        }

        thermalGraph = TaskManagerGraphView(
            context = this,
            graphTitle = "BATTERY TEMPERATURE (°C)",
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
                topMargin = (8f * dp).toInt()
            }
        }

        // =========================================================================
        // COLLAPSIBLE DRAWER: Advanced Diagnostics & Server Settings (Collapsed by Default)
        // =========================================================================
        val advancedCard = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = createCardDrawable("#0C121C", "#1E2C40", 8f * dp)
            val p = (11f * dp).toInt()
            setPadding(p, (10f * dp).toInt(), p, (10f * dp).toInt())
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply {
                topMargin = sectionGap
            }
        }

        val advancedHeaderRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            minimumHeight = (28f * dp).toInt()
            setOnClickListener {
                advancedExpanded = !advancedExpanded
                advancedBody.visibility = if (advancedExpanded) View.VISIBLE else View.GONE
                advancedHeaderTitle.text = if (advancedExpanded) {
                    "▾  Advanced Diagnostics & Server Settings"
                } else {
                    "▸  Advanced Diagnostics & Server Settings"
                }
            }
        }

        advancedHeaderTitle = TextView(this).apply {
            text = "▸  Advanced Diagnostics & Server Settings"
            textSize = 12f
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(Color.parseColor("#9FB1C8"))
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
        }

        advancedCustomBadge = TextView(this).apply {
            text = "CUSTOM URL"
            textSize = 9.5f
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(Color.parseColor("#FFB84D"))
            background = createCardDrawable("#291D0D", "#61451B", 999f)
            setPadding((7f * dp).toInt(), (2f * dp).toInt(), (7f * dp).toInt(), (2f * dp).toInt())
            visibility = View.GONE
        }

        advancedHeaderRow.addView(advancedHeaderTitle)
        advancedHeaderRow.addView(advancedCustomBadge)

        advancedBody = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            visibility = View.GONE
            setPadding(0, (10f * dp).toInt(), 0, 0)
        }

        val serverLabel = TextView(this).apply {
            text = "Custom Node URL (defaults to https://cocursive.com)"
            textSize = 11f
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(Color.parseColor("#8E9EB3"))
            setPadding(0, 0, 0, (4f * dp).toInt())
        }

        val serverRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }

        serverInput = EditText(this).apply {
            setText(OptimizerForegroundService.loadSavedServerUrl(this@MainActivity))
            hint = DEFAULT_SERVER_URL
            textSize = 12f
            typeface = Typeface.MONOSPACE
            setSingleLine(true)
            setTextColor(Color.WHITE)
            setHintTextColor(Color.parseColor("#5F6F82"))
            background = createCardDrawable("#070B12", "#26364D", 6f * dp)
            setPadding((9f * dp).toInt(), (8f * dp).toInt(), (9f * dp).toInt(), (8f * dp).toInt())
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply {
                rightMargin = (6f * dp).toInt()
            }
        }

        val resetUrlButton = Button(this).apply {
            text = "Reset"
            isAllCaps = false
            textSize = 11.5f
            typeface = Typeface.DEFAULT_BOLD
            minWidth = 0
            minimumWidth = 0
            minHeight = (36f * dp).toInt()
            minimumHeight = (36f * dp).toInt()
            setPadding((11f * dp).toInt(), (6f * dp).toInt(), (11f * dp).toInt(), (6f * dp).toInt())
            setTextColor(Color.parseColor("#C9D5E6"))
            background = createCardDrawable("#172233", "#2F425C", 6f * dp)
            setOnClickListener {
                serverInput.setText(DEFAULT_SERVER_URL)
                applyCustomEndpointSettings(showSavedFeedback = true)
            }
        }

        serverRow.addView(serverInput)
        serverRow.addView(resetUrlButton)

        val webhookLabel = TextView(this).apply {
            text = "Optional Smart-Plug Webhook (LAN Battery Guard)"
            textSize = 11f
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(Color.parseColor("#8E9EB3"))
            setPadding(0, (9f * dp).toInt(), 0, (4f * dp).toInt())
        }

        webhookInput = EditText(this).apply {
            setText(OptimizerForegroundService.loadSavedWebhookUrl(this@MainActivity))
            hint = "http://192.168.1.50/plug (optional)"
            textSize = 11.5f
            typeface = Typeface.MONOSPACE
            setSingleLine(true)
            setTextColor(Color.parseColor("#DCE3EC"))
            setHintTextColor(Color.parseColor("#5F6F82"))
            background = createCardDrawable("#070B12", "#26364D", 6f * dp)
            setPadding((9f * dp).toInt(), (8f * dp).toInt(), (9f * dp).toInt(), (8f * dp).toInt())
        }

        val applySettingsButton = Button(this).apply {
            text = "Save Endpoint Settings"
            isAllCaps = false
            textSize = 12f
            typeface = Typeface.DEFAULT_BOLD
            minHeight = (38f * dp).toInt()
            setTextColor(Color.parseColor("#D6E3F2"))
            background = createCardDrawable("#162336", "#2E4360", 6f * dp)
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply {
                topMargin = (8f * dp).toInt()
            }
            setOnClickListener { applyCustomEndpointSettings(showSavedFeedback = true) }
        }

        applySettingsStatus = TextView(this).apply {
            text = ""
            textSize = 10.8f
            typeface = Typeface.DEFAULT
            setTextColor(Color.parseColor("#7EF2B1"))
            visibility = View.GONE
            setPadding(0, (4f * dp).toInt(), 0, 0)
        }

        engineDiagView = TextView(this).apply {
            text = ""
            textSize = 10.5f
            typeface = Typeface.MONOSPACE
            setTextColor(Color.parseColor("#92A4BA"))
            setPadding(0, (10f * dp).toInt(), 0, (6f * dp).toInt())
        }

        val rawJsonHeader = TextView(this).apply {
            text = "Sanitized Engine Telemetry JSON"
            textSize = 10.5f
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(Color.parseColor("#7F91A8"))
            setPadding(0, (2f * dp).toInt(), 0, (4f * dp).toInt())
        }

        telemetryTraceView = TextView(this).apply {
            text = buildInitialTelemetrySummary()
            textSize = 10f
            typeface = Typeface.MONOSPACE
            setTextColor(Color.parseColor("#92ECA8"))
            background = createCardDrawable("#070A10", "#1A2636", 6f * dp)
            val p = (8f * dp).toInt()
            setPadding(p, p, p, p)
            setTextIsSelectable(true)
        }

        advancedBody.addView(serverLabel)
        advancedBody.addView(serverRow)
        advancedBody.addView(webhookLabel)
        advancedBody.addView(webhookInput)
        advancedBody.addView(applySettingsButton)
        advancedBody.addView(applySettingsStatus)
        advancedBody.addView(engineDiagView)
        advancedBody.addView(rawJsonHeader)
        advancedBody.addView(telemetryTraceView)

        advancedCard.addView(advancedHeaderRow)
        advancedCard.addView(advancedBody)

        container.addView(topHeaderRow)
        container.addView(subtitleView)
        container.addView(updateBannerCard)
        container.addView(heroCard)
        container.addView(pairingCard)
        container.addView(kpiGrid)
        container.addView(throughputGraph)
        container.addView(thermalGraph)
        container.addView(advancedCard)

        rootScroll.addView(container)
        setContentView(rootScroll)
    }

    override fun onStart() {
        super.onStart()
        val filter = IntentFilter().apply {
            addAction(OptimizerForegroundService.ACTION_STATUS_BROADCAST)
            addAction(OptimizerForegroundService.ACTION_OLED_STATE_CHANGED)
            addAction(UpdateChecker.ACTION_UPDATE_STATE_CHANGED)
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            registerReceiver(dashboardReceiver, filter, Context.RECEIVER_NOT_EXPORTED)
        } else {
            registerReceiver(dashboardReceiver, filter)
        }

        refreshUpdateBanner()

        val creds = OptimizerForegroundService.loadMinerCredentials(this)
        val snap = OptimizerForegroundService.readSnapshot()
        if (snap.historyCount > 0) {
            throughputGraph.setHistory(snap.tpsHistory, snap.historyCount)
            thermalGraph.setHistory(snap.tempHistory, snap.historyCount)
        }
        renderFromSnapshotAndPayload(
            snap.lastRawJson.takeIf { it.isNotBlank() },
            pushNewSampleFromBroadcast = false
        )

        // Refresh authoritative Compute Tokens (Ŧ) balance off-thread when linked.
        if (creds.isLinked && NativeBridge.isNativeLoaded()) {
            refreshWorkerMinerStatusAsync(creds.workerToken)
        }
    }

    override fun onStop() {
        mainHandler.removeCallbacks(resetUnlinkConfirmRunnable)
        mainHandler.removeCallbacks(clearStartingOptimisticRunnable)
        runCatching { unregisterReceiver(dashboardReceiver) }
        super.onStop()
    }

    override fun onRequestPermissionsResult(
        requestCode: Int,
        permissions: Array<out String>,
        grantResults: IntArray
    ) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (requestCode == REQ_POST_NOTIFICATIONS &&
            grantResults.firstOrNull() == PackageManager.PERMISSION_GRANTED &&
            OptimizerForegroundService.isServiceRunning()
        ) {
            val refreshIntent = Intent(this, OptimizerForegroundService::class.java).apply {
                action = OptimizerForegroundService.ACTION_REFRESH_NOTIFICATION
            }
            runCatching { startService(refreshIntent) }
        }
    }

    private fun handlePrimaryStartTap() {
        hideKeyboard()
        startingOptimistic = true
        mainHandler.removeCallbacks(clearStartingOptimisticRunnable)
        mainHandler.postDelayed(clearStartingOptimisticRunnable, 2_500L)
        renderFromSnapshotAndPayload(null, pushNewSampleFromBroadcast = false)

        // Start foreground service immediately (never blocked on Android 13+ notification dialog).
        startRingService()

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            val granted = checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) ==
                PackageManager.PERMISSION_GRANTED
            if (!granted && !OptimizerForegroundService.hasPromptedNotificationPermission(this)) {
                OptimizerForegroundService.markNotificationPermissionPrompted(this)
                requestPermissions(
                    arrayOf(Manifest.permission.POST_NOTIFICATIONS),
                    REQ_POST_NOTIFICATIONS
                )
            }
        }
    }

    private fun enterOledScreenSaver() {
        val snap = OptimizerForegroundService.readSnapshot()
        if (!snap.serviceRunning) return
        val isCooling = snap.thermalState.contains("Paused", ignoreCase = true) ||
            snap.batteryTempC >= 37.5f
        if (isCooling || !OptimizerForegroundService.isBlackOledAllowedByGuard()) {
            return
        }
        hideKeyboard()
        val oledIntent = Intent(this, BlackOledKeepAliveActivity::class.java).apply {
            addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_NO_ANIMATION)
        }
        val launchedDirectly = runCatching { startActivity(oledIntent) }.isSuccess
        OptimizerForegroundService.setOledEnabledFromUi(
            context = this,
            enabled = true,
            notifyUi = true,
            alreadyShowingActivity = launchedDirectly
        )
    }

    private fun extractAlnumUpper(text: String): String {
        val sb = StringBuilder(6)
        for (ch in text) {
            if (ch in 'A'..'Z' || ch in '0'..'9') {
                sb.append(ch)
            } else if (ch in 'a'..'z') {
                sb.append(ch.uppercaseChar())
            }
            if (sb.length == 6) break
        }
        return sb.toString()
    }

    private fun formatAsPairingCode(raw: String): String {
        val alnum = extractAlnumUpper(raw)
        return if (alnum.length > 3) {
            "${alnum.substring(0, 3)}-${alnum.substring(3)}"
        } else {
            alnum
        }
    }

    private fun parseClipboardPairingCode(rawClip: String): String? {
        val trimmed = rawClip.trim()
        if (trimmed.isEmpty()) return null

        // 1. Exact 6-char code with optional whitespace/hyphen (e.g., "k9p4x2", "K9P-4X2", "K9P 4X2")
        val compact = trimmed.replace(" ", "").replace("-", "")
        if (compact.length == 6 && compact.all { it in 'A'..'Z' || it in 'a'..'z' || it in '0'..'9' }) {
            val upper = compact.uppercase(Locale.US)
            return "${upper.substring(0, 3)}-${upper.substring(3, 6)}"
        }

        // 2. Explicit XXX-XXX pattern inside copied sentence or URL snippet
        HYPHENATED_PAIR_REGEX.find(trimmed)?.let { m ->
            val p1 = m.groupValues[1].uppercase(Locale.US)
            val p2 = m.groupValues[2].uppercase(Locale.US)
            return "$p1-$p2"
        }

        // 3. Standalone 6-char uppercase/alphanumeric code after stripping URLs
        val withoutUrls = URL_STRIP_REGEX.replace(trimmed, " ")
        for (match in SIX_ALNUM_TOKEN_REGEX.findAll(withoutUrls)) {
            val token = match.groupValues[1]
            val hasDigit = token.any { it in '0'..'9' }
            val allUpper = token.all { it in 'A'..'Z' || it in '0'..'9' }
            if (hasDigit || allUpper) {
                val upper = token.uppercase(Locale.US)
                return "${upper.substring(0, 3)}-${upper.substring(3, 6)}"
            }
        }
        return null
    }

    private fun readPairingCodeFromClipboard(): String? {
        val cm = getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager ?: return null
        val clip = cm.primaryClip ?: return null
        if (clip.itemCount <= 0) return null
        val raw = clip.getItemAt(0)?.coerceToText(this)?.toString().orEmpty()
        return parseClipboardPairingCode(raw)
    }

    private fun updateLinkButtonLabelForInput(formattedInput: String) {
        if (isClaimingPairingCode || !::linkAccountButton.isInitialized) return
        val alnumLen = extractAlnumUpper(formattedInput).length
        linkAccountButton.text = if (alnumLen == 0) {
            "📋  Paste & Link"
        } else {
            "Link & Mine ▶"
        }
    }

    private fun showUnlinkedFeedback(message: String, colorHex: String) {
        minerUnlinkedStatus.setTextColor(Color.parseColor(colorHex))
        minerUnlinkedStatus.text = message
        minerUnlinkedStatus.visibility = if (message.isBlank()) View.GONE else View.VISIBLE
    }

    private fun handlePasteOrLinkTap(fromKeyboardDone: Boolean) {
        if (isClaimingPairingCode) return
        val currentAlnum = extractAlnumUpper(pairingCodeInput.text.toString())

        if (currentAlnum.isEmpty() && !fromKeyboardDone) {
            val clipCode = readPairingCodeFromClipboard()
            if (clipCode != null) {
                pairingCodeInput.setText(clipCode)
                Selection.setSelection(pairingCodeInput.text, pairingCodeInput.text.length)
                claimPairingCodeAsync(clipCode)
            } else {
                showUnlinkedFeedback(
                    "No 6-character code in clipboard — type XXX-XXX from cocursive.com.",
                    "#FFB84D"
                )
                pairingCodeInput.requestFocus()
                val imm = getSystemService(Context.INPUT_METHOD_SERVICE) as? InputMethodManager
                imm?.showSoftInput(pairingCodeInput, InputMethodManager.SHOW_IMPLICIT)
            }
            return
        }

        if (currentAlnum.length < 6) {
            showUnlinkedFeedback(
                "Enter all 6 characters of your pairing code (e.g. K9P-4X2).",
                "#FF7B78"
            )
            return
        }

        val formattedCode = "${currentAlnum.substring(0, 3)}-${currentAlnum.substring(3, 6)}"
        claimPairingCodeAsync(formattedCode)
    }

    private fun claimPairingCodeAsync(formattedCode: String) {
        if (!NativeBridge.isNativeLoaded()) {
            showUnlinkedFeedback("Native NDK compute engine is not loaded on this ABI.", "#FF7B78")
            return
        }

        val url = serverInput.text.toString().trim().ifBlank { DEFAULT_SERVER_URL }
        OptimizerForegroundService.saveServerUrl(this, url)
        val deviceName = OptimizerForegroundService.defaultDeviceNodeId()

        isClaimingPairingCode = true
        linkAccountButton.isEnabled = false
        linkAccountButton.text = "Linking..."
        showUnlinkedFeedback("Linking $formattedCode on ${extractCompactHost(url)}...", "#5CE1E6")

        Thread({
            val respJson = NativeBridge.nativeClaimPairingCode(url, formattedCode, deviceName)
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
                    isClaimingPairingCode = false
                    pairingCodeInput.setText("")
                    pairingCodeInput.clearFocus()
                    hideKeyboard()
                    linkAccountButton.isEnabled = true
                    updateLinkButtonLabelForInput("")
                    showUnlinkedFeedback("", "#8E9EB3")
                    renderFromSnapshotAndPayload(null, pushNewSampleFromBroadcast = false)

                    // Auto-start phone mining immediately after successful pairing!
                    if (!OptimizerForegroundService.isServiceRunning()) {
                        handlePrimaryStartTap()
                    }
                }
            } else {
                val errMsg = parsed?.optString("error", "Unknown pairing error") ?: respJson
                mainHandler.post {
                    isClaimingPairingCode = false
                    linkAccountButton.isEnabled = true
                    updateLinkButtonLabelForInput(pairingCodeInput.text.toString())
                    showUnlinkedFeedback("Link failed: $errMsg", "#FF7B78")
                }
            }
        }, "cocursive-pair-claim-worker").start()
    }

    private fun refreshWorkerMinerStatusAsync(workerToken: String) {
        val url = serverInput.text.toString().trim().ifBlank { DEFAULT_SERVER_URL }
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
            unlinkAccountButton.text = "Confirm?"
            unlinkAccountButton.setTextColor(Color.parseColor("#180606"))
            unlinkAccountButton.background = createCardDrawable("#FF6B6B", "#FF9494", 6f * dp)
            mainHandler.removeCallbacks(resetUnlinkConfirmRunnable)
            mainHandler.postDelayed(resetUnlinkConfirmRunnable, 4_000L)
            return
        }

        mainHandler.removeCallbacks(resetUnlinkConfirmRunnable)
        resetUnlinkConfirmRunnable.run()
        OptimizerForegroundService.clearMinerCredentials(this)
        showUnlinkedFeedback(
            "Phone unlinked. Enter a new 6-character code anytime to earn ${NativeBridge.TOKEN_SYMBOL}.",
            "#8E9EB3"
        )
        renderFromSnapshotAndPayload(null, pushNewSampleFromBroadcast = false)
    }

    private fun applyCustomEndpointSettings(showSavedFeedback: Boolean) {
        val cleanServer = serverInput.text.toString().trim().ifBlank { DEFAULT_SERVER_URL }
        val cleanWebhook = webhookInput.text.toString().trim()
        serverInput.setText(cleanServer)
        OptimizerForegroundService.saveServerUrl(this, cleanServer)
        OptimizerForegroundService.saveWebhookUrl(this, cleanWebhook)
        hideKeyboard()

        if (OptimizerForegroundService.isServiceRunning()) {
            startRingService()
        }

        if (showSavedFeedback) {
            applySettingsStatus.text = if (OptimizerForegroundService.isServiceRunning()) {
                "✓ Saved & applied live to active miner (${extractCompactHost(cleanServer)})"
            } else {
                "✓ Saved (${extractCompactHost(cleanServer)})"
            }
            applySettingsStatus.visibility = View.VISIBLE
        }
        renderFromSnapshotAndPayload(null, pushNewSampleFromBroadcast = false)
    }

    private fun renderFromSnapshotAndPayload(rawPayload: String?, pushNewSampleFromBroadcast: Boolean) {
        val dp = resources.displayMetrics.density
        val snap = OptimizerForegroundService.readSnapshot()
        if (snap.serviceRunning && startingOptimistic) {
            startingOptimistic = false
            mainHandler.removeCallbacks(clearStartingOptimisticRunnable)
        }

        val parsed = rawPayload?.let { runCatching { JSONObject(it) }.getOrNull() }
        val eventName = parsed?.optString("event", "") ?: ""

        val liveBatt = if (snap.serviceRunning || snap.historyCount > 0) {
            OptimizerForegroundService.BatteryReading(snap.batteryTempC, snap.batteryPct, snap.isCharging)
        } else {
            OptimizerForegroundService.probeBatteryState(this)
        }
        val tempC = liveBatt.tempC
        val battPct = liveBatt.pct
        val isCharging = liveBatt.isCharging
        val isCooling = snap.serviceRunning &&
            (snap.thermalState.contains("Paused", ignoreCase = true) || tempC >= 37.5f)

        // =========================================================================
        // ZONE 1: Hero Card Status Pill, Power Badge, Live Ŧ Balance, Morphing CTA
        // =========================================================================
        when {
            isCooling -> {
                heroStatusPill.text = "⏸  PAUSED (COOLING)"
                heroStatusPill.setTextColor(Color.parseColor("#FFB84D"))
                heroStatusPill.background = createCardDrawable("#291D0D", "#61451B", 999f)
                heroCard.background = createCardDrawable("#101826", "#5C441E", 10f * dp)
            }
            snap.serviceRunning && snap.forgeLinkState == "ERR" -> {
                heroStatusPill.text = "⚠  RECONNECTING"
                heroStatusPill.setTextColor(Color.parseColor("#FFB84D"))
                heroStatusPill.background = createCardDrawable("#291D0D", "#61451B", 999f)
                heroCard.background = createCardDrawable("#101826", "#5C441E", 10f * dp)
            }
            snap.serviceRunning && (snap.forgeLinkState == "ONLINE" || snap.steps > 0L) -> {
                heroStatusPill.text = "●  MINING ACTIVE"
                heroStatusPill.setTextColor(Color.parseColor("#59F09E"))
                heroStatusPill.background = createCardDrawable("#0C2920", "#1E5C47", 999f)
                heroCard.background = createCardDrawable("#101826", "#22574A", 10f * dp)
            }
            snap.serviceRunning || startingOptimistic -> {
                heroStatusPill.text = "◌  CONNECTING..."
                heroStatusPill.setTextColor(Color.parseColor("#5CE1E6"))
                heroStatusPill.background = createCardDrawable("#0D2430", "#1F4E66", 999f)
                heroCard.background = createCardDrawable("#101826", "#244D63", 10f * dp)
            }
            else -> {
                heroStatusPill.text = "○  IDLE"
                heroStatusPill.setTextColor(Color.parseColor("#9AA8BA"))
                heroStatusPill.background = createCardDrawable("#172233", "#2B3D57", 999f)
                heroCard.background = createCardDrawable("#101826", "#24364E", 10f * dp)
            }
        }

        if (isCharging) {
            heroPowerBadge.text = "⚡ Charging $battPct%"
            heroPowerBadge.setTextColor(Color.parseColor("#7EF2B1"))
        } else {
            heroPowerBadge.text = "Battery $battPct%"
            heroPowerBadge.setTextColor(
                if (battPct < 20) Color.parseColor("#FFB84D") else Color.parseColor("#A8B7CA")
            )
        }

        if (snap.minerLinked) {
            heroBalanceLabel.text = "ACCOUNT BALANCE"
            heroBalanceValue.text = NativeBridge.formatComputeTokens(snap.accountBalanceMicro)
            heroBalanceValue.setTextColor(Color.parseColor("#FFD166"))
            val batchesSuffix = if (snap.verifiedBatches > 0L) {
                "  (${snap.verifiedBatches} batches)"
            } else {
                ""
            }
            heroPhoneEarnedText.text =
                "This phone earned: +${NativeBridge.formatComputeTokens(snap.deviceEarnedMicro)}$batchesSuffix"
            heroPhoneEarnedText.setTextColor(Color.parseColor("#7EF2B1"))
        } else {
            heroBalanceLabel.text = "COMPUTE TOKENS (${NativeBridge.TOKEN_SYMBOL})"
            heroBalanceValue.text = NativeBridge.formatComputeTokens(0L)
            heroBalanceValue.setTextColor(Color.parseColor("#728399"))
            heroPhoneEarnedText.text = if (snap.serviceRunning) {
                "Contributing compute — link code below to earn ${NativeBridge.TOKEN_SYMBOL}"
            } else {
                "Link your 6-character code below to earn ${NativeBridge.TOKEN_SYMBOL}"
            }
            heroPhoneEarnedText.setTextColor(Color.parseColor("#9AA8BA"))
        }

        when {
            snap.serviceRunning -> {
                primaryMiningButton.text = "■  Pause Mining"
                primaryMiningButton.isEnabled = true
                primaryMiningButton.setTextColor(Color.parseColor("#EDF3FC"))
                primaryMiningButton.background = createCardDrawable("#1A2638", "#39506E", 8f * dp)
                val oledAllowed = !isCooling && OptimizerForegroundService.isBlackOledAllowedByGuard()
                oledSaverButton.visibility = View.VISIBLE
                oledSaverButton.isEnabled = oledAllowed
                oledSaverButton.text = when {
                    isCooling -> "🌙  OLED Saver Paused (Thermal Cooldown)"
                    !oledAllowed -> "🌙  OLED Saver Unavailable (LCD / Non-OLED Guard)"
                    snap.oledEnabled -> "🌙  OLED Screen Saver Active"
                    else -> "🌙  OLED Screen Saver (Burn-In Safe)"
                }
            }
            startingOptimistic -> {
                primaryMiningButton.text = "Starting..."
                primaryMiningButton.isEnabled = false
                primaryMiningButton.setTextColor(Color.parseColor("#5CE1E6"))
                primaryMiningButton.background = createCardDrawable("#132938", "#28526E", 8f * dp)
                oledSaverButton.visibility = View.GONE
            }
            else -> {
                primaryMiningButton.text = "▶  Start Phone Mining"
                primaryMiningButton.isEnabled = true
                primaryMiningButton.setTextColor(Color.parseColor("#04131A"))
                primaryMiningButton.background = createCardDrawable("#5CE1E6", "#84F2F6", 8f * dp)
                oledSaverButton.visibility = View.GONE
            }
        }

        // =========================================================================
        // ZONE 2: Adaptive Pairing Form vs. 1-Row Linked Account Badge
        // =========================================================================
        if (snap.minerLinked) {
            minerUnlinkedGroup.visibility = View.GONE
            minerLinkedGroup.visibility = View.VISIBLE
            val devTag = snap.deviceLabel.takeIf { it.isNotBlank() }
                ?: snap.deviceId.takeIf { it.isNotBlank() }
                ?: Build.MODEL
            minerAccountHandleText.text = "🔗 ${snap.accountHandle}  •  $devTag"
        } else {
            minerLinkedGroup.visibility = View.GONE
            minerUnlinkedGroup.visibility = View.VISIBLE
        }

        // =========================================================================
        // ZONE 3: Plain-English 2x2 Performance & Safety Tiles + Canvas Graphs
        // =========================================================================
        // 1. LIVE SPEED
        kpiSpeedValue.text = "${"%.1f".format(snap.latestTps)} tok/s"
        kpiSpeedValue.setTextColor(
            if (snap.serviceRunning && !isCooling) {
                Color.parseColor("#5CE1E6")
            } else {
                Color.parseColor("#8D9EB3")
            }
        )
        kpiSpeedSub.text = when {
            !snap.serviceRunning -> "Network: Standby"
            snap.forgeLinkState == "ONLINE" -> "Network: Online"
            snap.forgeLinkState == "ERR" -> "Network: Reconnecting"
            else -> "Network: Connecting..."
        }

        // 2. THERMAL SAFETY
        when {
            isCooling || tempC >= 37.5f -> {
                kpiThermalValue.text = "${"%.1f".format(tempC)}°C  COOLING"
                kpiThermalValue.setTextColor(Color.parseColor("#FF6B6B"))
                kpiThermalSub.text = "Resumes at <= 34.0°C"
            }
            tempC >= 35.5f -> {
                kpiThermalValue.text = "${"%.1f".format(tempC)}°C  WARM"
                kpiThermalValue.setTextColor(Color.parseColor("#FFB84D"))
                kpiThermalSub.text = "Auto-pauses at 37.5°C"
            }
            else -> {
                kpiThermalValue.text = "${"%.1f".format(tempC)}°C  SAFE"
                kpiThermalValue.setTextColor(Color.parseColor("#7EF2B1"))
                kpiThermalSub.text = "Auto-pauses at 37.5°C"
            }
        }

        // 3. VERIFIED WORK
        val batchesCount = if (snap.minerLinked && snap.verifiedBatches > 0L) {
            snap.verifiedBatches
        } else {
            snap.steps
        }
        kpiWorkValue.text = if (batchesCount == 1L) "1 batch" else "$batchesCount batches"
        kpiWorkValue.setTextColor(
            if (batchesCount > 0L) Color.parseColor("#E8F0FA") else Color.parseColor("#8D9EB3")
        )
        kpiWorkSub.text = if (snap.promotions == 1L) {
            "1 breakthrough"
        } else {
            "${snap.promotions} breakthroughs"
        }

        // 4. BATTERY & POWER
        if (isCharging) {
            kpiPowerValue.text = "$battPct%  ⚡ Plugged"
            kpiPowerValue.setTextColor(Color.parseColor("#7EF2B1"))
            kpiPowerSub.text = if (snap.serviceRunning) {
                "Ideal for OLED Saver"
            } else {
                "Ready for mining"
            }
        } else {
            kpiPowerValue.text = "$battPct%  Battery"
            kpiPowerValue.setTextColor(
                if (battPct < 20) Color.parseColor("#FFB84D") else Color.parseColor("#D5E1F0")
            )
            kpiPowerSub.text = "Plug in for OLED mode"
        }

        if (pushNewSampleFromBroadcast && (eventName == "forge_step" || eventName == "thermal_cooldown")) {
            throughputGraph.setHistory(snap.tpsHistory, snap.historyCount)
            thermalGraph.setHistory(snap.tempHistory, snap.historyCount)
        }

        // =========================================================================
        // Collapsible Advanced Diagnostics & Server Settings Drawer
        // =========================================================================
        val savedServer = OptimizerForegroundService.loadSavedServerUrl(this)
        val isCustomUrl = !savedServer.equals(DEFAULT_SERVER_URL, ignoreCase = true)
        advancedCustomBadge.visibility = if (isCustomUrl) View.VISIBLE else View.GONE

        val cosText = if (snap.anchorCosine > 0f) "%.4f".format(snap.anchorCosine) else "--"
        val canaryTag = if (snap.canaryPassed) "PASS" else "WAIT"
        val vaultText = if (snap.vaultSizeDecimalMb > 0.0) {
            "${"%.1f".format(snap.vaultSizeDecimalMb)} MB"
        } else {
            "synthetic Q4_0 ready"
        }
        engineDiagView.text =
            "NDK Engine: ${if (NativeBridge.isNativeLoaded()) "Loaded" else "Missing"}  •  Endpoint: ${extractCompactHost(savedServer)}\n" +
                "Mode: Local FWHT Policy VM Synth + 127.0.0.1 Canary Sim (64d synthetic Q4_0)\n" +
                "Regime: ${snap.activeRegime}  •  Cosine: $cosText\n" +
                "Canary: $canaryTag  •  Synth Vault: $vaultText  •  Steps: ${snap.steps}  •  APK: ${"%.2f".format(apkFileDecimalMb)} MB"

        if (!rawPayload.isNullOrBlank()) {
            telemetryTraceView.text = rawPayload
        }
    }

    private fun refreshUpdateBanner() {
        if (!::updateBannerCard.isInitialized) return
        val upd = UpdateChecker.loadAvailableUpdate(this)
        if (upd == null) {
            updateBannerCard.visibility = View.GONE
            return
        }

        updateBannerCard.visibility = View.VISIBLE
        updateBannerTitle.text = "⬆  UPDATE AVAILABLE  •  v${upd.versionName}"
        updateBannerNotes.text = upd.notes.ifBlank {
            "A new signed CoCursive Miner APK (v${upd.versionName}) is ready for download."
        }

        if (upd.sha256.isNotBlank()) {
            val defaultLabel = "SHA-256: ${upd.sha256Short}   [Tap to copy full hash]"
            updateShaBadge.text = defaultLabel
            updateShaBadge.visibility = View.VISIBLE
            updateShaBadge.setOnClickListener {
                val cm = getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                cm?.setPrimaryClip(ClipData.newPlainText("APK SHA-256", upd.sha256))
                updateShaBadge.text = "✓ Copied full SHA-256 (${upd.sha256Short})"
                mainHandler.postDelayed({
                    if (::updateShaBadge.isInitialized && updateShaBadge.visibility == View.VISIBLE) {
                        updateShaBadge.text = defaultLabel
                    }
                }, 3_000L)
            }
        } else {
            updateShaBadge.visibility = View.GONE
            updateShaBadge.setOnClickListener(null)
        }

        updateDownloadButton.setOnClickListener {
            openVerifiedHttpsUpdateUrl(upd.downloadUrl)
        }

        val ghUrl = upd.githubReleaseUrl
        if (!ghUrl.isNullOrBlank() && UpdateChecker.isTrustedUpdateHttpsUrl(ghUrl)) {
            updateGithubButton.visibility = View.VISIBLE
            updateGithubButton.setOnClickListener {
                openVerifiedHttpsUpdateUrl(ghUrl)
            }
        } else {
            updateGithubButton.visibility = View.GONE
            updateGithubButton.setOnClickListener(null)
        }
    }

    private fun openVerifiedHttpsUpdateUrl(url: String) {
        if (!UpdateChecker.isTrustedUpdateHttpsUrl(url)) return
        val uri = runCatching { Uri.parse(url) }.getOrNull() ?: return
        if (!uri.scheme.equals("https", ignoreCase = true)) return
        val viewIntent = Intent(Intent.ACTION_VIEW, uri).apply {
            addCategory(Intent.CATEGORY_BROWSABLE)
        }
        runCatching { startActivity(viewIntent) }
    }

    private fun extractCompactHost(url: String): String =
        url.removePrefix("https://").removePrefix("http://")
            .substringBefore('/').ifBlank { "cocursive.com" }

    private fun hideKeyboard() {
        val focusView = currentFocus ?: window?.decorView ?: return
        val imm = getSystemService(Context.INPUT_METHOD_SERVICE) as? InputMethodManager
        imm?.hideSoftInputFromWindow(focusView.windowToken, 0)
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
            background = createCardDrawable("#0E1522", "#213044", 8f * dp)
            val p = (10f * dp).toInt()
            setPadding(p, (8f * dp).toInt(), p, (9f * dp).toInt())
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
            textSize = 10f
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(Color.parseColor("#7D90A8"))
        }
        val mainVal = TextView(this).apply {
            text = initialValue
            textSize = 14.5f
            typeface = Typeface.create(Typeface.MONOSPACE, Typeface.BOLD)
            setTextColor(Color.parseColor("#5CE1E6"))
            setSingleLine(true)
            ellipsize = TextUtils.TruncateAt.END
            setPadding(0, (3f * dp).toInt(), 0, (2f * dp).toInt())
        }
        val subVal = TextView(this).apply {
            text = initialSub
            textSize = 10.5f
            typeface = Typeface.DEFAULT
            setTextColor(Color.parseColor("#8E9EB3"))
            setSingleLine(true)
            ellipsize = TextUtils.TruncateAt.END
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

    private fun buildInitialTelemetrySummary(): String {
        val creds = OptimizerForegroundService.loadMinerCredentials(this)
        val authStatus = if (creds.isLinked) {
            "Linked (${creds.accountHandle} • ${NativeBridge.maskWorkerToken(creds.workerToken)})"
        } else {
            "Anonymous / Unlinked"
        }
        return "Native NDK Engine Loaded: ${NativeBridge.isNativeLoaded()}\n" +
            "Compute Mode: Local FWHT Policy VM Synth + 127.0.0.1 Loopback Canary Sim\n" +
            "CoCursive Endpoint: ${OptimizerForegroundService.loadSavedServerUrl(this)}\n" +
            "Miner Ledger Auth: $authStatus\n" +
            "APK Package Size: ${"%.2f".format(apkFileDecimalMb)} MB (decimal)"
    }

    private fun startRingService() {
        val url = serverInput.text.toString().trim().ifBlank { DEFAULT_SERVER_URL }
        val webhook = webhookInput.text.toString().trim()
        OptimizerForegroundService.saveServerUrl(this, url)
        OptimizerForegroundService.saveWebhookUrl(this, webhook)
        val svcIntent = Intent(this, OptimizerForegroundService::class.java).apply {
            action = OptimizerForegroundService.ACTION_START_RING
            putExtra(OptimizerForegroundService.EXTRA_SERVER_URL, url)
            putExtra(OptimizerForegroundService.EXTRA_WEBHOOK_URL, webhook)
            putExtra(
                OptimizerForegroundService.EXTRA_FORCE_OLED_PANEL,
                OptimizerForegroundService.isOledEnabled()
            )
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            startForegroundService(svcIntent)
        } else {
            startService(svcIntent)
        }
    }

    private fun stopRingService() {
        startingOptimistic = false
        mainHandler.removeCallbacks(clearStartingOptimisticRunnable)
        val stopIntent = Intent(this, OptimizerForegroundService::class.java).apply {
            action = OptimizerForegroundService.ACTION_STOP_RING
        }
        startService(stopIntent)
    }
}
