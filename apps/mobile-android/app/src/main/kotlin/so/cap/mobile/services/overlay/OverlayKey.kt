package so.cap.mobile.services.overlay

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.RectF
import android.graphics.drawable.Drawable
import android.text.TextPaint
import android.view.MotionEvent
import android.view.View
import android.view.accessibility.AccessibilityNodeInfo
import android.widget.Button
import android.widget.CompoundButton
import androidx.core.graphics.withClip

@SuppressLint("ViewConstructor")
internal class OverlayKey(
    context: Context,
    private val style: OverlayStyle,
    private val look: Look,
) : View(context) {
    enum class Look {
        STRONG,
        CELL,
        ICON,
        SWATCH,
        SWITCH,
    }

    var label = ""
        set(value) {
            if (field == value) return
            field = value
            invalidate()
        }

    var tint: Int? = null
        set(value) {
            if (field == value) return
            field = value
            invalidate()
        }

    var level = 0f
        set(value) {
            if (field == value) return
            field = value
            invalidate()
        }

    var on: Boolean? = null
        set(value) {
            if (field == value) return
            field = value
            invalidate()
        }

    private var icon: Drawable? = null
    private var iconId = 0
    private val text =
        TextPaint(Paint.ANTI_ALIAS_FLAG).apply { typeface = this@OverlayKey.style.labelFont }
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG)
    private val box = RectF()

    init {
        isClickable = true
        isFocusable = true
    }

    fun icon(id: Int) {
        if (iconId == id) return
        iconId = id
        icon = context.getDrawable(id)?.mutate()
        invalidate()
    }

    override fun setEnabled(enabled: Boolean) {
        if (enabled == isEnabled) return
        super.setEnabled(enabled)
        rest()
    }

    @SuppressLint("ClickableViewAccessibility")
    override fun onTouchEvent(event: MotionEvent): Boolean {
        if (isEnabled) {
            when (event.actionMasked) {
                MotionEvent.ACTION_DOWN ->
                    animate().scaleX(PRESSED).scaleY(PRESSED).alpha(DIMMED).setDuration(60)
                MotionEvent.ACTION_UP,
                MotionEvent.ACTION_CANCEL -> rest()
            }
        }
        return super.onTouchEvent(event)
    }

    private fun rest() {
        animate().scaleX(1f).scaleY(1f).alpha(if (isEnabled) 1f else DISABLED).setDuration(180)
    }

    override fun getAccessibilityClassName(): CharSequence =
        if (look == Look.SWITCH) CompoundButton::class.java.name else Button::class.java.name

    override fun onInitializeAccessibilityNodeInfo(info: AccessibilityNodeInfo) {
        super.onInitializeAccessibilityNodeInfo(info)
        val on = on ?: return
        if (look == Look.SWITCH) {
            info.isCheckable = true
            @Suppress("DEPRECATION")
            info.isChecked = on
        } else {
            info.isSelected = on
        }
    }

    override fun onDraw(canvas: Canvas) {
        val colour =
            tint
                ?: when {
                    look == Look.STRONG -> style.onInk
                    on == false && look == Look.CELL -> style.secondary
                    else -> style.ink
                }
        when (look) {
            Look.STRONG -> strong(canvas, colour)
            Look.CELL -> cell(canvas, colour)
            Look.ICON -> symbol(canvas, width / 2f, height / 2f, style.dp(24f), colour)
            Look.SWATCH -> swatch(canvas, colour)
            Look.SWITCH -> switch(canvas)
        }
    }

    private fun strong(canvas: Canvas, colour: Int) {
        box.set(0f, 0f, width.toFloat(), height.toFloat())
        paint.style = Paint.Style.FILL
        paint.color = style.ink
        canvas.drawRoundRect(box, style.dp(14f), style.dp(14f), paint)
        val side = style.dp(18f)
        val gap = style.dp(6f)
        val room = width - side - gap - style.dp(16f)
        fit(style.sp(15f), room)
        text.textAlign = Paint.Align.LEFT
        text.color = colour
        val content = side + gap + text.measureText(label)
        val start = (width - content) / 2
        symbol(canvas, start + side / 2, height / 2f, side, colour)
        canvas.drawText(label, start + side + gap, baseline(height / 2f), text)
    }

    private fun cell(canvas: Canvas, colour: Int) {
        val side = style.dp(24f)
        fit(style.sp(12f), width - style.dp(4f))
        val line = text.fontMetrics.run { descent - ascent }
        val gap = style.dp(5f)
        val top = (height - side - gap - line) / 2
        val centre = width / 2f
        if (level > 0f) {
            paint.style = Paint.Style.FILL
            paint.color = style.accent
            val unit = side / 24
            box.set(centre - 3 * unit, top + 3 * unit, centre + 3 * unit, top + 14 * unit)
            canvas.withClip(box.left, box.bottom - box.height() * level, box.right, box.bottom) {
                drawRoundRect(box, 3 * unit, 3 * unit, paint)
            }
        }
        symbol(canvas, centre, top + side / 2, side, colour)
        text.textAlign = Paint.Align.CENTER
        text.color = colour
        canvas.drawText(label, centre, baseline(top + side + gap + line / 2), text)
    }

    private fun swatch(canvas: Canvas, colour: Int) {
        val centreX = width / 2f
        val centreY = height / 2f
        paint.style = Paint.Style.FILL
        paint.color = colour
        canvas.drawCircle(centreX, centreY, style.dp(if (on == true) 9f else 11f), paint)
        if (on == true) {
            paint.style = Paint.Style.STROKE
            paint.strokeWidth = style.dp(2f)
            canvas.drawCircle(centreX, centreY, style.dp(14f), paint)
        }
    }

    private fun switch(canvas: Canvas) {
        val trackWidth = style.dp(40f)
        val trackHeight = style.dp(24f)
        val centre = height / 2f
        fit(style.sp(14f), width - trackWidth - style.dp(12f))
        text.textAlign = Paint.Align.LEFT
        text.color = style.ink
        canvas.drawText(label, 0f, baseline(centre), text)
        box.set(
            width - trackWidth,
            centre - trackHeight / 2,
            width.toFloat(),
            centre + trackHeight / 2,
        )
        val checked = on == true
        paint.style = Paint.Style.FILL
        paint.color = if (checked) style.accent else style.secondary
        canvas.drawRoundRect(box, trackHeight / 2, trackHeight / 2, paint)
        paint.color = style.surface
        val thumb = trackHeight / 2 - style.dp(3f)
        val inset = trackHeight / 2
        canvas.drawCircle(
            if (checked) box.right - inset else box.left + inset,
            centre,
            thumb,
            paint,
        )
    }

    private fun fit(size: Float, room: Float) {
        text.textSize = size
        val wide = text.measureText(label)
        if (wide > room && room > 0) text.textSize = size * room / wide
    }

    private fun baseline(centre: Float): Float =
        centre - (text.fontMetrics.ascent + text.fontMetrics.descent) / 2

    private fun symbol(canvas: Canvas, centreX: Float, centreY: Float, side: Float, colour: Int) {
        val drawn = icon ?: return
        drawn.setTint(colour)
        drawn.setBounds(
            (centreX - side / 2).toInt(),
            (centreY - side / 2).toInt(),
            (centreX + side / 2).toInt(),
            (centreY + side / 2).toInt(),
        )
        drawn.draw(canvas)
    }

    private companion object {
        const val PRESSED = 0.93f
        const val DIMMED = 0.6f
        const val DISABLED = 0.3f
    }
}
