package so.cap.mobile.services.overlay

import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RectF
import android.text.TextPaint
import androidx.core.graphics.withRotation

internal class DialPainter(private val style: OverlayStyle) {
    private val line = Paint(Paint.ANTI_ALIAS_FLAG).apply { strokeCap = Paint.Cap.ROUND }
    private val fill = Paint(Paint.ANTI_ALIAS_FLAG)
    private val text =
        TextPaint(Paint.ANTI_ALIAS_FLAG).apply {
            typeface = this@DialPainter.style.clockFont
            fontFeatureSettings = "tnum"
            letterSpacing = -0.02f
            textAlign = Paint.Align.CENTER
        }
    private val flag = Path()
    private val box = RectF()

    init {
        val wide = style.dp(2.4f)
        val tall = style.dp(5.6f)
        flag.moveTo(-wide, style.dp(0.6f))
        flag.quadTo(-wide, 0f, -wide + style.dp(0.6f), 0f)
        flag.lineTo(wide - style.dp(0.6f), 0f)
        flag.quadTo(wide, 0f, wide, style.dp(0.6f))
        flag.lineTo(wide, tall * 0.6f)
        flag.lineTo(0f, tall)
        flag.lineTo(-wide, tall * 0.6f)
        flag.close()
    }

    fun face(
        canvas: Canvas,
        centreX: Float,
        centreY: Float,
        clock: String,
        told: Float,
        seconds: Float,
        paused: Boolean,
        shown: Float,
    ) {
        if (shown <= 0f) return
        val rim = style.dp(REACH)
        line.strokeWidth = style.dp(1.1f)
        line.style = Paint.Style.STROKE
        for (tick in 0 until 12) {
            line.color = style.secondary
            line.alpha = (shown * if (tick % 3 == 0) 170 else 95).toInt()
            canvas.withRotation(tick * 30f, centreX, centreY) {
                drawLine(centreX, centreY - rim, centreX, centreY - rim + style.dp(2.6f), line)
            }
        }
        val wide =
            when {
                clock.length <= 4 -> 14f
                clock.length == 5 -> 11.5f
                else -> 8.4f
            }
        text.textSize = style.dp(wide)
        text.color = if (paused) style.secondary else style.ink
        text.alpha = (255 * shown * told).toInt()
        val middle = centreY - if (paused) style.dp(2f) else 0f
        canvas.drawText(
            clock,
            centreX,
            middle - (text.fontMetrics.ascent + text.fontMetrics.descent) / 2,
            text,
        )
        if (paused) {
            val bars = middle + style.dp(11f)
            fill.color = style.accent
            fill.alpha = (255 * shown).toInt()
            for (side in -1..1 step 2) {
                box.set(
                    centreX + side * style.dp(2.2f) - style.dp(1.1f),
                    bars - style.dp(3.2f),
                    centreX + side * style.dp(2.2f) + style.dp(1.1f),
                    bars + style.dp(3.2f),
                )
                canvas.drawRoundRect(box, style.dp(0.8f), style.dp(0.8f), fill)
            }
        }
        fill.color = OverlayStyle.TIME
        fill.alpha = (255 * shown).toInt()
        line.color = OverlayStyle.TIME
        line.alpha = (255 * shown).toInt()
        line.strokeWidth = style.dp(1.2f)
        canvas.withRotation(seconds % 60 * 6f, centreX, centreY) {
            translate(centreX, centreY - rim)
            drawPath(flag, fill)
            drawLine(0f, style.dp(4.6f), 0f, style.dp(7f), line)
        }
    }

    fun sliver(canvas: Canvas, bar: RectF, seconds: Float, shown: Float) {
        if (shown <= 0f) return
        val tall = style.dp(4f)
        val y = bar.top + style.dp(3f) + (bar.height() - style.dp(6f) - tall) * (seconds % 60) / 60
        fill.color = OverlayStyle.TIME
        fill.alpha = (255 * shown).toInt()
        box.set(bar.left, y, bar.right, y + tall)
        canvas.drawRect(box, fill)
    }

    companion object {
        const val RADIUS = 28f

        // Short of the edge, so no corner the dial sits in cuts its hand.
        private const val REACH = 24.5f
    }
}

internal fun mixed(from: Float, to: Float, share: Float): Float = from + (to - from) * share
