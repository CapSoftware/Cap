package so.cap.mobile.features.studio

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.RectF
import android.graphics.Typeface
import androidx.annotation.OptIn
import androidx.core.graphics.createBitmap
import androidx.media3.common.util.UnstableApi
import androidx.media3.effect.BitmapOverlay
import kotlin.math.min
import so.cap.kit.CaptionFrame
import so.cap.kit.CaptionSettings
import so.cap.kit.CaptionStyle
import so.cap.kit.CaptionTrack

class CaptionPainter(
    private val look: CaptionStyle,
    private val width: Int,
    private val height: Int,
) {
    private val shortEdge = min(width, height).toFloat()
    private val baseSize =
        shortEdge *
            when (look) {
                CaptionStyle.CLEAN -> 0.058f
                CaptionStyle.HIGHLIGHT -> 0.062f
                CaptionStyle.BOLD -> 0.072f
                CaptionStyle.MINIMAL -> 0.048f
            }
    private val text =
        Paint(Paint.ANTI_ALIAS_FLAG).apply {
            typeface =
                Typeface.create(
                    Typeface.DEFAULT,
                    if (look == CaptionStyle.MINIMAL) 500
                    else if (look == CaptionStyle.BOLD) 900 else 700,
                    false,
                )
            if (look == CaptionStyle.MINIMAL)
                setShadowLayer(shortEdge * 0.008f, 0f, shortEdge * 0.003f, SHADOW)
        }
    private val stroke =
        Paint(Paint.ANTI_ALIAS_FLAG).apply {
            typeface = text.typeface
            style = Paint.Style.STROKE
            strokeJoin = Paint.Join.ROUND
            color = Color.BLACK
        }
    private val fill = Paint(Paint.ANTI_ALIAS_FLAG)

    /** Where [frame] is drawn, for picking the captions up with a finger. */
    fun bounds(frame: CaptionFrame, lift: Double): RectF {
        text.textSize = baseSize
        val widest = frame.page.lines.maxOf { line -> measure(line.map { it.text }) }
        val limit = width * 0.86f
        val size = if (widest > limit) baseSize * limit / widest else baseSize
        val metrics = text.fontMetrics
        val block =
            (metrics.descent - metrics.ascent) * 1.08f * size / baseSize * frame.page.lines.size
        val bottom = height * (1 - lift.toFloat())
        val half = minOf(widest, limit) / 2 + size
        return RectF(
            width / 2f - half,
            bottom - block - size / 2,
            width / 2f + half,
            bottom + size / 2,
        )
    }

    fun draw(canvas: Canvas, frame: CaptionFrame, lift: Double = CaptionSettings.DEFAULT_LIFT) {
        val lines =
            frame.page.lines.map { line ->
                line.map { if (look == CaptionStyle.BOLD) it.text.uppercase() else it.text }
            }
        text.textSize = baseSize
        val widest = lines.maxOf { measure(it) }
        val limit = width * 0.86f
        if (widest > limit) text.textSize = baseSize * limit / widest
        stroke.textSize = text.textSize
        stroke.strokeWidth = text.textSize * 0.16f
        val metrics = text.fontMetrics
        val lineHeight = (metrics.descent - metrics.ascent) * 1.08f
        val padX = text.textSize * 0.45f
        val padY = text.textSize * 0.25f
        val block = lineHeight * lines.size
        val bottom = height * (1 - lift.toFloat())
        val top = bottom - block
        if (look == CaptionStyle.CLEAN) {
            val boxWidth = lines.maxOf { measure(it) } + padX * 2
            fill.color = BOX
            val radius = text.textSize * 0.35f
            canvas.drawRoundRect(
                RectF((width - boxWidth) / 2, top - padY, (width + boxWidth) / 2, bottom + padY),
                radius,
                radius,
                fill,
            )
        }
        var index = 0
        lines.forEachIndexed { row, line ->
            val baseline =
                top + lineHeight * row - metrics.ascent +
                    (lineHeight - (metrics.descent - metrics.ascent)) / 2
            var x = (width - measure(line)) / 2
            val space = text.measureText(" ")
            for (word in line) {
                val wordWidth = text.measureText(word)
                val active = index == frame.active
                val spoken = index <= frame.active
                if (look == CaptionStyle.HIGHLIGHT && active) {
                    fill.color = BRAND
                    val radius = text.textSize * 0.25f
                    canvas.drawRoundRect(
                        RectF(
                            x - padX * 0.4f,
                            baseline + metrics.ascent * 0.92f,
                            x + wordWidth + padX * 0.4f,
                            baseline + metrics.descent * 1.1f,
                        ),
                        radius,
                        radius,
                        fill,
                    )
                }
                if (look == CaptionStyle.BOLD || look == CaptionStyle.HIGHLIGHT) {
                    canvas.drawText(word, x, baseline, stroke)
                }
                text.color =
                    when (look) {
                        CaptionStyle.CLEAN -> if (spoken) Color.WHITE else UNSPOKEN
                        CaptionStyle.HIGHLIGHT -> Color.WHITE
                        CaptionStyle.BOLD -> if (active) BRAND else Color.WHITE
                        CaptionStyle.MINIMAL -> Color.WHITE
                    }
                canvas.drawText(word, x, baseline, text)
                x += wordWidth + space
                index++
            }
        }
    }

    private fun measure(words: List<String>): Float = text.measureText(words.joinToString(" "))

    companion object {
        val BRAND = Color.rgb(0x47, 0x85, 0xFF)
        private val BOX = Color.argb(0xB3, 0x10, 0x10, 0x12)
        private val UNSPOKEN = Color.argb(0x99, 0xFF, 0xFF, 0xFF)
        private val SHADOW = Color.argb(0xCC, 0, 0, 0)
    }
}

@OptIn(UnstableApi::class)
class CaptionOverlay(
    private val track: CaptionTrack,
    style: CaptionStyle,
    private val width: Int,
    private val height: Int,
    private val lift: Double = CaptionSettings.DEFAULT_LIFT,
) : BitmapOverlay() {
    private val painter = CaptionPainter(style, width, height)
    private val blank = createBitmap(width, height)
    private val pages =
        arrayOf(
            createBitmap(width, height),
            createBitmap(width, height),
        )
    private var shown: CaptionFrame? = null
    private var current = blank
    private var next = 0

    override fun getBitmap(presentationTimeUs: Long): Bitmap {
        val frame = track.at(presentationTimeUs / 1_000_000.0)
        if (frame == shown) return current
        shown = frame
        current =
            if (frame == null) blank
            else
                pages[next].also {
                    next = 1 - next
                    it.eraseColor(android.graphics.Color.TRANSPARENT)
                    painter.draw(Canvas(it), frame, lift)
                }
        return current
    }

    override fun release() {
        super.release()
        blank.recycle()
        pages.forEach { it.recycle() }
    }
}
