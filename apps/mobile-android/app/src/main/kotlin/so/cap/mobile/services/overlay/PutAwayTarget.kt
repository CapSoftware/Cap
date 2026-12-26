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
import kotlin.math.ceil
import kotlin.math.hypot
import kotlin.math.roundToInt
import so.cap.kit.OverlayArea
import so.cap.kit.OverlayBounds
import so.cap.kit.OverlayRoom
import so.cap.kit.OverlaySize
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
    private val left = SpringValue(0.0, SpringSpec.SNAPPY)
    private val top = SpringValue(0.0, SpringSpec.SNAPPY)
    private val springs = listOf(shown, armed, left, top)
    private val loop = FrameLoop(::step)
    private val leave = Runnable { dismiss() }
    private var area = OverlayArea(0, 0, 1, 1, style.density.toDouble())
    private var others = emptyList<OverlayBounds>()
    private var size = OverlaySize(1, 1)
    private var text = ""
    private var lines = emptyList<String>()
    private var saying = false

    init {
        root.clipChildren = false
        root.clipToPadding = false
        root.setPadding(style.dp(PAD), style.dp(PAD), style.dp(PAD), style.dp(PAD))
        root.addView(pill, FrameLayout.LayoutParams(MATCH, MATCH))
        pill.addView(
            undo,
            FrameLayout.LayoutParams(style.dp(48), MATCH, Gravity.END),
        )
        root.visibility = View.GONE
    }

    fun add(): Boolean = window.add()

    fun remove() {
        main.removeCallbacks(leave)
        loop.stop()
        window.remove()
    }

    /** The message keeps clear of the [others], and moves with them while it is up. */
    fun relayout(area: OverlayArea, others: List<OverlayBounds>) {
        this.area = area
        this.others = others
        if (root.isVisible) place(::moveTo)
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

    /** Where a piece whose edge is [reach] from its middle waits to be dropped: just above. */
    fun pull(x: Float, y: Float, reach: Float): PointF? {
        val centreX = (left.target + size.width / 2.0).toFloat()
        val top = top.target.toFloat()
        val near = hypot(x - centreX, y - top - size.height / 2f) < style.dp(NEAR)
        armed.moveTo(if (near) 1.0 else 0.0)
        loop.start()
        return if (near) PointF(centreX, top - style.dp(OverlayRoom.GAP.toFloat()) - reach)
        else null
    }

    fun dismiss() {
        main.removeCallbacks(leave)
        shown.moveTo(0.0)
        window.touchable(false, FAINT)
        loop.start()
    }

    private fun appear() {
        val moves = root.isVisible && shown.value > 0.5
        root.visibility = View.VISIBLE
        place(if (moves) ::moveTo else SpringValue::snapTo)
        // Android fades a window that can't be touched, and the page would show through the words.
        window.touchable(true)
        shown.moveTo(1.0)
        loop.start()
    }

    private fun moveTo(value: SpringValue, target: Double) = value.moveTo(target)

    private fun place(move: (SpringValue, Double) -> Unit) {
        val around = style.dp(if (saying) 76 else 48)
        val widest = area.width - 2 * style.dp(PAD)
        val halves = pill.halves(text)
        val oneLine = pill.width(text)
        val twoLines = maxOf(pill.width(halves.first), pill.width(halves.second))
        val shapes =
            listOf(
                OverlaySize((oneLine + around).coerceAtMost(widest), style.dp(ONE_LINE)),
                OverlaySize((twoLines + around).coerceAtMost(widest), style.dp(TWO_LINES)),
            )
        val placed = OverlayRoom.message(shapes, area, others)
        size = OverlaySize(placed.right - placed.left, placed.bottom - placed.top)
        lines = if (size == shapes.first()) listOf(text) else listOf(halves.first, halves.second)
        move(left, placed.left.toDouble())
        move(top, placed.top.toDouble())
        frame()
        pill.invalidateOutline()
        loop.start()
    }

    private fun frame() {
        val pad = style.dp(PAD)
        window.frame(
            left.value.roundToInt() - pad,
            top.value.roundToInt() - pad,
            size.width + 2 * pad,
            size.height + 2 * pad,
        )
    }

    private fun step(seconds: Double): Boolean {
        springs.forEach { it.step(seconds) }
        frame()
        val here = shown.value.toFloat()
        val near = armed.value.toFloat()
        pill.alpha = here.coerceIn(0f, 1f)
        pill.translationY = (1 - here) * style.dp(28f)
        pill.scaleX = 1 + near * 0.05f
        pill.scaleY = pill.scaleX
        pill.invalidate()
        val moving = springs.any { !it.settled }
        if (!moving && shown.value == 0.0) root.visibility = View.GONE
        return moving
    }

    private inner class Pill : FrameLayout(context) {
        private val words =
            TextPaint(Paint.ANTI_ALIAS_FLAG).apply {
                typeface = this@PutAwayTarget.style.labelFont
                textSize = this@PutAwayTarget.style.sp(TEXT)
            }
        private val fill = Paint(Paint.ANTI_ALIAS_FLAG)
        private val round = this@PutAwayTarget.style.dp(ONE_LINE / 2f)

        init {
            setWillNotDraw(false)
            elevation = this@PutAwayTarget.style.dp(6f)
            accessibilityLiveRegion = ACCESSIBILITY_LIVE_REGION_POLITE
            outlineProvider =
                object : ViewOutlineProvider() {
                    override fun getOutline(view: View, outline: Outline) {
                        outline.setRoundRect(0, 0, view.width, view.height, round)
                    }
                }
        }

        fun announce(text: String) {
            contentDescription = text
        }

        fun width(text: String): Int {
            words.textSize = this@PutAwayTarget.style.sp(TEXT)
            return ceil(words.measureText(text)).toInt()
        }

        /** Two lines as even as the spaces allow. */
        fun halves(text: String): Pair<String, String> =
            text.indices
                .filter { text[it] == ' ' }
                .map { text.substring(0, it) to text.substring(it + 1) }
                .minByOrNull { (first, second) -> maxOf(width(first), width(second)) }
                ?: (text to "")

        override fun onDraw(canvas: Canvas) {
            val look = this@PutAwayTarget.style
            val near = armed.value.toFloat().coerceIn(0f, 1f)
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
            words.textSize = look.sp(TEXT)
            val room = width - look.dp(if (saying) 76f else 48f)
            val wide = lines.maxOf(words::measureText)
            if (wide > room) words.textSize *= room / wide
            words.color = if (near > 0.5f) look.onInk else look.ink
            val line = words.fontSpacing
            val first = height / 2f - line * (lines.size - 1) / 2
            lines.forEachIndexed { index, words ->
                val middle = first + index * line
                canvas.drawText(
                    words,
                    look.dp(24f),
                    middle - (this.words.ascent() + this.words.descent()) / 2,
                    this.words,
                )
            }
        }
    }

    private companion object {
        const val TITLE = "Cap overlay message"
        const val MATCH = FrameLayout.LayoutParams.MATCH_PARENT
        const val ONE_LINE = 48
        const val TWO_LINES = 62
        const val TEXT = 14f
        const val PAD = 12
        const val NEAR = 96f
        const val FAINT = 0.8f
        const val MESSAGE_MILLIS = 5_000L
    }
}
