package so.cap.mobile.services.overlay

import android.content.Context
import android.graphics.Canvas
import android.graphics.Outline
import android.graphics.Paint
import android.graphics.PointF
import android.os.Handler
import android.os.Looper
import android.text.TextPaint
import android.view.Gravity
import android.view.View
import android.view.ViewOutlineProvider
import android.view.WindowManager
import android.widget.FrameLayout
import androidx.core.view.isVisible
import kotlin.math.hypot
import so.cap.kit.OverlayArea
import so.cap.kit.SpringSpec
import so.cap.kit.SpringValue
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons

internal class PutAwayTarget(
    private val context: Context,
    windows: WindowManager,
    private val style: OverlayStyle,
) {
    private val main = Handler(Looper.getMainLooper())
    private val pill = Pill()
    private val undo =
        OverlayKey(context, style, OverlayKey.Look.ICON).apply {
            icon(CapIcons.Undo)
            contentDescription = context.getString(R.string.overlay_undo)
        }
    private val root = FrameLayout(context)
    private val window = OverlayWindow(windows, root, TITLE, touchable = false)
    private val shown = SpringValue(0.0, SpringSpec.SMOOTH, 0.002)
    private val armed = SpringValue(0.0, SpringSpec.SNAPPY, 0.002)
    private val loop = FrameLoop(::step)
    private val leave = Runnable { dismiss() }
    private var area = OverlayArea(0, 0, 1, 1, style.density.toDouble())
    private var text = ""
    private var saying = false

    init {
        root.clipChildren = false
        root.clipToPadding = false
        root.addView(pill, FrameLayout.LayoutParams(MATCH, MATCH))
        pill.addView(
            undo,
            FrameLayout.LayoutParams(style.dp(48), MATCH, Gravity.END),
        )
        root.visibility = View.GONE
    }

    fun add(area: OverlayArea): Boolean {
        this.area = area
        return window.add()
    }

    fun remove() {
        main.removeCallbacks(leave)
        loop.stop()
        window.remove()
    }

    fun relayout(area: OverlayArea) {
        this.area = area
        if (root.isVisible) frame()
    }

    fun offer(label: Int) {
        main.removeCallbacks(leave)
        saying = false
        text = context.getString(label)
        undo.visibility = View.GONE
        armed.snapTo(0.0)
        appear()
    }

    fun say(message: Int, onUndo: () -> Unit) {
        saying = true
        text = context.getString(message)
        pill.announce(text)
        undo.visibility = View.VISIBLE
        undo.setOnClickListener {
            dismiss()
            onUndo()
        }
        armed.moveTo(0.0)
        appear()
        main.removeCallbacks(leave)
        main.postDelayed(leave, MESSAGE_MILLIS)
    }

    fun pull(x: Float, y: Float): PointF? {
        val centreX = (area.left + area.right) / 2f
        val centreY = area.floor - style.dp(BOTTOM + HEIGHT / 2f)
        val near = hypot(x - centreX, y - centreY) < style.dp(NEAR)
        armed.moveTo(if (near) 1.0 else 0.0)
        loop.start()
        return if (near) PointF(centreX, centreY - style.dp(HEIGHT)) else null
    }

    fun dismiss() {
        main.removeCallbacks(leave)
        shown.moveTo(0.0)
        window.touchable(false, FAINT)
        loop.start()
    }

    private fun appear() {
        root.visibility = View.VISIBLE
        frame()
        // Android fades a window that can't be touched, and the page would show through the words.
        window.touchable(true)
        shown.moveTo(1.0)
        loop.start()
    }

    private fun frame() {
        val pad = style.dp(PAD)
        val room = area.width - style.dp(24)
        val wide = (pill.measured() + style.dp(if (saying) 76 else 48)).toInt().coerceAtMost(room)
        val tall = style.dp(HEIGHT.toInt())
        window.frame(
            (area.left + area.right - wide) / 2 - pad,
            area.floor - style.dp(BOTTOM.toInt()) - tall - pad,
            wide + 2 * pad,
            tall + 2 * pad,
        )
        root.setPadding(pad, pad, pad, pad)
        pill.invalidate()
    }

    private fun step(seconds: Double): Boolean {
        shown.step(seconds)
        armed.step(seconds)
        val here = shown.value.toFloat()
        val near = armed.value.toFloat()
        pill.alpha = here.coerceIn(0f, 1f)
        pill.translationY = (1 - here) * style.dp(28f)
        pill.scaleX = 1 + near * 0.05f
        pill.scaleY = pill.scaleX
        pill.invalidate()
        val moving = !shown.settled || !armed.settled
        if (!moving && shown.value == 0.0) root.visibility = View.GONE
        return moving
    }

    private inner class Pill : FrameLayout(context) {
        private val words =
            TextPaint(Paint.ANTI_ALIAS_FLAG).apply {
                typeface = this@PutAwayTarget.style.labelFont
                textSize = this@PutAwayTarget.style.sp(14f)
            }
        private val fill = Paint(Paint.ANTI_ALIAS_FLAG)

        init {
            setWillNotDraw(false)
            elevation = this@PutAwayTarget.style.dp(6f)
            accessibilityLiveRegion = ACCESSIBILITY_LIVE_REGION_POLITE
            outlineProvider =
                object : ViewOutlineProvider() {
                    override fun getOutline(view: View, outline: Outline) {
                        outline.setRoundRect(0, 0, view.width, view.height, view.height / 2f)
                    }
                }
        }

        fun announce(text: String) {
            contentDescription = text
        }

        fun measured(): Float = words.measureText(text)

        override fun onDraw(canvas: Canvas) {
            val look = this@PutAwayTarget.style
            val near = armed.value.toFloat().coerceIn(0f, 1f)
            val round = height / 2f
            fill.style = Paint.Style.FILL
            fill.color = look.surface
            canvas.drawRoundRect(0f, 0f, width.toFloat(), height.toFloat(), round, round, fill)
            fill.color = look.ink
            fill.alpha = (255 * near).toInt()
            canvas.drawRoundRect(0f, 0f, width.toFloat(), height.toFloat(), round, round, fill)
            fill.style = Paint.Style.STROKE
            fill.color = look.hairline
            fill.strokeWidth = look.dp(1f)
            canvas.drawRoundRect(
                fill.strokeWidth / 2,
                fill.strokeWidth / 2,
                width - fill.strokeWidth / 2,
                height - fill.strokeWidth / 2,
                round,
                round,
                fill,
            )
            words.textSize = look.sp(14f)
            val room = width - look.dp(if (saying) 76f else 48f)
            val wide = words.measureText(text)
            if (wide > room) words.textSize *= room / wide
            words.color = if (near > 0.5f) look.onInk else look.ink
            canvas.drawText(
                text,
                look.dp(24f),
                height / 2f - (words.ascent() + words.descent()) / 2,
                words,
            )
        }
    }

    private companion object {
        const val TITLE = "Cap overlay message"
        const val MATCH = FrameLayout.LayoutParams.MATCH_PARENT
        const val HEIGHT = 48f
        const val BOTTOM = 20f
        const val PAD = 12
        const val NEAR = 96f
        const val FAINT = 0.8f
        const val MESSAGE_MILLIS = 5_000L
    }
}
