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
import android.net.wifi.WifiManager
import android.os.BatteryManager
import android.os.Build
import android.os.IBinder
import android.os.PowerManager
import org.json.JSONObject
import java.io.File
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference

class OptimizerForegroundService : Service() {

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
        val thermalState: String,
        val vaultSizeDecimalMb: Double,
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
        const val ACTION_STATUS_BROADCAST = "io.aethermesh.optimizer.ACTION_STATUS_BROADCAST"
        const val ACTION_OLED_STATE_CHANGED = "io.aethermesh.optimizer.ACTION_OLED_STATE_CHANGED"

        const val EXTRA_SERVER_URL = "extra_server_url"
        const val EXTRA_WEBHOOK_URL = "extra_webhook_url"
        const val EXTRA_FORCE_OLED_PANEL = "extra_force_oled_panel"
        const val EXTRA_STATUS_JSON = "extra_status_json"

        private const val RING_HISTORY_CAPACITY = 60

        private val serviceRunningFlag = AtomicBoolean(false)
        private val oledEnabledFlag = AtomicBoolean(false)
        private val activeServerUrlRef = AtomicReference("https://cocursive.com")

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
        private var thermalStateVar: String = "ActiveCompute"
        private var vaultDecimalMbVar: Double = 0.0
        private var lastRawJsonVar: String = ""

        private val tpsRing = FloatArray(RING_HISTORY_CAPACITY)
        private val tempRing = FloatArray(RING_HISTORY_CAPACITY)
        private var historyWriteHead: Int = 0
        private var historyCountVar: Int = 0

        fun isServiceRunning(): Boolean = serviceRunningFlag.get()

        fun isOledEnabled(): Boolean = oledEnabledFlag.get()

        /**
         * Updates the live OLED flag immediately and notifies `OptimizerForegroundService` (when active)
         * and `MainActivity` (when `notifyUi == true`, e.g. on user tap-to-exit from black screen).
         */
        fun setOledEnabledFromUi(context: Context, enabled: Boolean, notifyUi: Boolean) {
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
                thermalState = thermalStateVar,
                vaultSizeDecimalMb = vaultDecimalMbVar,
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
    private var workerThread: Thread? = null
    private var wakeLock: PowerManager.WakeLock? = null
    private var multicastLock: WifiManager.MulticastLock? = null
    @Volatile
    private var blackOledShowing: Boolean = false

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        createNotificationChannel()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_STOP_RING -> {
                gracefulCheckpointAndStop(startId)
                return START_NOT_STICKY
            }
            ACTION_UPDATE_OLED_MODE -> {
                val wantOled = intent.getBooleanExtra(EXTRA_FORCE_OLED_PANEL, oledEnabledFlag.get())
                oledEnabledFlag.set(wantOled)
                if (NativeBridge.isNativeLoaded() && running.get()) {
                    runCatching {
                        NativeBridge.nativeUpdateRuntimeConfig(activeServerUrlRef.get(), wantOled)
                    }
                }
                syncBlackOledKeepAlive(wantOled && running.get() && lastAllowCompute.get())
                return if (running.get()) START_STICKY else START_NOT_STICKY
            }
        }

        val serverUrl = intent?.getStringExtra(EXTRA_SERVER_URL)
            ?.trim()
            ?.takeIf { it.isNotBlank() }
            ?: activeServerUrlRef.get().takeIf { it.isNotBlank() }
            ?: "https://cocursive.com"
        val webhookUrl = intent?.getStringExtra(EXTRA_WEBHOOK_URL)?.trim()
        val oledRequested = if (intent != null && intent.hasExtra(EXTRA_FORCE_OLED_PANEL)) {
            intent.getBooleanExtra(EXTRA_FORCE_OLED_PANEL, false)
        } else {
            oledEnabledFlag.get()
        }

        activeServerUrlRef.set(serverUrl)
        oledEnabledFlag.set(oledRequested)

        promoteToSpecialUseForeground("Connecting to $serverUrl & LAN Optimizer Ring...")
        acquireRadioAndCpuLocks()

        if (running.compareAndSet(false, true)) {
            serviceRunningFlag.set(true)
            synchronized(telemetryLock) {
                forgeLinkStateVar = "SYNCING"
            }
            startOptimizerLoop(serverUrl, webhookUrl, oledRequested, startId)
        } else {
            // Service is already running: hot-update serverUrl & OLED toggle without restarting!
            if (NativeBridge.isNativeLoaded()) {
                val upd = NativeBridge.nativeUpdateRuntimeConfig(serverUrl, oledRequested)
                ingestAndBroadcastJson(upd, pushGraphPoint = false)
            }
            syncBlackOledKeepAlive(oledRequested && lastAllowCompute.get())
        }
        return START_STICKY
    }

    // Android 14 (API 34) graceful FGS timeout hook.
    override fun onTimeout(startId: Int) {
        gracefulCheckpointAndStop(startId)
    }

    // Android 15/16+ (API 35+) typed FGS timeout hook ensuring zero uncheckpointed crashes.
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
        val vaultDir = File(filesDir, "gguf_flash_vault").absolutePath
        val nodeId = "${Build.MODEL.replace(' ', '_')}_${Build.SUPPORTED_ABIS.firstOrNull() ?: "arm"}"

        workerThread = Thread({
            if (NativeBridge.isNativeLoaded()) {
                val initCfg = JSONObject().apply {
                    put("node_id", nodeId)
                    put("soc_identifier", socName)
                    put("display_is_oled", initialOled)
                    put("server_url", initialServerUrl)
                    put("vault_dir", vaultDir)
                    if (!webhookUrl.isNullOrBlank()) {
                        put("smart_plug_webhook_url", webhookUrl)
                    } else {
                        put("smart_plug_webhook_url", JSONObject.NULL)
                    }
                }
                val initStatus = NativeBridge.nativeInitRingNode(initCfg.toString())
                ingestAndBroadcastJson(initStatus, pushGraphPoint = false)
            }

            while (running.get()) {
                val (tempC, pct) = readBatteryTelemetry()
                var allowCompute = tempC < 37.5f

                if (NativeBridge.isNativeLoaded()) {
                    val tickJson = NativeBridge.nativeEvaluateHardwareTick(tempC, pct, true)
                    val parsed = runCatching { JSONObject(tickJson) }.getOrNull()
                    allowCompute = parsed?.optBoolean("allow_compute", allowCompute) ?: allowCompute
                    lastAllowCompute.set(allowCompute)
                    synchronized(telemetryLock) {
                        batteryTempCVar = tempC
                        batteryPctVar = pct
                        thermalStateVar = parsed?.optString("thermal_state", thermalStateVar)
                            ?: thermalStateVar
                    }
                } else {
                    lastAllowCompute.set(allowCompute)
                    synchronized(telemetryLock) {
                        batteryTempCVar = tempC
                        batteryPctVar = pct
                    }
                }

                // Keep BlackOledKeepAliveActivity steadily open across batch & sleep ticks (ZERO 2.5s flicker!).
                syncBlackOledKeepAlive(oledEnabledFlag.get() && allowCompute && running.get())

                if (allowCompute && NativeBridge.isNativeLoaded()) {
                    synchronized(telemetryLock) {
                        if (forgeLinkStateVar == "IDLE") {
                            forgeLinkStateVar = "SYNCING"
                        }
                    }
                    val stepResult = NativeBridge.nativeRunForgeOptimizationStep()
                    ingestAndBroadcastJson(stepResult, pushGraphPoint = true)
                    val snap = readSnapshot()
                    updateNotificationText(
                        "Step ${snap.steps} • ${"%.1f".format(snap.latestTps)} TPS • ${"%.1f".format(tempC)}°C ($pct%) • ${snap.forgeLinkState}"
                    )
                } else {
                    val pausePayload = JSONObject().apply {
                        put("ok", true)
                        put("event", "thermal_cooldown")
                        put("allow_compute", false)
                        put("temp_c", tempC.toDouble())
                        put("battery_pct", pct)
                        put("thermal_state", "PausedCooldown")
                    }.toString()
                    ingestAndBroadcastJson(pausePayload, pushGraphPoint = true)
                    updateNotificationText("Thermal Cooldown @ ${"%.1f".format(tempC)}°C (resumes <= 34.0°C)")
                }

                // Re-verify OLED state right after step in case user toggled while JNI step was executing.
                syncBlackOledKeepAlive(oledEnabledFlag.get() && lastAllowCompute.get() && running.get())

                try {
                    Thread.sleep(2500L)
                } catch (_: InterruptedException) {
                    break
                }
            }

            gracefulCheckpointAndStop(startId)
        }, "aethermesh-apk-ring-worker").also { it.start() }
    }

    private fun ingestAndBroadcastJson(rawJson: String, pushGraphPoint: Boolean) {
        val parsed = runCatching { JSONObject(rawJson) }.getOrNull()
        synchronized(telemetryLock) {
            lastRawJsonVar = rawJson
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
                if (parsed.has("thermal_state")) {
                    thermalStateVar = parsed.optString("thermal_state", thermalStateVar)
                }
                if (parsed.has("vault_size_mb") && !parsed.isNull("vault_size_mb")) {
                    vaultDecimalMbVar = parsed.optDouble("vault_size_mb", vaultDecimalMbVar)
                }
            }
            if (pushGraphPoint) {
                recordHistoryTickLocked(latestTpsVar, batteryTempCVar)
            }
        }

        // Enrich broadcast envelope with current battery & thermal fields for live listeners.
        val outbound = if (parsed != null) {
            synchronized(telemetryLock) {
                parsed.put("battery_temp_c", (batteryTempCVar * 10.0f).toInt() / 10.0)
                parsed.put("battery_pct", batteryPctVar)
                parsed.put("thermal_state", thermalStateVar)
                parsed.put("oled_keep_alive_active", blackOledShowing)
            }
            parsed.toString()
        } else {
            rawJson
        }
        broadcastStatus(outbound)
    }

    private fun gracefulCheckpointAndStop(startId: Int) {
        running.set(false)
        serviceRunningFlag.set(false)
        synchronized(telemetryLock) {
            forgeLinkStateVar = "STOPPED"
        }
        dismissBlackOledKeepAlive()
        if (NativeBridge.isNativeLoaded()) {
            val ckpt = NativeBridge.nativeCheckpointAndShutdown()
            ingestAndBroadcastJson(ckpt, pushGraphPoint = false)
        }
        releaseLocks()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) {
            stopForeground(STOP_FOREGROUND_REMOVE)
        } else {
            @Suppress("DEPRECATION")
            stopForeground(true)
        }
        stopSelf(startId)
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

    private fun readBatteryTelemetry(): Pair<Float, Int> {
        val filter = IntentFilter(Intent.ACTION_BATTERY_CHANGED)
        val status = registerReceiver(null, filter)
        val tenths = status?.getIntExtra(BatteryManager.EXTRA_TEMPERATURE, 300) ?: 300
        val level = status?.getIntExtra(BatteryManager.EXTRA_LEVEL, 55) ?: 55
        val scale = (status?.getIntExtra(BatteryManager.EXTRA_SCALE, 100) ?: 100).coerceAtLeast(1)
        val pct = ((level * 100) / scale).coerceIn(0, 100)
        return Pair(tenths / 10.0f, pct)
    }

    private fun detectSocIdentifier(): String {
        val socMfg = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            "${Build.SOC_MANUFACTURER} ${Build.SOC_MODEL}"
        } else {
            ""
        }
        return "$socMfg ${Build.HARDWARE} ${Build.BOARD}".trim()
    }

    private fun acquireRadioAndCpuLocks() {
        val pm = getSystemService(Context.POWER_SERVICE) as? PowerManager
        if (wakeLock == null && pm != null) {
            wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "AetherMesh::RingCpuLock")
                .apply { setReferenceCounted(false); acquire() }
        }
        val wm = applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
        if (multicastLock == null && wm != null) {
            multicastLock = wm.createMulticastLock("AetherMesh::LanDiscoveryMulticast")
                .apply { setReferenceCounted(false); acquire() }
        }
    }

    private fun releaseLocks() {
        runCatching {
            if (multicastLock?.isHeld == true) multicastLock?.release()
        }
        multicastLock = null
        runCatching {
            if (wakeLock?.isHeld == true) wakeLock?.release()
        }
        wakeLock = null
    }

    private fun promoteToSpecialUseForeground(contentText: String) {
        val notification = buildNotification(contentText)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            val fgsMask = ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE or
                ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE
            startForeground(NOTIFICATION_ID, notification, fgsMask)
        } else {
            startForeground(NOTIFICATION_ID, notification)
        }
    }

    private fun updateNotificationText(contentText: String) {
        val nm = getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager
        nm?.notify(NOTIFICATION_ID, buildNotification(contentText))
    }

    private fun buildNotification(contentText: String): Notification {
        val openIntent = Intent(this, MainActivity::class.java)
        val pendingFlags = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        } else {
            PendingIntent.FLAG_UPDATE_CURRENT
        }
        val pi = PendingIntent.getActivity(this, 0, openIntent, pendingFlags)

        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            Notification.Builder(this, CHANNEL_ID)
                .setContentTitle("CoCursive AetherMesh APK Ring")
                .setContentText(contentText)
                .setSmallIcon(android.R.drawable.stat_notify_sync)
                .setContentIntent(pi)
                .setOngoing(true)
                .build()
        } else {
            @Suppress("DEPRECATION")
            Notification.Builder(this)
                .setContentTitle("CoCursive AetherMesh APK Ring")
                .setContentText(contentText)
                .setSmallIcon(android.R.drawable.stat_notify_sync)
                .setContentIntent(pi)
                .setOngoing(true)
                .build()
        }
    }

    private fun createNotificationChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val chan = NotificationChannel(
                CHANNEL_ID,
                "CoCursive AetherMesh APK Ring",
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
