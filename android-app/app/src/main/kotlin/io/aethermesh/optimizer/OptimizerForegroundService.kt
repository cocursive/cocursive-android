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
import android.view.Display
import android.view.WindowManager
import org.json.JSONObject
import java.io.File
import java.util.concurrent.atomic.AtomicBoolean

class OptimizerForegroundService : Service() {

    companion object {
        const val CHANNEL_ID = "aethermesh_optimizer_ring"
        const val NOTIFICATION_ID = 4202
        const val ACTION_START_RING = "io.aethermesh.optimizer.ACTION_START_RING"
        const val ACTION_STOP_RING = "io.aethermesh.optimizer.ACTION_STOP_RING"
        const val ACTION_STATUS_BROADCAST = "io.aethermesh.optimizer.ACTION_STATUS_BROADCAST"
        const val EXTRA_SERVER_URL = "extra_server_url"
        const val EXTRA_WEBHOOK_URL = "extra_webhook_url"
        const val EXTRA_FORCE_OLED_PANEL = "extra_force_oled_panel"
        const val EXTRA_STATUS_JSON = "extra_status_json"
    }

    private val running = AtomicBoolean(false)
    private var workerThread: Thread? = null
    private var wakeLock: PowerManager.WakeLock? = null
    private var multicastLock: WifiManager.MulticastLock? = null
    private var blackOledShowing: Boolean = false

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        createNotificationChannel()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP_RING) {
            gracefulCheckpointAndStop(startId)
            return START_NOT_STICKY
        }

        val serverUrl = intent?.getStringExtra(EXTRA_SERVER_URL)
            ?.trim()
            ?.takeIf { it.isNotBlank() }
            ?: "https://cocursive.com"
        val webhookUrl = intent?.getStringExtra(EXTRA_WEBHOOK_URL)
        val oledDetected = intent?.getBooleanExtra(EXTRA_FORCE_OLED_PANEL, detectLikelyOledPanel())
            ?: detectLikelyOledPanel()

        promoteToSpecialUseForeground("Initializing 2-4 phone LAN Optimizer Ring...")
        acquireRadioAndCpuLocks()

        if (running.compareAndSet(false, true)) {
            startOptimizerLoop(serverUrl, webhookUrl, oledDetected, startId)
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
        dismissBlackOledKeepAlive()
        releaseLocks()
        super.onDestroy()
    }

    private fun startOptimizerLoop(
        serverUrl: String,
        webhookUrl: String?,
        displayIsOled: Boolean,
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
                    put("display_is_oled", displayIsOled)
                    put("server_url", serverUrl)
                    put("vault_dir", vaultDir)
                    if (!webhookUrl.isNullOrBlank()) {
                        put("smart_plug_webhook_url", webhookUrl)
                    } else {
                        put("smart_plug_webhook_url", JSONObject.NULL)
                    }
                }
                val initStatus = NativeBridge.nativeInitRingNode(initCfg.toString())
                broadcastStatus(initStatus)
            }

            while (running.get()) {
                val (tempC, pct) = readBatteryTelemetry()
                var allowCompute = tempC < 37.5f

                if (NativeBridge.isNativeLoaded()) {
                    val tickJson = NativeBridge.nativeEvaluateHardwareTick(tempC, pct, true)
                    broadcastStatus(tickJson)
                    val parsed = runCatching { JSONObject(tickJson) }.getOrNull()
                    allowCompute = parsed?.optBoolean("allow_compute", allowCompute) ?: allowCompute
                    val wantBlackOled = parsed?.optBoolean("enable_black_oled_activity", false) ?: false
                    syncBlackOledKeepAlive(wantBlackOled)
                } else {
                    syncBlackOledKeepAlive(false)
                }

                if (allowCompute && NativeBridge.isNativeLoaded()) {
                    val stepResult = NativeBridge.nativeRunForgeOptimizationStep()
                    broadcastStatus(stepResult)
                    updateNotificationText("Active @ ${"%.1f".format(tempC)}C ($pct%) — Forge Ring Running")
                    // Immediately disable OLED wake screen during inter-batch idle polling!
                    val idleTick = NativeBridge.nativeEvaluateHardwareTick(tempC, pct, false)
                    val idleParsed = runCatching { JSONObject(idleTick) }.getOrNull()
                    syncBlackOledKeepAlive(
                        idleParsed?.optBoolean("enable_black_oled_activity", false) ?: false
                    )
                } else {
                    syncBlackOledKeepAlive(false)
                    updateNotificationText("Thermal Cooldown @ ${"%.1f".format(tempC)}C (resumes <= 34.0C)")
                }

                try {
                    Thread.sleep(2500L)
                } catch (_: InterruptedException) {
                    break
                }
            }

            gracefulCheckpointAndStop(startId)
        }, "aethermesh-apk-ring-worker").also { it.start() }
    }

    private fun gracefulCheckpointAndStop(startId: Int) {
        running.set(false)
        dismissBlackOledKeepAlive()
        if (NativeBridge.isNativeLoaded()) {
            val ckpt = NativeBridge.nativeCheckpointAndShutdown()
            broadcastStatus(ckpt)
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

    private fun syncBlackOledKeepAlive(shouldShow: Boolean) {
        if (shouldShow && !blackOledShowing) {
            blackOledShowing = true
            val oledIntent = Intent(this, BlackOledKeepAliveActivity::class.java).apply {
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
            }
            runCatching { startActivity(oledIntent) }
        } else if (!shouldShow && blackOledShowing) {
            dismissBlackOledKeepAlive()
        }
    }

    private fun dismissBlackOledKeepAlive() {
        blackOledShowing = false
        sendBroadcast(Intent(BlackOledKeepAliveActivity.ACTION_CLOSE_BLACK_OLED).setPackage(packageName))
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

    private fun detectLikelyOledPanel(): Boolean {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) {
            val wm = getSystemService(Context.WINDOW_SERVICE) as? WindowManager
            @Suppress("DEPRECATION")
            val display: Display? = wm?.defaultDisplay
            @Suppress("DEPRECATION")
            val hdrTypes = display?.hdrCapabilities?.supportedHdrTypes
            if (hdrTypes != null && hdrTypes.isNotEmpty()) {
                return true
            }
        }
        return false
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
