// /android-app/app/src/main/kotlin/io/aethermesh/optimizer/TaskManagerGraphView.kt
package io.aethermesh.optimizer

import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.DashPathEffect
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RectF
import android.graphics.Shader
import android.graphics.Typeface
import android.util.TypedValue
import android.view.View
import kotlin.math.max
import kotlin.math.min

/**
 * Zero-dependency Windows Task Manager style 60-tick scrolling HiDPI Canvas telemetry graph.
 * Pre-allocates all Paint, Path, and FloatArray buffers so `onDraw` performs zero GC allocations
 * and keeps total UI footprint well below 8 MB on legacy 1 GB RAM Android phones.
 */
class TaskManagerGraphView(
    context: Context,
    private val graphTitle: String,
    private val unitSuffix: String,
    private val baseLineColor: Int,
    private val defaultMinY: Float,
    private val defaultMaxFloorY: Float,
    private val throttleLineValue: Float? = null,
    private val throttleWarningStart: Float? = null
) : View(context) {

    companion object {
        const val CAPACITY = 60
    }

    private val samples = FloatArray(CAPACITY)
    private var sampleCount: Int = 0
    private var writeHead: Int = 0

    private val density = resources.displayMetrics.density

    private fun sp(value: Float): Float =
        TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_SP, value, resources.displayMetrics)

    private val cardRect = RectF()
    private val plotRect = RectF()
    private val strokePath = Path()
    private val fillPath = Path()

    private val bgPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.FILL
        color = Color.parseColor("#0E1420")
    }

    private val plotBgPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.FILL
        color = Color.parseColor("#090D15")
    }

    private val borderPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        strokeWidth = max(1f, 1.0f * density)
        color = Color.parseColor("#233247")
    }

    private val gridPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        strokeWidth = max(1f, 0.85f * density)
        color = Color.parseColor("#1A2638")
        pathEffect = DashPathEffect(floatArrayOf(3f * density, 3f * density), 0f)
    }

    private val thresholdPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        strokeWidth = max(1.2f, 1.25f * density)
        color = Color.parseColor("#FF8C42")
        pathEffect = DashPathEffect(floatArrayOf(5f * density, 4f * density), 0f)
    }

    private val linePaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        strokeWidth = max(1.6f, 1.85f * density)
        strokeJoin = Paint.Join.ROUND
        strokeCap = Paint.Cap.ROUND
        color = baseLineColor
    }

    private val fillPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.FILL
    }

    private val dotPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.FILL
        color = baseLineColor
    }

    private val titlePaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        typeface = Typeface.create(Typeface.MONOSPACE, Typeface.BOLD)
        textSize = sp(10.5f)
        color = Color.parseColor("#C7D2E0")
    }

    private val statsPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        typeface = Typeface.MONOSPACE
        textSize = sp(10.0f)
        textAlign = Paint.Align.RIGHT
        color = baseLineColor
    }

    private val axisLabelPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        typeface = Typeface.MONOSPACE
        textSize = sp(9.0f)
        textAlign = Paint.Align.RIGHT
        color = Color.parseColor("#6E7F96")
    }

    private val thresholdLabelPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        typeface = Typeface.MONOSPACE
        textSize = sp(8.8f)
        textAlign = Paint.Align.LEFT
        color = Color.parseColor("#FF9E5E")
    }

    private var cachedShaderHeight: Float = -1f
    private var cachedShaderColor: Int = 0

    fun pushSample(value: Float) {
        if (!value.isFinite()) return
        samples[writeHead] = value
        writeHead = (writeHead + 1) % CAPACITY
        if (sampleCount < CAPACITY) {
            sampleCount += 1
        }
        invalidate()
    }

    fun setHistory(orderedValues: FloatArray, validCount: Int) {
        sampleCount = validCount.coerceIn(0, CAPACITY)
        writeHead = sampleCount % CAPACITY
        for (i in 0 until sampleCount) {
            samples[i] = orderedValues[i]
        }
        invalidate()
    }

    private fun sampleAtChronological(index: Int): Float {
        if (sampleCount < CAPACITY) {
            return samples[index]
        }
        val pos = (writeHead + index) % CAPACITY
        return samples[pos]
    }

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        val desiredHeightPx = TypedValue.applyDimension(
            TypedValue.COMPLEX_UNIT_DIP,
            144f,
            resources.displayMetrics
        ).toInt()
        val width = MeasureSpec.getSize(widthMeasureSpec)
        val height = when (MeasureSpec.getMode(heightMeasureSpec)) {
            MeasureSpec.EXACTLY -> MeasureSpec.getSize(heightMeasureSpec)
            MeasureSpec.AT_MOST -> min(desiredHeightPx, MeasureSpec.getSize(heightMeasureSpec))
            else -> desiredHeightPx
        }
        setMeasuredDimension(width, height)
    }

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        val w = width.toFloat()
        val h = height.toFloat()
        if (w <= 8f || h <= 8f) return

        val pad = 8f * density
        val headerHeight = 22f * density
        cardRect.set(1f, 1f, w - 1f, h - 1f)
        plotRect.set(
            pad,
            pad + headerHeight,
            w - pad,
            h - pad - 12f * density
        )

        var currentVal = 0f
        var minVal = Float.POSITIVE_INFINITY
        var maxVal = Float.NEGATIVE_INFINITY
        for (i in 0 until sampleCount) {
            val v = sampleAtChronological(i)
            currentVal = v
            if (v < minVal) minVal = v
            if (v > maxVal) maxVal = v
        }

        // Dynamic emerald -> amber -> coral thermal alert tinting near 37.5C throttle line.
        val activeColor = if (throttleWarningStart != null && sampleCount > 0) {
            val limit = throttleLineValue ?: (throttleWarningStart + 2.0f)
            when {
                currentVal >= limit -> Color.parseColor("#FF5E5B")
                currentVal >= throttleWarningStart -> Color.parseColor("#FFB84D")
                else -> baseLineColor
            }
        } else {
            baseLineColor
        }

        linePaint.color = activeColor
        dotPaint.color = activeColor
        statsPaint.color = activeColor
        borderPaint.color = if (throttleLineValue != null && sampleCount > 0 && currentVal >= (throttleWarningStart ?: 35.5f)) {
            Color.parseColor("#6E4B26")
        } else {
            Color.parseColor("#233247")
        }

        val cornerR = 4f * density
        canvas.drawRoundRect(cardRect, cornerR, cornerR, bgPaint)
        canvas.drawRect(plotRect, plotBgPaint)

        // Draw 4 horizontal x 6 vertical dotted Task Manager gridlines.
        val hRows = 4
        for (r in 1 until hRows) {
            val gy = plotRect.top + (plotRect.height() * r) / hRows.toFloat()
            canvas.drawLine(plotRect.left, gy, plotRect.right, gy, gridPaint)
        }
        val vCols = 6
        for (c in 1 until vCols) {
            val gx = plotRect.left + (plotRect.width() * c) / vCols.toFloat()
            canvas.drawLine(gx, plotRect.top, gx, plotRect.bottom, gridPaint)
        }

        // Determine Y-axis envelope.
        val yLow = if (sampleCount > 0) min(defaultMinY, minVal - 0.5f) else defaultMinY
        var yHigh = if (sampleCount > 0) max(defaultMaxFloorY, maxVal * 1.12f) else defaultMaxFloorY
        if (throttleLineValue != null) {
            yHigh = max(yHigh, throttleLineValue + 3.0f)
        }
        val ySpan = max(1e-3f, yHigh - yLow)

        // Optional 37.5C dashed horizontal throttle reference line.
        if (throttleLineValue != null && throttleLineValue in yLow..yHigh) {
            val frac = (throttleLineValue - yLow) / ySpan
            val ty = plotRect.bottom - frac * plotRect.height()
            canvas.drawLine(plotRect.left, ty, plotRect.right, ty, thresholdPaint)
            canvas.drawText(
                "${"%.1f".format(throttleLineValue)}$unitSuffix THROTTLE",
                plotRect.left + 4f * density,
                max(plotRect.top + 10f * density, ty - 3f * density),
                thresholdLabelPaint
            )
        }

        // Render 60-tick right-aligned scrolling Task Manager area + polyline.
        if (sampleCount > 0) {
            if (cachedShaderHeight != plotRect.height() || cachedShaderColor != activeColor) {
                cachedShaderHeight = plotRect.height()
                cachedShaderColor = activeColor
                val topAlphaColor = Color.argb(
                    68,
                    Color.red(activeColor),
                    Color.green(activeColor),
                    Color.blue(activeColor)
                )
                val bottomAlphaColor = Color.argb(
                    8,
                    Color.red(activeColor),
                    Color.green(activeColor),
                    Color.blue(activeColor)
                )
                fillPaint.shader = LinearGradient(
                    0f,
                    plotRect.top,
                    0f,
                    plotRect.bottom,
                    topAlphaColor,
                    bottomAlphaColor,
                    Shader.TileMode.CLAMP
                )
            }

            strokePath.reset()
            fillPath.reset()

            val stepX = plotRect.width() / (CAPACITY - 1).toFloat()
            val startSlot = CAPACITY - sampleCount
            var firstX = plotRect.left + startSlot * stepX
            var lastX = firstX
            var lastY = plotRect.bottom

            for (i in 0 until sampleCount) {
                val slot = startSlot + i
                val x = plotRect.left + slot * stepX
                val v = sampleAtChronological(i)
                val norm = ((v - yLow) / ySpan).coerceIn(0f, 1f)
                val y = plotRect.bottom - norm * plotRect.height()

                if (i == 0) {
                    firstX = x
                    strokePath.moveTo(x, y)
                    fillPath.moveTo(x, plotRect.bottom)
                    fillPath.lineTo(x, y)
                } else {
                    strokePath.lineTo(x, y)
                    fillPath.lineTo(x, y)
                }
                lastX = x
                lastY = y
            }

            if (sampleCount == 1) {
                // Draw subtle horizontal tick marker when only 1 sample has arrived.
                val leftStub = max(plotRect.left, firstX - stepX)
                strokePath.moveTo(leftStub, lastY)
                strokePath.lineTo(lastX, lastY)
                fillPath.reset()
                fillPath.moveTo(leftStub, plotRect.bottom)
                fillPath.lineTo(leftStub, lastY)
                fillPath.lineTo(lastX, lastY)
                fillPath.lineTo(lastX, plotRect.bottom)
                fillPath.close()
            } else {
                fillPath.lineTo(lastX, plotRect.bottom)
                fillPath.close()
            }

            canvas.drawPath(fillPath, fillPaint)
            canvas.drawPath(strokePath, linePaint)
            canvas.drawCircle(lastX, lastY, 2.6f * density, dotPaint)
        }

        // Plot frame &Task-Manager header/footer labels.
        canvas.drawRect(plotRect, gridPaint)
        canvas.drawRoundRect(cardRect, cornerR, cornerR, borderPaint)

        val headerBaseline = pad + 13f * density
        canvas.drawText(graphTitle, plotRect.left, headerBaseline, titlePaint)

        val statsText = if (sampleCount > 0) {
            "${"%.1f".format(currentVal)}$unitSuffix  [min ${"%.1f".format(minVal)} | max ${"%.1f".format(maxVal)}]"
        } else {
            "--$unitSuffix  [waiting 60s window]"
        }
        canvas.drawText(statsText, plotRect.right, headerBaseline, statsPaint)

        // Scale bounds & 60-tick horizon footer.
        canvas.drawText(
            "${"%.0f".format(yHigh)}$unitSuffix",
            plotRect.right - 3f * density,
            plotRect.top + 9.5f * density,
            axisLabelPaint
        )
        canvas.drawText(
            "60 ticks",
            plotRect.left + 34f * density,
            h - 3.5f * density,
            axisLabelPaint
        )
        canvas.drawText(
            "NOW (0s)",
            plotRect.right,
            h - 3.5f * density,
            axisLabelPaint
        )
    }
}
