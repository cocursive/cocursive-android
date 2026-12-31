// /android-app/app/src/main/kotlin/io/aethermesh/optimizer/OptimizerForegroundService.kt
package io.aethermesh.optimizer

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ServiceInfo
import android.graphics.drawable.Icon
import android.net.wifi.WifiManager
import android.os.BatteryManager
import android.os.Build
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import android.os.SystemClock
import org.json.JSONObject
import java.io.File
import java.util.Locale
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference

class OptimizerForegroundService : Service() {

    data class StoredMinerCredentials(
        val workerToken: String,
        val accountHandle: String,
        val deviceId: String,
        val deviceLabel: String,
        val cachedAccountBalanceMicro: Long,
        val cachedDeviceEarnedMicro: Long
    ) {
        val isLinked: Boolean get() = workerToken.isNotBlank() && accountHandle.isNotBlank()
    }

    data class BatteryReading(
        val tempC: Float,
        val pct: Int,
        val isCharging: Boolean
    )

    data class TelemetrySnapshot(
        val serviceRunning: Boolean,
        val oledEnabled: Boolean,
        val serverUrl: String,
        val forgeLinkState: String,
        val activeRegime: String,
        val steps: Long,
        val promotions: Long,
        val canaryPassed: Boolean,
        val latestTps: Float,
        val incumbentTps: Float,
        val anchorCosine: Float,
        val batteryTempC: Float,
        val batteryPct: Int,
        val isCharging: Boolean,
        val thermalState: String,
        val vaultSizeDecimalMb: Double,
        val minerLinked: Boolean,
        val accountHandle: String,
        val deviceId: String,
        val deviceLabel: String,
        val accountBalanceMicro: Long,
        val deviceEarnedMicro: Long,
        val verifiedBatches: Long,
        val lastRewardMintedMicro: Long,
        val lastRawJson: String,
        val tpsHistory: FloatArray,
        val tempHistory: FloatArray,
        val historyCount: Int
    )

    companion object {
        const val CHANNEL_ID = "aethermesh_optimizer_ring"
        const val NOTIFICATION_ID = 4202
        const val ACTION_START_RING = "io.aethermesh.optimizer.ACTION_START_RING"
        const val ACTION_STOP_RING = "io.aethermesh.optimizer.ACTION_STOP_RING"
        const val ACTION_UPDATE_OLED_MODE = "io.aethermesh.optimizer.ACTION_UPDATE_OLED_MODE"
        const val ACTION_RELOAD_MINER_AUTH = "io.aethermesh.optimizer.ACTION_RELOAD_MINER_AUTH"
        const val ACTION_REFRESH_NOTIFICATION = "io.aethermesh.optimizer.ACTION_REFRESH_NOTIFICATION"
        const val ACTION_STATUS_BROADCAST = "io.aethermesh.optimizer.ACTION_STATUS_BROADCAST"
        const val ACTION_OLED_STATE_CHANGED = "io.aethermesh.optimizer.ACTION_OLED_STATE_CHANGED"

        const val EXTRA_SERVER_URL = "extra_server_url"
        const val EXTRA_WEBHOOK_URL = "extra_webhook_url"
        const val EXTRA_FORCE_OLED_PANEL = "extra_force_oled_panel"
        const val EXTRA_OLED_ALREADY_VISIBLE = "extra_oled_already_visible"
        const val EXTRA_STATUS_JSON = "extra_status_json"

        private const val MINER_PREFS_NAME = "cocursive_miner_vault"
        private const val KEY_WORKER_TOKEN = "worker_token"
        private const val KEY_ACCOUNT_HANDLE = "account_handle"
        private const val KEY_DEVICE_ID = "device_id"
        private const val KEY_DEVICE_LABEL = "device_label"
        private const val KEY_ACCOUNT_BALANCE_MICRO = "account_balance_micro"
        private const val KEY_DEVICE_EARNED_MICRO = "device_earned_micro"
        private const val KEY_SAVED_SERVER_URL = "saved_server_url"
        private const val KEY_SAVED_WEBHOOK_URL = "saved_webhook_url"
        private const val KEY_NOTIF_PROMPTED_ONCE = "notif_prompted_once"

        private const val RING_HISTORY_CAPACITY = 60
        private const val REQ_NOTIF_OPEN_APP = 100
        private const val REQ_NOTIF_PAUSE_MINING = 101
        private const val REQ_NOTIF_OLED_ACTION = 102

        /**
         * Adaptive wall-clock cycle floor (`5,400 ms` -> ~11.1 batches/min), staying 100% below
         * the server's `MAX_DEVICE_REWARDED_BATCHES_PER_MIN = 12` (1 batch / 5,000 ms) sliding cap.
         */
        const val MIN_SUBMIT_CYCLE_INTERVAL_MS = 5_400L
        const val MIN_CYCLE_IDLE_SLEEP_MS = 1_500L

        fun computeAdaptiveCycleSleepMs(elapsedCycleMs: Long): Long =
            maxOf(MIN_CYCLE_IDLE_SLEEP_MS, MIN_SUBMIT_CYCLE_INTERVAL_MS - elapsedCycleMs.coerceAtLeast(0L))

        private val serviceRunningFlag = AtomicBoolean(false)
        private val oledEnabledFlag = AtomicBoolean(false)
        private val oledAllowedByGuardFlag = AtomicBoolean(false)
        private val oledGuardEvaluatedFlag = AtomicBoolean(false)
        private val activeServerUrlRef = AtomicReference("https://cocursive.com")

        /**
         * Single-threaded background control executor ensuring `NativeBridge` JNI calls
         * NEVER execute on the Android Main Thread (`[F-04]` ANR prevention).
         */
        private val jniControlExecutor: ExecutorService = Executors.newSingleThreadExecutor { r ->
            Thread(r, "cocursive-jni-control").apply { isDaemon = true }
        }

        private val telemetryLock = Any()
        private var forgeLinkStateVar: String = "IDLE"
        private var activeRegimeVar: String = "TranscontinentalMobile"
        private var stepsVar: Long = 0L
        private var promotionsVar: Long = 0L
        private var canaryPassedVar: Boolean = true
        private var latestTpsVar: Float = 0f
        private var incumbentTpsVar: Float = 0f
        private var anchorCosineVar: Float = 0f
        private var batteryTempCVar: Float = 30.0f
        private var batteryPctVar: Int = 65
        private var batteryChargingVar: Boolean = false
        private var thermalStateVar: String = "ActiveCompute"
        private var vaultDecimalMbVar: Double = 0.0

        private var minerLinkedVar: Boolean = false
        private var accountHandleVar: String = ""
        private var deviceIdVar: String = ""
        private var deviceLabelVar: String = ""
        private var accountBalanceMicroVar: Long = 0L
        private var deviceEarnedMicroVar: Long = 0L
        private var verifiedBatchesVar: Long = 0L
        private var lastRewardMintedMicroVar: Long = 0L
        private var lastRawJsonVar: String = ""

        private val tpsRing = FloatArray(RING_HISTORY_CAPACITY)
        private val tempRing = FloatArray(RING_HISTORY_CAPACITY)
        private var historyWriteHead: Int = 0
        private var historyCountVar: Int = 0

        fun isServiceRunning(): Boolean = serviceRunningFlag.get()

        fun isOledEnabled(): Boolean = oledEnabledFlag.get()

        fun isBlackOledAllowedByGuard(): Boolean =
            if (oledGuardEvaluatedFlag.get()) oledAllowedByGuardFlag.get() else true

        fun defaultDeviceNodeId(): String =
            "${Build.MODEL.replace(' ', '_')}_${Build.SUPPORTED_ABIS.firstOrNull() ?: "arm"}"

        fun probeBatteryState(context: Context): BatteryReading {
            val status = context.applicationContext.registerReceiver(
                null,
                IntentFilter(Intent.ACTION_BATTERY_CHANGED)
            )
            val tenths = status?.getIntExtra(BatteryManager.EXTRA_TEMPERATURE, 300) ?: 300
            val level = status?.getIntExtra(BatteryManager.EXTRA_LEVEL, 65) ?: 65
            val scale = (status?.getIntExtra(BatteryManager.EXTRA_SCALE, 100) ?: 100).coerceAtLeast(1)
            val pct = ((level * 100) / scale).coerceIn(0, 100)
            val statusCode = status?.getIntExtra(BatteryManager.EXTRA_STATUS, -1) ?: -1
            val plugged = status?.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0) ?: 0
            val charging = plugged != 0 ||
                statusCode == BatteryManager.BATTERY_STATUS_CHARGING ||
                statusCode == BatteryManager.BATTERY_STATUS_FULL
            return BatteryReading(tenths / 10.0f, pct, charging)
        }

        /**
         * Reads private `Context.MODE_PRIVATE` miner credentials without exposing `worker_token`
         * to broadcasts or logcat.
         */
        fun loadMinerCredentials(context: Context): StoredMinerCredentials {
            val prefs = context.applicationContext.getSharedPreferences(
                MINER_PREFS_NAME,
                Context.MODE_PRIVATE
            )
            val tok = prefs.getString(KEY_WORKER_TOKEN, "")?.trim().orEmpty()
            val handle = prefs.getString(KEY_ACCOUNT_HANDLE, "")?.trim().orEmpty()
            val devId = prefs.getString(KEY_DEVICE_ID, "")?.trim().orEmpty()
            val label = prefs.getString(KEY_DEVICE_LABEL, "")?.trim().orEmpty()
            val bal = prefs.getLong(KEY_ACCOUNT_BALANCE_MICRO, 0L)
            val devEarned = prefs.getLong(KEY_DEVICE_EARNED_MICRO, 0L)

            synchronized(telemetryLock) {
                minerLinkedVar = tok.isNotEmpty() && handle.isNotEmpty()
                if (minerLinkedVar) {
                    accountHandleVar = handle
                    deviceIdVar = devId
                    deviceLabelVar = label
                    if (accountBalanceMicroVar == 0L && bal > 0L) {
                        accountBalanceMicroVar = bal
                    }
                    if (deviceEarnedMicroVar == 0L && devEarned > 0L) {
                        deviceEarnedMicroVar = devEarned
                    }
                }
            }

            return StoredMinerCredentials(
                workerToken = tok,
                accountHandle = handle,
                deviceId = devId,
                deviceLabel = label,
                cachedAccountBalanceMicro = bal,
                cachedDeviceEarnedMicro = devEarned
            )
        }

        fun loadSavedServerUrl(context: Context): String {
            val prefs = context.applicationContext.getSharedPreferences(
                MINER_PREFS_NAME,
                Context.MODE_PRIVATE
            )
            return prefs.getString(KEY_SAVED_SERVER_URL, "https://cocursive.com")
                ?.trim()
                ?.takeIf { it.isNotBlank() }
                ?: "https://cocursive.com"
        }

        fun saveServerUrl(context: Context, url: String) {
            val clean = url.trim().ifBlank { "https://cocursive.com" }
            activeServerUrlRef.set(clean)
            context.applicationContext
                .getSharedPreferences(MINER_PREFS_NAME, Context.MODE_PRIVATE)
                .edit()
                .putString(KEY_SAVED_SERVER_URL, clean)
                .apply()
        }

        fun loadSavedWebhookUrl(context: Context): String {
            val prefs = context.applicationContext.getSharedPreferences(
                MINER_PREFS_NAME,
                Context.MODE_PRIVATE
            )
            return prefs.getString(KEY_SAVED_WEBHOOK_URL, "")?.trim().orEmpty()
        }

        fun saveWebhookUrl(context: Context, url: String) {
            context.applicationContext
                .getSharedPreferences(MINER_PREFS_NAME, Context.MODE_PRIVATE)
                .edit()
                .putString(KEY_SAVED_WEBHOOK_URL, url.trim())
                .apply()
        }

        fun hasPromptedNotificationPermission(context: Context): Boolean =
            context.applicationContext
                .getSharedPreferences(MINER_PREFS_NAME, Context.MODE_PRIVATE)
                .getBoolean(KEY_NOTIF_PROMPTED_ONCE, false)

        fun markNotificationPermissionPrompted(context: Context) {
            context.applicationContext
                .getSharedPreferences(MINER_PREFS_NAME, Context.MODE_PRIVATE)
                .edit()
                .putBoolean(KEY_NOTIF_PROMPTED_ONCE, true)
                .apply()
        }

        /**
         * Persists newly claimed `ccw_...` miner credentials into `Context.MODE_PRIVATE` storage
         * and hot-reloads the running service if active.
         */
        fun saveClaimedMinerCredentials(
            context: Context,
            workerToken: String,
            accountHandle: String,
            deviceId: String,
            deviceLabel: String
        ) {
            val cleanTok = workerToken.trim()
            val cleanHandle = accountHandle.trim()
            val cleanDev = deviceId.trim()
            val cleanLabel = deviceLabel.trim()

            context.applicationContext
                .getSharedPreferences(MINER_PREFS_NAME, Context.MODE_PRIVATE)
                .edit()
                .putString(KEY_WORKER_TOKEN, cleanTok)
                .putString(KEY_ACCOUNT_HANDLE, cleanHandle)
                .putString(KEY_DEVICE_ID, cleanDev)
                .putString(KEY_DEVICE_LABEL, cleanLabel)
                .apply()

            synchronized(telemetryLock) {
                minerLinkedVar = cleanTok.isNotEmpty() && cleanHandle.isNotEmpty()
                accountHandleVar = cleanHandle
                deviceIdVar = cleanDev
                deviceLabelVar = cleanLabel
            }

            if (serviceRunningFlag.get()) {
                val svcIntent = Intent(context, OptimizerForegroundService::class.java).apply {
                    action = ACTION_RELOAD_MINER_AUTH
                }
                runCatching { context.startService(svcIntent) }
            } else if (NativeBridge.isNativeLoaded()) {
                jniControlExecutor.execute {
                    runCatching { NativeBridge.nativeSetWorkerToken(cleanTok, cleanHandle, cleanDev) }
                }
            }
        }

        fun persistCachedMinerBalances(
            context: Context,
            accountBalanceMicro: Long,
            deviceEarnedMicro: Long,
            verifiedBatches: Long,
            promotionsWon: Long
        ) {
            synchronized(telemetryLock) {
                accountBalanceMicroVar = accountBalanceMicro
                deviceEarnedMicroVar = deviceEarnedMicro
                if (verifiedBatches > 0L) verifiedBatchesVar = verifiedBatches
                if (promotionsWon > promotionsVar) promotionsVar = promotionsWon
            }
            context.applicationContext
                .getSharedPreferences(MINER_PREFS_NAME, Context.MODE_PRIVATE)
                .edit()
                .putLong(KEY_ACCOUNT_BALANCE_MICRO, accountBalanceMicro)
                .putLong(KEY_DEVICE_EARNED_MICRO, deviceEarnedMicro)
                .apply()
        }

        /**
         * Clears stored `ccw_...` miner credentials and switches the running node back to anonymous mode.
         */
        fun clearMinerCredentials(context: Context) {
            context.applicationContext
                .getSharedPreferences(MINER_PREFS_NAME, Context.MODE_PRIVATE)
                .edit()
                .remove(KEY_WORKER_TOKEN)
                .remove(KEY_ACCOUNT_HANDLE)
                .remove(KEY_DEVICE_ID)
                .remove(KEY_DEVICE_LABEL)
                .putLong(KEY_ACCOUNT_BALANCE_MICRO, 0L)
                .putLong(KEY_DEVICE_EARNED_MICRO, 0L)
                .apply()

            synchronized(telemetryLock) {
                minerLinkedVar = false
                accountHandleVar = ""
                deviceIdVar = ""
                deviceLabelVar = ""
                accountBalanceMicroVar = 0L
                deviceEarnedMicroVar = 0L
                verifiedBatchesVar = 0L
                lastRewardMintedMicroVar = 0L
            }

            if (serviceRunningFlag.get()) {
                val svcIntent = Intent(context, OptimizerForegroundService::class.java).apply {
                    action = ACTION_RELOAD_MINER_AUTH
                }
                runCatching { context.startService(svcIntent) }
            } else if (NativeBridge.isNativeLoaded()) {
                jniControlExecutor.execute {
                    runCatching { NativeBridge.nativeSetWorkerToken("", "", "") }
                }
            }
        }

        fun setOledEnabledFromUi(
            context: Context,
            enabled: Boolean,
            notifyUi: Boolean,
            alreadyShowingActivity: Boolean = false
        ) {
            oledEnabledFlag.set(enabled)
            if (notifyUi) {
                val syncIntent = Intent(ACTION_OLED_STATE_CHANGED).apply {
                    setPackage(context.packageName)
                    putExtra(EXTRA_FORCE_OLED_PANEL, enabled)
                }
                context.sendBroadcast(syncIntent)
            }
            if (serviceRunningFlag.get()) {
                val svcIntent = Intent(context, OptimizerForegroundService::class.java).apply {
                    action = ACTION_UPDATE_OLED_MODE
                    putExtra(EXTRA_FORCE_OLED_PANEL, enabled)
                    putExtra(EXTRA_OLED_ALREADY_VISIBLE, alreadyShowingActivity)
                }
                runCatching { context.startService(svcIntent) }
            }
        }

        fun readSnapshot(): TelemetrySnapshot = synchronized(telemetryLock) {
            val orderedTps = FloatArray(historyCountVar)
            val orderedTemp = FloatArray(historyCountVar)
            for (i in 0 until historyCountVar) {
                val idx = if (historyCountVar < RING_HISTORY_CAPACITY) {
                    i
                } else {
                    (historyWriteHead + i) % RING_HISTORY_CAPACITY
                }
                orderedTps[i] = tpsRing[idx]
                orderedTemp[i] = tempRing[idx]
            }
            TelemetrySnapshot(
                serviceRunning = serviceRunningFlag.get(),
                oledEnabled = oledEnabledFlag.get(),
                serverUrl = activeServerUrlRef.get(),
                forgeLinkState = forgeLinkStateVar,
                activeRegime = activeRegimeVar,
                steps = stepsVar,
                promotions = promotionsVar,
                canaryPassed = canaryPassedVar,
                latestTps = latestTpsVar,
                incumbentTps = incumbentTpsVar,
                anchorCosine = anchorCosineVar,
                batteryTempC = batteryTempCVar,
                batteryPct = batteryPctVar,
                isCharging = batteryChargingVar,
                thermalState = thermalStateVar,
                vaultSizeDecimalMb = vaultDecimalMbVar,
                minerLinked = minerLinkedVar,
                accountHandle = accountHandleVar,
                deviceId = deviceIdVar,
                deviceLabel = deviceLabelVar,
                accountBalanceMicro = accountBalanceMicroVar,
                deviceEarnedMicro = deviceEarnedMicroVar,
                verifiedBatches = verifiedBatchesVar,
                lastRewardMintedMicro = lastRewardMintedMicroVar,
                lastRawJson = lastRawJsonVar,
                tpsHistory = orderedTps,
                tempHistory = orderedTemp,
                historyCount = historyCountVar
            )
        }

        private fun recordHistoryTickLocked(tps: Float, tempC: Float) {
            tpsRing[historyWriteHead] = tps.coerceAtLeast(0f)
            tempRing[historyWriteHead] = tempC
            historyWriteHead = (historyWriteHead + 1) % RING_HISTORY_CAPACITY
            if (historyCountVar < RING_HISTORY_CAPACITY) {
                historyCountVar += 1
            }
        }
    }

    private val running = AtomicBoolean(false)
    private val lastAllowCompute = AtomicBoolean(true)
    private val confirmedIpsLcdPanel by lazy { detectConfirmedIpsLcdPanel() }
    private var workerThread: Thread? = null
    private var wakeLock: PowerManager.WakeLock? = null
    @Volatile
    private var blackOledShowing: Boolean = false
    @Volatile
    private var lastNotificationTitle: String = "CoCursive Miner • Active"
    @Volatile
    private var lastNotificationBody: String = "Starting phone compute..."

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        loadMinerCredentials(this)
        createNotificationChannel()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_STOP_RING -> {
                gracefulCheckpointAndStop(startId)
                return START_NOT_STICKY
            }
            ACTION_UPDATE_OLED_MODE -> {
                val wantOled = intent.getBooleanExtra(EXTRA_FORCE_OLED_PANEL, oledEnabledFlag.get()) &&
                    !confirmedIpsLcdPanel
                val alreadyVisible = intent.getBooleanExtra(EXTRA_OLED_ALREADY_VISIBLE, false)
                oledEnabledFlag.set(wantOled)
                if (alreadyVisible) {
                    blackOledShowing = true
                }
                sendBroadcast(
                    Intent(ACTION_OLED_STATE_CHANGED).apply {
                        setPackage(packageName)
                        putExtra(EXTRA_FORCE_OLED_PANEL, wantOled)
                    }
                )
                if (!wantOled || !running.get()) {
                    syncBlackOledKeepAlive(false)
                }
                if (running.get()) {
                    val urlSnapshot = activeServerUrlRef.get()
                    jniControlExecutor.execute {
                        var allowOled = wantOled && lastAllowCompute.get()
                        if (NativeBridge.isNativeLoaded() && running.get()) {
                            runCatching {
                                NativeBridge.nativeUpdateRuntimeConfig(
                                    urlSnapshot,
                                    wantOled && !confirmedIpsLcdPanel
                                )
                            }
                            val batt = probeBatteryState(this@OptimizerForegroundService)
                            val tickJson = runCatching {
                                NativeBridge.nativeEvaluateHardwareTick(
                                    batt.tempC,
                                    batt.pct,
                                    running.get()
                                )
                            }.getOrNull()
                            val parsed = tickJson?.let { runCatching { JSONObject(it) }.getOrNull() }
                            val allowComp = parsed?.optBoolean("allow_compute", batt.tempC < 37.5f)
                                ?: (batt.tempC < 37.5f)
                            lastAllowCompute.set(allowComp)
                            val guardOled = parsed?.optBoolean("enable_black_oled_activity", false)
                                ?: false
                            oledAllowedByGuardFlag.set(guardOled)
                            oledGuardEvaluatedFlag.set(true)
                            allowOled = wantOled && allowComp && guardOled
                        }
                        if (!allowOled && oledEnabledFlag.getAndSet(false)) {
                            sendBroadcast(
                                Intent(ACTION_OLED_STATE_CHANGED).apply {
                                    setPackage(packageName)
                                    putExtra(EXTRA_FORCE_OLED_PANEL, false)
                                }
                            )
                        }
                        syncBlackOledKeepAlive(allowOled && running.get())
                    }
                    updateNotification(lastNotificationTitle, lastNotificationBody)
                }
                return if (running.get()) START_STICKY else START_NOT_STICKY
            }
            ACTION_REFRESH_NOTIFICATION -> {
                if (running.get()) {
                    updateNotification(lastNotificationTitle, lastNotificationBody)
                }
                return if (running.get()) START_STICKY else START_NOT_STICKY
            }
            ACTION_RELOAD_MINER_AUTH -> {
                val creds = loadMinerCredentials(this)
                if (NativeBridge.isNativeLoaded()) {
                    val targetUrl = activeServerUrlRef.get()
                    jniControlExecutor.execute {
                        val authJson = runCatching {
                            NativeBridge.nativeSetWorkerToken(
                                creds.workerToken,
                                creds.accountHandle,
                                creds.deviceId
                            )
                        }.getOrNull()
                        if (authJson != null) {
                            ingestAndBroadcastJson(authJson, pushGraphPoint = false)
                        }
                        if (creds.isLinked) {
                            val statusJson = runCatching {
                                NativeBridge.nativeFetchWorkerStatus(targetUrl, creds.workerToken)
                            }.getOrNull()
                            if (statusJson != null) {
                                ingestAndBroadcastJson(statusJson, pushGraphPoint = false)
                            }
                        }
                    }
                }
                return if (running.get()) START_STICKY else START_NOT_STICKY
            }
        }

        val serverUrl = intent?.getStringExtra(EXTRA_SERVER_URL)
            ?.trim()
            ?.takeIf { it.isNotBlank() }
            ?: loadSavedServerUrl(this)
        val webhookUrl = if (intent != null && intent.hasExtra(EXTRA_WEBHOOK_URL)) {
            intent.getStringExtra(EXTRA_WEBHOOK_URL)?.trim().orEmpty().also {
                saveWebhookUrl(this, it)
            }
        } else {
            loadSavedWebhookUrl(this)
        }
        val oledRequested = (if (intent != null && intent.hasExtra(EXTRA_FORCE_OLED_PANEL)) {
            intent.getBooleanExtra(EXTRA_FORCE_OLED_PANEL, false)
        } else {
            oledEnabledFlag.get()
        }) && !confirmedIpsLcdPanel

        saveServerUrl(this, serverUrl)
        oledEnabledFlag.set(oledRequested)

        val compactHost = serverUrl.removePrefix("https://").removePrefix("http://")
            .substringBefore('/').ifBlank { "cocursive.com" }
        promoteToSpecialUseForeground(
            titleText = "CoCursive Miner • Starting",
            contentText = "Connecting to $compactHost..."
        )
        acquireCpuWakeLock()

        if (running.compareAndSet(false, true)) {
            serviceRunningFlag.set(true)
            synchronized(telemetryLock) {
                forgeLinkStateVar = "SYNCING"
            }
            startOptimizerLoop(serverUrl, webhookUrl.takeIf { it.isNotBlank() }, oledRequested, startId)
        } else {
            val creds = loadMinerCredentials(this)
            jniControlExecutor.execute {
                var allowOled = false
                if (NativeBridge.isNativeLoaded()) {
                    runCatching {
                        NativeBridge.nativeSetWorkerToken(
                            creds.workerToken,
                            creds.accountHandle,
                            creds.deviceId
                        )
                    }
                    val upd = runCatching {
                        NativeBridge.nativeUpdateRuntimeConfig(
                            serverUrl,
                            oledRequested && !confirmedIpsLcdPanel
                        )
                    }.getOrNull()
                    if (upd != null) {
                        ingestAndBroadcastJson(upd, pushGraphPoint = false)
                    }
                    val batt = probeBatteryState(this@OptimizerForegroundService)
                    val tickJson = runCatching {
                        NativeBridge.nativeEvaluateHardwareTick(batt.tempC, batt.pct, running.get())
                    }.getOrNull()
                    val parsed = tickJson?.let { runCatching { JSONObject(it) }.getOrNull() }
                    val allowComp = parsed?.optBoolean("allow_compute", batt.tempC < 37.5f)
                        ?: (batt.tempC < 37.5f)
                    lastAllowCompute.set(allowComp)
                    val guardOled = parsed?.optBoolean("enable_black_oled_activity", false) ?: false
                    oledAllowedByGuardFlag.set(guardOled)
                    oledGuardEvaluatedFlag.set(true)
                    allowOled = oledRequested && allowComp && guardOled
                }
                syncBlackOledKeepAlive(allowOled && running.get())
            }
        }
        return START_STICKY
    }

    override fun onTimeout(startId: Int) {
        gracefulCheckpointAndStop(startId)
    }

    override fun onTimeout(startId: Int, fgsType: Int) {
        gracefulCheckpointAndStop(startId)
    }

    override fun onDestroy() {
        running.set(false)
        serviceRunningFlag.set(false)
        dismissBlackOledKeepAlive()
        releaseLocks()
        super.onDestroy()
    }

    private fun startOptimizerLoop(
        initialServerUrl: String,
        webhookUrl: String?,
        initialOled: Boolean,
        startId: Int
    ) {
        val socName = detectSocIdentifier()
        val legacyVaultDir = File(filesDir, "gguf_flash_vault")
        val vaultDirFile = File(filesDir, "synthetic_flash_vault")
        val vaultDir = vaultDirFile.absolutePath
        val nodeId = defaultDeviceNodeId()
        val creds = loadMinerCredentials(this)
        val effectiveInitialOled = initialOled && !confirmedIpsLcdPanel

        workerThread = Thread({
            runCatching {
                if (legacyVaultDir.exists()) {
                    legacyVaultDir.deleteRecursively()
                }
            }
            if (NativeBridge.isNativeLoaded()) {
                val initCfg = JSONObject().apply {
                    put("node_id", nodeId)
                    put("soc_identifier", socName)
                    put("display_is_oled", effectiveInitialOled)
                    put("server_url", initialServerUrl)
                    put("vault_dir", vaultDir)
                    if (!webhookUrl.isNullOrBlank()) {
                        put("smart_plug_webhook_url", webhookUrl)
                    } else {
                        put("smart_plug_webhook_url", JSONObject.NULL)
                    }
                    if (creds.isLinked) {
                        put("worker_token", creds.workerToken)
                        put("account_handle", creds.accountHandle)
                        put("device_id", creds.deviceId)
                    }
                }
                val initStatus = NativeBridge.nativeInitRingNode(initCfg.toString())
                ingestAndBroadcastJson(initStatus, pushGraphPoint = false)

                if (creds.isLinked) {
                    val statusJson = NativeBridge.nativeFetchWorkerStatus(
                        initialServerUrl,
                        creds.workerToken
                    )
                    ingestAndBroadcastJson(statusJson, pushGraphPoint = false)
                }
            }

            while (running.get()) {
                val cycleStartMs = SystemClock.elapsedRealtime()

                UpdateChecker.maybeCheckFromServiceAsync(this) { _ ->
                    if (running.get()) {
                        updateNotification(lastNotificationTitle, lastNotificationBody)
                    }
                }

                val batt = probeBatteryState(this)
                val tempC = batt.tempC
                val pct = batt.pct
                val isCharging = batt.isCharging
                var allowCompute = tempC < 37.5f
                var allowBlackOled = false

                if (NativeBridge.isNativeLoaded()) {
                    val tickJson = NativeBridge.nativeEvaluateHardwareTick(tempC, pct, running.get())
                    val parsed = runCatching { JSONObject(tickJson) }.getOrNull()
                    allowCompute = parsed?.optBoolean("allow_compute", allowCompute) ?: allowCompute
                    allowBlackOled = parsed?.optBoolean("enable_black_oled_activity", false) ?: false
                    lastAllowCompute.set(allowCompute)
                    oledAllowedByGuardFlag.set(allowBlackOled)
                    oledGuardEvaluatedFlag.set(true)
                    synchronized(telemetryLock) {
                        batteryTempCVar = tempC
                        batteryPctVar = pct
                        batteryChargingVar = isCharging
                        thermalStateVar = parsed?.optString("thermal_state", thermalStateVar)
                            ?: thermalStateVar
                    }
                } else {
                    allowBlackOled = allowCompute && !confirmedIpsLcdPanel && isQualcommSnapdragonSoc(socName)
                    lastAllowCompute.set(allowCompute)
                    oledAllowedByGuardFlag.set(allowBlackOled)
                    oledGuardEvaluatedFlag.set(true)
                    synchronized(telemetryLock) {
                        batteryTempCVar = tempC
                        batteryPctVar = pct
                        batteryChargingVar = isCharging
                    }
                }

                // Honor `enable_black_oled_activity` from Rust thermal/panel guard: dismiss immediately
                // during thermal cooldown (`>= 37.5°C`) or on IPS LCD / unsupported panels (`[F-11]`).
                val shouldShowOled = oledEnabledFlag.get() && running.get() && allowCompute && allowBlackOled
                syncBlackOledKeepAlive(shouldShowOled)

                val powerPrefix = if (isCharging) "⚡ " else ""
                if (allowCompute && NativeBridge.isNativeLoaded()) {
                    synchronized(telemetryLock) {
                        if (forgeLinkStateVar == "IDLE" || forgeLinkStateVar == "STOPPED") {
                            forgeLinkStateVar = "SYNCING"
                        }
                    }
                    val stepResult = NativeBridge.nativeRunForgeOptimizationStep()
                    ingestAndBroadcastJson(stepResult, pushGraphPoint = true)
                    val snap = readSnapshot()
                    val notifBody = if (snap.minerLinked) {
                        "${NativeBridge.formatComputeTokens(snap.accountBalanceMicro)} (+${NativeBridge.formatComputeTokens(snap.deviceEarnedMicro)}) • ${"%.1f".format(snap.latestTps)} tok/s • ${"%.1f".format(tempC)}°C ($powerPrefix$pct%)"
                    } else {
                        "Active • ${"%.1f".format(snap.latestTps)} tok/s • ${"%.1f".format(tempC)}°C ($powerPrefix$pct%)"
                    }
                    updateNotification(
                        titleText = "CoCursive Miner • Active",
                        contentText = notifBody
                    )
                } else {
                    val pausePayload = JSONObject().apply {
                        put("ok", true)
                        put("event", "thermal_cooldown")
                        put("allow_compute", false)
                        put("enable_black_oled_activity", false)
                        put("temp_c", tempC.toDouble())
                        put("battery_pct", pct)
                        put("battery_charging", isCharging)
                        put("thermal_state", "PausedCooldown")
                    }.toString()
                    ingestAndBroadcastJson(pausePayload, pushGraphPoint = true)
                    val snap = readSnapshot()
                    val balClause = if (snap.minerLinked) {
                        "${NativeBridge.formatComputeTokens(snap.accountBalanceMicro)} • "
                    } else {
                        ""
                    }
                    updateNotification(
                        titleText = "CoCursive Miner • Paused (Cooling)",
                        contentText = "${balClause}Cooling ${"%.1f".format(tempC)}°C -> <=34.0°C ($powerPrefix$pct%)"
                    )
                }

                syncBlackOledKeepAlive(oledEnabledFlag.get() && running.get() && allowCompute && allowBlackOled)

                try {
                    val elapsedCycleMs =
                        (SystemClock.elapsedRealtime() - cycleStartMs).coerceAtLeast(0L)
                    Thread.sleep(computeAdaptiveCycleSleepMs(elapsedCycleMs))
                } catch (_: InterruptedException) {
                    break
                }
            }

            gracefulCheckpointAndStop(startId)
        }, "aethermesh-apk-ring-worker").also { it.start() }
    }

    private fun ingestAndBroadcastJson(rawJson: String, pushGraphPoint: Boolean) {
        val parsed = runCatching { JSONObject(rawJson) }.getOrNull()
        var persistBalances = false
        var balToSave = 0L
        var devEarnedToSave = 0L

        // Scrub any accidental worker_token field before storing or broadcasting debug JSON!
        if (parsed != null && parsed.has("worker_token")) {
            val rawTok = parsed.optString("worker_token", "")
            parsed.remove("worker_token")
            parsed.put("worker_token_masked", NativeBridge.maskWorkerToken(rawTok))
        }

        val sanitizedRaw = parsed?.toString() ?: rawJson

        synchronized(telemetryLock) {
            lastRawJsonVar = sanitizedRaw
            if (parsed != null) {
                parsed.optString("server_url", "").takeIf { it.isNotBlank() }?.let {
                    activeServerUrlRef.set(it)
                }
                if (parsed.has("forge_link_state")) {
                    forgeLinkStateVar = parsed.optString("forge_link_state", forgeLinkStateVar)
                } else if (parsed.has("forge_online")) {
                    forgeLinkStateVar = if (parsed.optBoolean("forge_online")) "ONLINE" else "ERR"
                }
                parsed.optString("target_cell", "").takeIf { it.isNotBlank() }?.let {
                    activeRegimeVar = it
                }
                if (parsed.has("proposals_evaluated")) {
                    stepsVar = parsed.optLong("proposals_evaluated", stepsVar)
                }
                if (parsed.has("promotions_submitted")) {
                    promotionsVar = parsed.optLong("promotions_submitted", promotionsVar)
                }
                if (parsed.has("promotions_won")) {
                    val won = parsed.optLong("promotions_won", promotionsVar)
                    if (won > promotionsVar) promotionsVar = won
                }
                if (parsed.has("canary_passed")) {
                    canaryPassedVar = parsed.optBoolean("canary_passed", canaryPassedVar)
                }
                if (parsed.has("local_tps") && !parsed.isNull("local_tps")) {
                    latestTpsVar = parsed.optDouble("local_tps", latestTpsVar.toDouble()).toFloat()
                } else if (parsed.optBoolean("paused_for_thermal", false) ||
                    parsed.optString("event") == "thermal_cooldown"
                ) {
                    latestTpsVar = 0f
                }
                if (parsed.has("incumbent_tps") && !parsed.isNull("incumbent_tps")) {
                    incumbentTpsVar =
                        parsed.optDouble("incumbent_tps", incumbentTpsVar.toDouble()).toFloat()
                }
                if (parsed.has("anchor_cosine") && !parsed.isNull("anchor_cosine")) {
                    anchorCosineVar =
                        parsed.optDouble("anchor_cosine", anchorCosineVar.toDouble()).toFloat()
                }
                if (parsed.has("temp_c") && !parsed.isNull("temp_c")) {
                    batteryTempCVar = parsed.optDouble("temp_c", batteryTempCVar.toDouble()).toFloat()
                }
                if (parsed.has("battery_pct") && !parsed.isNull("battery_pct")) {
                    batteryPctVar = parsed.optInt("battery_pct", batteryPctVar)
                }
                if (parsed.has("battery_charging") && !parsed.isNull("battery_charging")) {
                    batteryChargingVar = parsed.optBoolean("battery_charging", batteryChargingVar)
                }
                if (parsed.has("thermal_state")) {
                    thermalStateVar = parsed.optString("thermal_state", thermalStateVar)
                }
                if (parsed.has("vault_size_mb") && !parsed.isNull("vault_size_mb")) {
                    vaultDecimalMbVar = parsed.optDouble("vault_size_mb", vaultDecimalMbVar)
                }

                // Miner ledger telemetry fields
                if (parsed.has("miner_linked")) {
                    minerLinkedVar = parsed.optBoolean("miner_linked", minerLinkedVar)
                }
                if (parsed.has("account_handle") && !parsed.isNull("account_handle")) {
                    parsed.optString("account_handle", "").takeIf { it.isNotBlank() }?.let {
                        accountHandleVar = it
                    }
                }
                if (parsed.has("device_id") && !parsed.isNull("device_id")) {
                    parsed.optString("device_id", "").takeIf { it.isNotBlank() }?.let {
                        deviceIdVar = it
                    }
                }
                if (parsed.has("device_label") && !parsed.isNull("device_label")) {
                    parsed.optString("device_label", "").takeIf { it.isNotBlank() }?.let {
                        deviceLabelVar = it
                    }
                }
                if (parsed.has("account_balance_micro") && !parsed.isNull("account_balance_micro")) {
                    accountBalanceMicroVar =
                        parsed.optLong("account_balance_micro", accountBalanceMicroVar)
                    persistBalances = minerLinkedVar
                }
                if (parsed.has("device_earned_micro") && !parsed.isNull("device_earned_micro")) {
                    deviceEarnedMicroVar =
                        parsed.optLong("device_earned_micro", deviceEarnedMicroVar)
                    persistBalances = minerLinkedVar
                }
                if (parsed.has("verified_batches") && !parsed.isNull("verified_batches")) {
                    verifiedBatchesVar = parsed.optLong("verified_batches", verifiedBatchesVar)
                }
                if (parsed.has("reward_minted_micro") && !parsed.isNull("reward_minted_micro")) {
                    lastRewardMintedMicroVar =
                        parsed.optLong("reward_minted_micro", lastRewardMintedMicroVar)
                }
                balToSave = accountBalanceMicroVar
                devEarnedToSave = deviceEarnedMicroVar
            }
            if (pushGraphPoint) {
                recordHistoryTickLocked(latestTpsVar, batteryTempCVar)
            }
        }

        if (persistBalances) {
            applicationContext
                .getSharedPreferences(MINER_PREFS_NAME, Context.MODE_PRIVATE)
                .edit()
                .putLong(KEY_ACCOUNT_BALANCE_MICRO, balToSave)
                .putLong(KEY_DEVICE_EARNED_MICRO, devEarnedToSave)
                .apply()
        }

        val outbound = if (parsed != null) {
            synchronized(telemetryLock) {
                parsed.put("battery_temp_c", (batteryTempCVar * 10.0f).toInt() / 10.0)
                parsed.put("battery_pct", batteryPctVar)
                parsed.put("battery_charging", batteryChargingVar)
                parsed.put("thermal_state", thermalStateVar)
                parsed.put("oled_keep_alive_active", blackOledShowing)
                if (!parsed.has("enable_black_oled_activity")) {
                    parsed.put("enable_black_oled_activity", oledAllowedByGuardFlag.get())
                }
            }
            parsed.toString()
        } else {
            sanitizedRaw
        }
        broadcastStatus(outbound)
    }

    private fun gracefulCheckpointAndStop(startId: Int) {
        val wasRunning = running.getAndSet(false)
        serviceRunningFlag.set(false)
        oledAllowedByGuardFlag.set(false)
        oledGuardEvaluatedFlag.set(false)
        if (Thread.currentThread() !== workerThread) {
            workerThread?.interrupt()
        }
        if (oledEnabledFlag.getAndSet(false)) {
            sendBroadcast(
                Intent(ACTION_OLED_STATE_CHANGED).apply {
                    setPackage(packageName)
                    putExtra(EXTRA_FORCE_OLED_PANEL, false)
                }
            )
        }
        synchronized(telemetryLock) {
            forgeLinkStateVar = "IDLE"
        }
        dismissBlackOledKeepAlive()
        releaseLocks()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) {
            stopForeground(STOP_FOREGROUND_REMOVE)
        } else {
            @Suppress("DEPRECATION")
            stopForeground(true)
        }

        val finalizeShutdown = {
            if (wasRunning && NativeBridge.isNativeLoaded()) {
                val ckpt = runCatching { NativeBridge.nativeCheckpointAndShutdown() }.getOrNull()
                if (ckpt != null) {
                    ingestAndBroadcastJson(ckpt, pushGraphPoint = false)
                }
            } else {
                broadcastStatus("{\"ok\":true,\"event\":\"stopped\"}")
            }
            stopSelf(startId)
        }

        if (Looper.myLooper() == Looper.getMainLooper()) {
            jniControlExecutor.execute(finalizeShutdown)
        } else {
            finalizeShutdown()
        }
    }

    @Synchronized
    private fun syncBlackOledKeepAlive(shouldShow: Boolean) {
        if (shouldShow && !blackOledShowing) {
            blackOledShowing = true
            val oledIntent = Intent(this, BlackOledKeepAliveActivity::class.java).apply {
                addFlags(
                    Intent.FLAG_ACTIVITY_NEW_TASK
                        or Intent.FLAG_ACTIVITY_SINGLE_TOP
                        or Intent.FLAG_ACTIVITY_NO_ANIMATION
                )
            }
            runCatching { startActivity(oledIntent) }.onFailure {
                blackOledShowing = false
            }
        } else if (!shouldShow && blackOledShowing) {
            dismissBlackOledKeepAlive()
        }
    }

    @Synchronized
    private fun dismissBlackOledKeepAlive() {
        blackOledShowing = false
        sendBroadcast(
            Intent(BlackOledKeepAliveActivity.ACTION_CLOSE_BLACK_OLED).setPackage(packageName)
        )
    }

    private fun detectSocIdentifier(): String {
        val socMfg = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            "${Build.SOC_MANUFACTURER} ${Build.SOC_MODEL}"
        } else {
            ""
        }
        return "$socMfg ${Build.HARDWARE} ${Build.BOARD}".trim()
    }

    private fun isQualcommSnapdragonSoc(soc: String): Boolean {
        val lower = soc.trim().lowercase(Locale.US)
        return lower.contains("qualcomm") ||
            lower.contains("snapdragon") ||
            lower.contains("qcom") ||
            lower.startsWith("sm8") ||
            lower.startsWith("sm7") ||
            lower.startsWith("sm6") ||
            lower.startsWith("sdm") ||
            lower.startsWith("msm")
    }

    private fun detectConfirmedIpsLcdPanel(): Boolean {
        val sysfsCandidates = arrayOf(
            "/sys/class/graphics/fb0/msm_fb_type",
            "/sys/class/drm/card0-DSI-1/panel_name"
        )
        for (path in sysfsCandidates) {
            val raw = runCatching { File(path).takeIf { it.canRead() }?.readText() }
                .getOrNull()
                ?.lowercase(Locale.US)
                ?: continue
            if ((raw.contains("lcd") || raw.contains("ips")) &&
                !raw.contains("oled") &&
                !raw.contains("amoled")
            ) {
                return true
            }
        }
        return false
    }

    /**
     * Acquires ONLY the partial CPU wake lock needed for background synthesis.
     * `WifiManager.MulticastLock` is intentionally NOT held during normal operation (`[F-11]`)
     * to prevent continuous Wi-Fi broadcast/multicast radio drain; use
     * [withScopedUdpDiscoveryMulticastLock] only while actively scanning LAN UDP beacons.
     */
    private fun acquireCpuWakeLock() {
        val pm = getSystemService(Context.POWER_SERVICE) as? PowerManager
        if (wakeLock == null && pm != null) {
            wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "AetherMesh::RingCpuLock")
                .apply { setReferenceCounted(false); acquire() }
        }
    }

    /**
     * Acquires `WifiManager.MulticastLock` strictly for the duration of an active UDP multicast
     * discovery scan and releases it immediately in `finally`.
     */
    fun <T> withScopedUdpDiscoveryMulticastLock(scanBlock: () -> T): T {
        val wm = applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
        val tempLock = wm?.createMulticastLock("AetherMesh::ScopedLanUdpScan")
            ?.apply { setReferenceCounted(false) }
        return try {
            runCatching { tempLock?.acquire() }
            scanBlock()
        } finally {
            runCatching {
                if (tempLock?.isHeld == true) tempLock.release()
            }
        }
    }

    private fun releaseLocks() {
        runCatching {
            if (wakeLock?.isHeld == true) wakeLock?.release()
        }
        wakeLock = null
    }

    private fun promoteToSpecialUseForeground(titleText: String, contentText: String) {
        lastNotificationTitle = titleText
        lastNotificationBody = contentText
        val notification = buildNotification(titleText, contentText)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            val fgsMask = ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE or
                ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE
            startForeground(NOTIFICATION_ID, notification, fgsMask)
        } else {
            startForeground(NOTIFICATION_ID, notification)
        }
    }

    private fun updateNotification(titleText: String, contentText: String) {
        lastNotificationTitle = titleText
        lastNotificationBody = contentText
        val nm = getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager
        nm?.notify(NOTIFICATION_ID, buildNotification(titleText, contentText))
    }

    private fun buildNotification(titleText: String, contentText: String): Notification {
        val pendingFlags = PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE

        val openIntent = Intent(this, MainActivity::class.java).apply {
            addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP)
        }
        val openPi = PendingIntent.getActivity(this, REQ_NOTIF_OPEN_APP, openIntent, pendingFlags)

        val pauseIntent = Intent(this, OptimizerForegroundService::class.java).apply {
            action = ACTION_STOP_RING
        }
        val pausePi = PendingIntent.getService(this, REQ_NOTIF_PAUSE_MINING, pauseIntent, pendingFlags)
        val pauseAction = Notification.Action.Builder(
            Icon.createWithResource(this, android.R.drawable.ic_media_pause),
            "Pause",
            pausePi
        ).build()

        // Launch BlackOledKeepAliveActivity directly via getActivity when enabling OLED Saver so
        // Android 12-15 notification trampoline rules never block entering OLED mode from the shade.
        val oledActive = oledEnabledFlag.get()
        val oledAction = if (oledActive) {
            val exitOledIntent = Intent(this, OptimizerForegroundService::class.java).apply {
                action = ACTION_UPDATE_OLED_MODE
                putExtra(EXTRA_FORCE_OLED_PANEL, false)
            }
            val exitOledPi = PendingIntent.getService(
                this,
                REQ_NOTIF_OLED_ACTION,
                exitOledIntent,
                pendingFlags
            )
            Notification.Action.Builder(
                Icon.createWithResource(this, android.R.drawable.ic_menu_view),
                "Exit OLED",
                exitOledPi
            ).build()
        } else {
            val enterOledIntent = Intent(this, BlackOledKeepAliveActivity::class.java).apply {
                addFlags(
                    Intent.FLAG_ACTIVITY_NEW_TASK
                        or Intent.FLAG_ACTIVITY_SINGLE_TOP
                        or Intent.FLAG_ACTIVITY_NO_ANIMATION
                )
            }
            val enterOledPi = PendingIntent.getActivity(
                this,
                REQ_NOTIF_OLED_ACTION,
                enterOledIntent,
                pendingFlags
            )
            Notification.Action.Builder(
                Icon.createWithResource(this, android.R.drawable.ic_lock_lock),
                "OLED Saver",
                enterOledPi
            ).build()
        }

        val pendingUpdate = UpdateChecker.loadAvailableUpdate(this)
        val effectiveContentText = if (pendingUpdate != null) {
            val tag = "[Update v${pendingUpdate.versionName} available - Tap to view]"
            if (contentText.contains(tag)) contentText else "$contentText • $tag"
        } else {
            contentText
        }

        val builder = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            Notification.Builder(this, CHANNEL_ID)
        } else {
            @Suppress("DEPRECATION")
            Notification.Builder(this)
        }

        return builder
            .setContentTitle(titleText)
            .setContentText(effectiveContentText)
            .setStyle(Notification.BigTextStyle().bigText(effectiveContentText))
            .setSmallIcon(R.drawable.ic_stat_cocursive)
            .setContentIntent(openPi)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .addAction(pauseAction)
            .addAction(oledAction)
            .build()
    }

    private fun createNotificationChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val chan = NotificationChannel(
                CHANNEL_ID,
                "CoCursive Miner",
                NotificationManager.IMPORTANCE_LOW
            )
            val nm = getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager
            nm?.createNotificationChannel(chan)
        }
    }

    private fun broadcastStatus(jsonPayload: String) {
        val intent = Intent(ACTION_STATUS_BROADCAST).apply {
            setPackage(packageName)
            putExtra(EXTRA_STATUS_JSON, jsonPayload)
        }
        sendBroadcast(intent)
    }
}
