package so.cap.mobile.services.overlay

import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RectF
import android.text.TextPaint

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
        val wide = style.dp(2.6f)
        val tall = style.dp(6.4f)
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
        seconds: Float,
        paused: Boolean,
        microphone: Boolean?,
        level: Float,
        shown: Float,
    ) {
        if (shown <= 0f) return
        val rim = style.dp(RADIUS - 3f)
        line.strokeWidth = style.dp(1.1f)
        line.style = Paint.Style.STROKE
        for (tick in 0 until 12) {
            canvas.save()
            canvas.rotate(tick * 30f, centreX, centreY)
            line.color = style.secondary
            line.alpha = (shown * if (tick % 3 == 0) 170 else 95).toInt()
            canvas.drawLine(centreX, centreY - rim, centreX, centreY - rim + style.dp(3f), line)
            canvas.restore()
        }
        val wide =
            when {
                clock.length <= 4 -> 14.5f
                clock.length == 5 -> 12.5f
                else -> 9f
            }
        text.textSize = style.dp(wide)
        text.color = if (paused) style.secondary else style.ink
        text.alpha = (255 * shown).toInt()
        val hasStatus = paused || microphone != null
        val middle = centreY - if (hasStatus) style.dp(2f) else 0f
        canvas.drawText(
            clock,
            centreX,
            middle - (text.fontMetrics.ascent + text.fontMetrics.descent) / 2,
            text,
        )
        val status = middle + style.dp(12f)
        fill.color = style.accent
        fill.alpha = (255 * shown).toInt()
        if (paused) {
            for (side in listOf(-1f, 1f)) {
                box.set(
                    centreX + side * style.dp(2.2f) - style.dp(1.1f),
                    status - style.dp(3.4f),
                    centreX + side * style.dp(2.2f) + style.dp(1.1f),
                    status + style.dp(3.4f),
                )
                canvas.drawRoundRect(box, style.dp(0.8f), style.dp(0.8f), fill)
            }
        } else if (microphone != null) {
            val half = style.dp(if (microphone) mixed(1.5f, 8f, level) else 6f)
            if (!microphone) {
                fill.color = style.secondary
                fill.alpha = (110 * shown).toInt()
            }
            val thick = style.dp(if (microphone) 1.5f else 0.75f)
            box.set(centreX - half, status - thick, centreX + half, status + thick)
            canvas.drawRoundRect(box, thick, thick, fill)
            if (!microphone) {
                line.color = style.secondary
                line.alpha = (220 * shown).toInt()
                line.strokeWidth = style.dp(1.4f)
                canvas.drawLine(
                    centreX - style.dp(3f),
                    status - style.dp(3f),
                    centreX + style.dp(3f),
                    status + style.dp(3f),
                    line,
                )
            }
        }
        canvas.save()
        canvas.translate(centreX, centreY)
        canvas.rotate(seconds % 60 * 6f)
        canvas.translate(0f, -style.dp(RADIUS - 1f))
        fill.color = OverlayStyle.TIME
        fill.alpha = (255 * shown).toInt()
        canvas.drawPath(flag, fill)
        line.color = OverlayStyle.TIME
        line.alpha = (255 * shown).toInt()
        line.strokeWidth = style.dp(1.2f)
        canvas.drawLine(0f, style.dp(5f), 0f, style.dp(9f), line)
        canvas.restore()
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
    }
}

internal fun mixed(from: Float, to: Float, share: Float): Float = from + (to - from) * share
