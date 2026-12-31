// /android-app/app/src/main/kotlin/io/aethermesh/optimizer/UpdateChecker.kt
package io.aethermesh.optimizer

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.net.URI
import java.net.URL
import java.nio.charset.StandardCharsets
import java.util.Locale
import java.util.concurrent.atomic.AtomicBoolean
import javax.net.ssl.HttpsURLConnection

/**
 * Open-source audit-safe HTTPS update notifier (ZERO `REQUEST_INSTALL_PACKAGES` permission).
 *
 * - Silently polls `https://cocursive.com/api/apk/version` (with `/apk-version.json` fallback)
 *   at app startup and at most once every 6 hours from `OptimizerForegroundService`.
 * - Strictly enforces `https://` and host allowlisting (`cocursive.com` and `github.com` only)
 *   before persisting or opening any browser download link.
 */
object UpdateChecker {

    const val ACTION_UPDATE_STATE_CHANGED = "io.aethermesh.optimizer.ACTION_UPDATE_STATE_CHANGED"

    private const val UPDATE_PREFS_NAME = "cocursive_update_checker"
    private const val KEY_LAST_CHECK_UNIX_MS = "last_check_unix_ms"
    private const val KEY_SAVED_VERSION_CODE = "saved_version_code"
    private const val KEY_SAVED_VERSION_NAME = "saved_version_name"
    private const val KEY_SAVED_DOWNLOAD_URL = "saved_download_url"
    private const val KEY_SAVED_GITHUB_URL = "saved_github_release_url"
    private const val KEY_SAVED_SHA256 = "saved_sha256"
    private const val KEY_SAVED_NOTES = "saved_notes"
    private const val KEY_NOTIFIED_FGS_VERSION_CODE = "notified_fgs_version_code"

    const val PRIMARY_VERSION_URL = "https://cocursive.com/api/apk/version"
    const val FALLBACK_VERSION_URL = "https://cocursive.com/apk-version.json"
    private const val DEFAULT_APK_DOWNLOAD_URL = "https://cocursive.com/AetherMesh-Optimizer.apk"
    private const val HTTP_TIMEOUT_MS = 5_000
    private const val MAX_MANIFEST_BYTES = 32 * 1024
    const val SIX_HOURS_MS = 6L * 60L * 60L * 1_000L
    private const val STARTUP_DEBOUNCE_MS = 10L * 60L * 1_000L

    private val checkInFlight = AtomicBoolean(false)
    private val startupCheckedThisProcess = AtomicBoolean(false)

    @Volatile
    private var lastCheckWallUnixMsMem: Long = -1L

    data class AvailableUpdate(
        val versionCode: Int,
        val versionName: String,
        val downloadUrl: String,
        val githubReleaseUrl: String?,
        val sha256: String,
        val sha256Short: String,
        val notes: String
    )

    fun currentVersionCode(context: Context): Int = runCatching {
        val pkgInfo = context.packageManager.getPackageInfo(context.packageName, 0)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            pkgInfo.longVersionCode.coerceAtMost(Int.MAX_VALUE.toLong()).toInt()
        } else {
            @Suppress("DEPRECATION")
            pkgInfo.versionCode
        }
    }.getOrDefault(10)

    fun currentVersionName(context: Context): String = runCatching {
        context.packageManager.getPackageInfo(context.packageName, 0).versionName
            ?.trim()
            ?.takeIf { it.isNotBlank() }
    }.getOrNull() ?: "0.4.5"

    fun isValidSha256Hex(sha: String?): Boolean {
        val clean = sha?.trim().orEmpty()
        return clean.length == 64 && clean.all { it in '0'..'9' || it in 'a'..'f' }
    }

    /**
     * Verifies that `rawUrl` uses `https://` without userinfo or path-traversal tricks and points
     * exclusively to `cocursive.com` (`*.cocursive.com`) or `https://github.com/cocursive/...`.
     */
    fun isTrustedUpdateHttpsUrl(rawUrl: String?): Boolean {
        val trimmed = rawUrl?.trim().orEmpty()
        if (trimmed.length < 10) return false
        if (trimmed.any { it.isWhitespace() || it.isISOControl() || it == '\\' }) return false
        if (!trimmed.regionMatches(0, "https://", 0, 8, ignoreCase = true)) return false

        val lowerTrimmed = trimmed.lowercase(Locale.US)
        if (lowerTrimmed.contains("%2e") || lowerTrimmed.contains("%2f") || lowerTrimmed.contains("%5c")) {
            return false
        }

        val parsedJava = runCatching { URI(trimmed) }.getOrNull() ?: return false
        if (!parsedJava.scheme.equals("https", ignoreCase = true)) return false
        if (parsedJava.rawUserInfo != null || parsedJava.userInfo != null) return false

        val host = parsedJava.host?.trim()?.lowercase(Locale.US).orEmpty()
        if (host.isEmpty()) return false

        val rawPath = parsedJava.rawPath.orEmpty()
        if (rawPath.split('/').any { it == ".." }) return false

        val androidUri = runCatching { Uri.parse(trimmed) }.getOrNull() ?: return false
        if (!androidUri.scheme.equals("https", ignoreCase = true) ||
            androidUri.host?.lowercase(Locale.US) != host
        ) {
            return false
        }

        if (host == "cocursive.com" || host.endsWith(".cocursive.com")) {
            return true
        }
        if (host == "github.com") {
            val normPath = rawPath.lowercase(Locale.US)
            val androidPath = androidUri.path?.lowercase(Locale.US).orEmpty()
            if (normPath.startsWith("/cocursive/") && androidPath.startsWith("/cocursive/")) {
                val repoRest = normPath.removePrefix("/cocursive/").trim('/')
                return repoRest.isNotEmpty()
            }
        }
        return false
    }

    fun formatShortSha256(sha256: String): String {
        val clean = sha256.trim()
        return if (clean.length >= 20) {
            "${clean.take(8)}...${clean.takeLast(8)}"
        } else {
            clean
        }
    }

    /**
     * Parses and validates an update JSON document against `currentVersionCode`.
     * Uses the Rust JNI parser when loaded and enforces identical pure-Kotlin host/digest checks.
     */
    fun parseAndValidateManifest(rawJson: String, currentVersionCode: Int): AvailableUpdate? {
        if (rawJson.isBlank() || rawJson.length > MAX_MANIFEST_BYTES) return null

        if (NativeBridge.isNativeLoaded()) {
            val jniResp = runCatching {
                NativeBridge.nativeParseUpdateManifest(rawJson, currentVersionCode)
            }.getOrNull()
            if (jniResp != null) {
                val obj = runCatching { JSONObject(jniResp) }.getOrNull() ?: return null
                if (!obj.optBoolean("ok", false) || !obj.optBoolean("update_available", false)) {
                    return null
                }
                val vCode = obj.optInt("version_code", 0)
                val vName = obj.optString("version_name", "").trim()
                val dlUrl = obj.optString("download_url", "").trim()
                val ghUrl = if (obj.isNull("github_release_url")) {
                    null
                } else {
                    obj.optString("github_release_url", "").trim().takeIf { it.isNotEmpty() }
                }
                val sha = obj.optString("sha256", "").trim().lowercase(Locale.US)
                val notes = obj.optString("notes", "").trim()
                if (vCode <= currentVersionCode || vName.isEmpty()) return null
                if (!isValidSha256Hex(sha)) return null
                if (!isTrustedUpdateHttpsUrl(dlUrl)) return null
                if (ghUrl != null && !isTrustedUpdateHttpsUrl(ghUrl)) return null
                return AvailableUpdate(
                    versionCode = vCode,
                    versionName = vName,
                    downloadUrl = dlUrl,
                    githubReleaseUrl = ghUrl,
                    sha256 = sha,
                    sha256Short = formatShortSha256(sha),
                    notes = notes
                )
            }
        }

        // Pure-Kotlin zero-dependency parser fallback (identical fail-closed rules).
        val obj = runCatching { JSONObject(rawJson) }.getOrNull() ?: return null
        val vCode = obj.optInt("version_code", 0)
        if (vCode <= 0 || vCode <= currentVersionCode) return null

        val vName = obj.optString("version_name", "")
            .trim()
            .filter { !it.isISOControl() }
            .take(32)
        if (vName.isEmpty()) return null

        val dlUrl = obj.optString("download_url", "")
            .trim()
            .ifEmpty { DEFAULT_APK_DOWNLOAD_URL }
        if (!isTrustedUpdateHttpsUrl(dlUrl)) return null

        val ghRaw = if (obj.isNull("github_release_url")) {
            ""
        } else {
            obj.optString("github_release_url", "").trim()
        }
        val ghUrl = if (ghRaw.isEmpty()) {
            null
        } else {
            if (!isTrustedUpdateHttpsUrl(ghRaw)) return null
            ghRaw
        }

        val shaToken = obj.optString("sha256", "")
            .trim()
            .removePrefix("sha256:")
            .trim()
            .substringBefore(' ')
            .substringBefore('\t')
            .lowercase(Locale.US)
        if (!isValidSha256Hex(shaToken)) return null

        val notes = obj.optString("notes", "")
            .trim()
            .filter { !it.isISOControl() || it == '\n' }
            .take(280)

        return AvailableUpdate(
            versionCode = vCode,
            versionName = vName,
            downloadUrl = dlUrl,
            githubReleaseUrl = ghUrl,
            sha256 = shaToken,
            sha256Short = formatShortSha256(shaToken),
            notes = notes
        )
    }

    /**
     * Reads any persisted available update from `SharedPreferences`, automatically clearing stale
     * entries when the user has already upgraded (`savedVersionCode <= currentVersionCode`).
     */
    fun loadAvailableUpdate(context: Context): AvailableUpdate? {
        val appCtx = context.applicationContext
        val prefs = appCtx.getSharedPreferences(UPDATE_PREFS_NAME, Context.MODE_PRIVATE)
        val savedCode = prefs.getInt(KEY_SAVED_VERSION_CODE, 0)
        if (savedCode <= 0) return null

        val curCode = currentVersionCode(appCtx)
        if (savedCode <= curCode) {
            clearSavedUpdate(appCtx)
            return null
        }

        val vName = prefs.getString(KEY_SAVED_VERSION_NAME, "")?.trim().orEmpty()
        val dlUrl = prefs.getString(KEY_SAVED_DOWNLOAD_URL, "")?.trim().orEmpty()
        val ghUrl = prefs.getString(KEY_SAVED_GITHUB_URL, "")?.trim()?.takeIf { it.isNotEmpty() }
        val sha = prefs.getString(KEY_SAVED_SHA256, "")?.trim()?.lowercase(Locale.US).orEmpty()
        val notes = prefs.getString(KEY_SAVED_NOTES, "")?.trim().orEmpty()

        if (vName.isEmpty() || !isValidSha256Hex(sha) || !isTrustedUpdateHttpsUrl(dlUrl)) {
            clearSavedUpdate(appCtx)
            return null
        }
        if (ghUrl != null && !isTrustedUpdateHttpsUrl(ghUrl)) {
            clearSavedUpdate(appCtx)
            return null
        }

        return AvailableUpdate(
            versionCode = savedCode,
            versionName = vName,
            downloadUrl = dlUrl,
            githubReleaseUrl = ghUrl,
            sha256 = sha,
            sha256Short = formatShortSha256(sha),
            notes = notes
        )
    }

    /**
     * Silent startup check triggered once when `MainActivity` opens.
     */
    fun checkAtAppStartupAsync(context: Context) {
        val appCtx = context.applicationContext
        loadAvailableUpdate(appCtx) // Prunes stale update immediately if already upgraded.

        val prefs = appCtx.getSharedPreferences(UPDATE_PREFS_NAME, Context.MODE_PRIVATE)
        val now = System.currentTimeMillis()
        val lastCheck = prefs.getLong(KEY_LAST_CHECK_UNIX_MS, 0L)
        if (!startupCheckedThisProcess.compareAndSet(false, true)) {
            if (now - lastCheck in 0 until STARTUP_DEBOUNCE_MS) return
        }

        runSilentCheckAsync(appCtx, onFirstFgsDetection = null)
    }

    /**
     * Silent periodic check triggered from `OptimizerForegroundService` at most once every 6 hours.
     */
    fun maybeCheckFromServiceAsync(
        context: Context,
        onFirstFgsDetection: ((AvailableUpdate) -> Unit)?
    ) {
        val appCtx = context.applicationContext
        val now = System.currentTimeMillis()
        val memLast = lastCheckWallUnixMsMem
        if (memLast > 0L && (now - memLast) in 0 until SIX_HOURS_MS) {
            return
        }

        val prefs = appCtx.getSharedPreferences(UPDATE_PREFS_NAME, Context.MODE_PRIVATE)
        val diskLast = prefs.getLong(KEY_LAST_CHECK_UNIX_MS, 0L)
        lastCheckWallUnixMsMem = diskLast
        if (diskLast > 0L && (now - diskLast) in 0 until SIX_HOURS_MS) {
            return
        }

        runSilentCheckAsync(appCtx, onFirstFgsDetection)
    }

    private fun runSilentCheckAsync(
        appCtx: Context,
        onFirstFgsDetection: ((AvailableUpdate) -> Unit)?
    ) {
        if (!checkInFlight.compareAndSet(false, true)) return

        val stamp = System.currentTimeMillis()
        lastCheckWallUnixMsMem = stamp

        Thread({
            try {
                val prefs = appCtx.getSharedPreferences(UPDATE_PREFS_NAME, Context.MODE_PRIVATE)
                prefs.edit().putLong(KEY_LAST_CHECK_UNIX_MS, stamp).apply()

                val rawJson = fetchHttpsJsonSilently(PRIMARY_VERSION_URL)
                    ?: fetchHttpsJsonSilently(FALLBACK_VERSION_URL)
                    ?: return@Thread

                val curCode = currentVersionCode(appCtx)
                val rawObj = runCatching { JSONObject(rawJson) }.getOrNull()
                val remoteCode = rawObj?.optInt("version_code", 0) ?: 0

                if (remoteCode in 1..curCode) {
                    val hadPrev = prefs.getInt(KEY_SAVED_VERSION_CODE, 0) > 0
                    if (hadPrev) {
                        clearSavedUpdate(appCtx)
                        broadcastUpdateChanged(appCtx)
                    }
                    return@Thread
                }

                val verified = parseAndValidateManifest(rawJson, curCode) ?: return@Thread
                val prevNotified = prefs.getInt(KEY_NOTIFIED_FGS_VERSION_CODE, 0)
                val isFirstDetection = verified.versionCode > prevNotified

                prefs.edit()
                    .putInt(KEY_SAVED_VERSION_CODE, verified.versionCode)
                    .putString(KEY_SAVED_VERSION_NAME, verified.versionName)
                    .putString(KEY_SAVED_DOWNLOAD_URL, verified.downloadUrl)
                    .putString(KEY_SAVED_GITHUB_URL, verified.githubReleaseUrl.orEmpty())
                    .putString(KEY_SAVED_SHA256, verified.sha256)
                    .putString(KEY_SAVED_NOTES, verified.notes)
                    .apply()

                broadcastUpdateChanged(appCtx)

                if (isFirstDetection) {
                    prefs.edit()
                        .putInt(KEY_NOTIFIED_FGS_VERSION_CODE, verified.versionCode)
                        .apply()
                    if (onFirstFgsDetection != null) {
                        onFirstFgsDetection.invoke(verified)
                    } else if (OptimizerForegroundService.isServiceRunning()) {
                        val refreshIntent =
                            Intent(appCtx, OptimizerForegroundService::class.java).apply {
                                action = OptimizerForegroundService.ACTION_REFRESH_NOTIFICATION
                            }
                        runCatching { appCtx.startService(refreshIntent) }
                    }
                }
            } catch (_: Throwable) {
                // Fail-silent by design: 404, DNS, TLS, or offline errors never disturb mining.
            } finally {
                checkInFlight.set(false)
            }
        }, "cocursive-update-checker").apply {
            isDaemon = true
            start()
        }
    }

    private fun fetchHttpsJsonSilently(endpointUrl: String): String? {
        if (!isTrustedUpdateHttpsUrl(endpointUrl)) return null
        var conn: HttpsURLConnection? = null
        return try {
            conn = (URL(endpointUrl).openConnection() as? HttpsURLConnection) ?: return null
            conn.requestMethod = "GET"
            conn.connectTimeout = HTTP_TIMEOUT_MS
            conn.readTimeout = HTTP_TIMEOUT_MS
            conn.instanceFollowRedirects = false
            conn.useCaches = false
            conn.setRequestProperty("User-Agent", "CoCursive-Android-NDK/0.4.5")
            conn.setRequestProperty("Accept", "application/json")

            val status = conn.responseCode
            if (status != HttpsURLConnection.HTTP_OK) {
                return null
            }

            conn.inputStream.use { input ->
                val out = ByteArrayOutputStream(512)
                val buf = ByteArray(1024)
                var total = 0
                while (true) {
                    val n = input.read(buf)
                    if (n < 0) break
                    total += n
                    if (total > MAX_MANIFEST_BYTES) {
                        return null
                    }
                    out.write(buf, 0, n)
                }
                String(out.toByteArray(), StandardCharsets.UTF_8)
            }
        } catch (_: Throwable) {
            null
        } finally {
            runCatching { conn?.disconnect() }
        }
    }

    private fun clearSavedUpdate(appCtx: Context) {
        appCtx.getSharedPreferences(UPDATE_PREFS_NAME, Context.MODE_PRIVATE)
            .edit()
            .remove(KEY_SAVED_VERSION_CODE)
            .remove(KEY_SAVED_VERSION_NAME)
            .remove(KEY_SAVED_DOWNLOAD_URL)
            .remove(KEY_SAVED_GITHUB_URL)
            .remove(KEY_SAVED_SHA256)
            .remove(KEY_SAVED_NOTES)
            .apply()
    }

    private fun broadcastUpdateChanged(appCtx: Context) {
        val intent = Intent(ACTION_UPDATE_STATE_CHANGED).apply {
            setPackage(appCtx.packageName)
        }
        runCatching { appCtx.sendBroadcast(intent) }
    }
}
