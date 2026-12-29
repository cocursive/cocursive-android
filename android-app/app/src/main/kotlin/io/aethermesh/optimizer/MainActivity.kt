// /android-app/app/src/main/kotlin/io/aethermesh/optimizer/MainActivity.kt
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
import android.widget.Button
import android.widget.CheckBox
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView

class MainActivity : Activity() {

    private lateinit var telemetryView: TextView
    private lateinit var serverInput: EditText
    private lateinit var webhookInput: EditText
    private lateinit var oledCheckbox: CheckBox

    private val statusReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            val payload = intent?.getStringExtra(OptimizerForegroundService.EXTRA_STATUS_JSON)
            if (!payload.isNullOrBlank()) {
                telemetryView.text = payload
            }
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        // Lightweight zero-bloat native View hierarchy keeping UI RAM < 8 MB on legacy 1 GB phones.
        val rootScroll = ScrollView(this).apply {
            setBackgroundColor(Color.parseColor("#0B0F17"))
        }
        val container = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(36, 48, 36, 48)
        }

        val title = TextView(this).apply {
            text = "COCURSIVE // AETHERMESH APK RING"
            textSize = 18f
            typeface = Typeface.MONOSPACE
            setTextColor(Color.parseColor("#5CE1E6"))
        }

        val subtitle = TextView(this).apply {
            text = "1-8 GB RAM Collaborative Qwen2.5-Coder Flash-mmap Forge Node"
            textSize = 12f
            setTextColor(Color.parseColor("#9AA5B4"))
            setPadding(0, 8, 0, 28)
        }

        serverInput = EditText(this).apply {
            setText("https://cocursive.com")
            hint = "CoCursive Forge URL (https://cocursive.com or http:// LAN)"
            setTextColor(Color.WHITE)
            setHintTextColor(Color.GRAY)
        }

        webhookInput = EditText(this).apply {
            setText("")
            hint = "Optional Smart-Plug Webhook (http://192.168.1.50/plug)"
            setTextColor(Color.WHITE)
            setHintTextColor(Color.GRAY)
        }

        oledCheckbox = CheckBox(this).apply {
            text = "OLED Panel Verified (Snapdragon Black Keep-Alive Guard)"
            setTextColor(Color.parseColor("#D1D7E0"))
            isChecked = false
        }

        val startButton = Button(this).apply {
            text = "CONNECT COCURSIVE & START FORGE FGS"
            setOnClickListener { startRingService() }
        }

        val stopButton = Button(this).apply {
            text = "CHECKPOINT & STOP RING"
            setOnClickListener { stopRingService() }
        }

        telemetryView = TextView(this).apply {
            text = "Native NDK Engine Loaded: ${NativeBridge.isNativeLoaded()}\nCoCursive HTTPS Forge: https://cocursive.com\nReady to join 2-4 phone Wi-Fi LAN ring."
            textSize = 12f
            typeface = Typeface.MONOSPACE
            setTextColor(Color.parseColor("#A3F7BF"))
            setPadding(0, 28, 0, 0)
        }

        container.addView(title)
        container.addView(subtitle)
        container.addView(serverInput)
        container.addView(webhookInput)
        container.addView(oledCheckbox)
        container.addView(startButton)
        container.addView(stopButton)
        container.addView(telemetryView)
        rootScroll.addView(container)
        setContentView(rootScroll)
    }

    override fun onStart() {
        super.onStart()
        val filter = IntentFilter(OptimizerForegroundService.ACTION_STATUS_BROADCAST)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            registerReceiver(statusReceiver, filter, Context.RECEIVER_NOT_EXPORTED)
        } else {
            registerReceiver(statusReceiver, filter)
        }
    }

    override fun onStop() {
        runCatching { unregisterReceiver(statusReceiver) }
        super.onStop()
    }

    private fun startRingService() {
        val svcIntent = Intent(this, OptimizerForegroundService::class.java).apply {
            action = OptimizerForegroundService.ACTION_START_RING
            putExtra(OptimizerForegroundService.EXTRA_SERVER_URL, serverInput.text.toString().trim())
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
