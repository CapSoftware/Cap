package so.cap.mobile.services.overlay

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.BlendMode
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Matrix
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RadialGradient
import android.graphics.Rect
import android.graphics.Shader
import android.hardware.input.InputManager
import android.os.Build
import android.os.SystemClock
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.View
import android.view.WindowInsets
import android.view.WindowManager
import android.widget.FrameLayout
import android.window.OnBackInvokedDispatcher
import androidx.graphics.lowlatency.LowLatencyCanvasView
import java.util.concurrent.ConcurrentLinkedQueue
import kotlin.math.hypot
import so.cap.kit.InkBoard
import so.cap.kit.InkChoice
import so.cap.kit.InkLine
import so.cap.kit.InkOutline
import so.cap.kit.InkPen
import so.cap.kit.InkShapes
import so.cap.kit.InkTool
import so.cap.kit.SpringSpec
import so.cap.kit.SpringValue
import so.cap.kit.TidyInk

internal class InkCanvas(
    private val context: Context,
    private val windows: WindowManager,
    private val style: OverlayStyle,
    private val onInking: (Boolean) -> Unit,
    private val onChanged: () -> Unit,
    private val onBack: () -> Unit,
) {
    private class Mark(
        val colour: Int,
        val tool: InkTool,
        val line: InkLine,
        val tidy: TidyInk? = null,
    ) {
        val settled = SpringValue(0.0, SpringSpec.SMOOTH, 0.002)
        val core = Path()
        val rim = Path()
        var traced = -1.0
        var tracedSize = 0
    }

    private val marks = Marks()
    private val fast = LowLatencyCanvasView(context)
    private val root = Root()
    private val window = OverlayWindow(windows, root, TITLE, touchable = false)
    private val board = InkBoard<Mark>()
    private val loop = FrameLoop(::step)
    private val waiting = ConcurrentLinkedQueue<FloatArray>()
    private val wipe = Runnable { wipeFast() }
    private val spotX = SpringValue(0.0, SPOT)
    private val spotY = SpringValue(0.0, SPOT)
    private val spotSize = SpringValue(0.0, SPOT)
    private val dimmed = SpringValue(0.0, SpringSpec.STILL, 0.002)
    private var pen: InkPen? = null
    private var live: Mark? = null
    private var pointing = false
    private var pointedAt = 0L
    private var spotScale = 1f
    private var fastDrawn = false
    private var cancelledAt = 0L
    private var strayAt = 0L

    var drawing = false
        private set

    var choice = InkChoice()
        private set

    val canUndo: Boolean
        get() = board.canUndo || dimmed.target > 0.0

    init {
        fast.setRenderCallback(Fast())
        root.addView(marks, FrameLayout.LayoutParams(MATCH, MATCH))
        root.addView(fast, FrameLayout.LayoutParams(MATCH, MATCH))
        root.visibility = View.GONE
    }

    fun add(): Boolean {
        window.params.width = MATCH
        window.params.height = MATCH
        return window.add()
    }

    fun remove() {
        loop.stop()
        root.removeCallbacks(wake)
        root.removeCallbacks(wipe)
        window.remove()
    }

    fun start() {
        drawing = true
        root.visibility = View.VISIBLE
        protect(root.resources.displayMetrics.heightPixels / 2f)
        window.touchable(true, takesBack = !immersive())
    }

    // Taking the focus would bring the bars back in a full screen app and can pause a game, and
    // there a swipe from the edge only shows the bars.
    private fun immersive(): Boolean =
        Build.VERSION.SDK_INT < Build.VERSION_CODES.R ||
            !windows.currentWindowMetrics.windowInsets.isVisible(WindowInsets.Type.statusBars())

    // A stroke that starts at the edge is Android's Back gesture except in this band, which is as
    // tall as Android allows. It follows the finger, so a stroke that was taken works the second
    // time.
    private fun protect(y: Float) {
        val reach = style.dp(EDGE_REACH)
        val screen = root.resources.displayMetrics
        val widest = maxOf(screen.widthPixels, screen.heightPixels)
        root.systemGestureExclusionRects =
            listOf(Rect(0, (y - reach).toInt(), widest, (y + reach).toInt()))
    }

    private fun back() {
        if (!drawing) return
        val now = SystemClock.uptimeMillis()
        val stray = now - cancelledAt < STRAY_MILLIS && now - strayAt > AGAIN_MILLIS
        if (stray) strayAt = now else onBack()
    }

    fun stop() {
        if (!drawing) return
        drawing = false
        end(SystemClock.uptimeMillis())
        dimmed.moveTo(0.0)
        // Android drops a touch meant for the app underneath when a window of ours covers it more
        // than this, so ink that stays gets a little lighter once the app has its touches back.
        val lightest =
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                context.getSystemService(InputManager::class.java).maximumObscuringOpacityForTouch
            } else 1f
        window.touchable(false, lightest)
        loop.start()
    }

    fun choose(choice: InkChoice) {
        if (choice.fades != this.choice.fades) {
            board.setFades(choice.fades, SystemClock.uptimeMillis())
            pointedAt = SystemClock.uptimeMillis()
        }
        if (choice.tool != InkTool.SPOTLIGHT) dimmed.moveTo(0.0)
        this.choice = choice
        loop.start()
    }

    fun undo() {
        if (dimmed.target > 0.0) dimmed.moveTo(0.0) else board.undo()
        changed()
    }

    fun clear() {
        dimmed.moveTo(0.0)
        board.clear(SystemClock.uptimeMillis())
        changed()
    }

    private fun changed() {
        marks.invalidate()
        loop.start()
        onChanged()
    }

    private val wake = Runnable { loop.start() }

    private fun step(seconds: Double): Boolean {
        val now = SystemClock.uptimeMillis()
        var moving = false
        for (spring in listOf(spotX, spotY, spotSize, dimmed)) {
            spring.step(seconds)
            moving = moving || !spring.settled
        }
        board.draw(now) { mark, _ ->
            if (mark.tidy != null && !mark.settled.settled) {
                mark.settled.step(seconds)
                moving = true
            }
        }
        val until = pointedAt + SPOT_HOLD_MILLIS - now
        val spotGoes = choice.fades && !pointing && dimmed.target > 0.0
        if (spotGoes && until <= 0) {
            dimmed.moveTo(0.0)
            moving = true
            onChanged()
        }
        val couldUndo = board.canUndo
        val next = board.nextChange(now)
        if (couldUndo != board.canUndo) onChanged()
        marks.invalidate()
        root.removeCallbacks(wake)
        val later = listOfNotNull(next, until.takeIf { spotGoes && it > 0 }).minOrNull()
        if (later == 0L) moving = true
        if (!moving && later != null) root.postDelayed(wake, later)
        if (!moving && !drawing && board.isEmpty && dimmed.settled) root.visibility = View.GONE
        return moving
    }

    private fun begin(event: MotionEvent) {
        root.requestUnbufferedDispatch(event)
        protect(event.y)
        wipeFast()
        board.begin(event.eventTime)
        onInking(true)
        if (choice.tool == InkTool.SPOTLIGHT) {
            pointing = true
            val reach = style.dp(SPOT_RADIUS) * spotScale
            if (dimmed.value == 0.0) {
                spotX.snapTo(event.x.toDouble())
                spotY.snapTo(event.y.toDouble())
                spotSize.snapTo(reach * 1.5)
            }
            spotSize.moveTo(reach.toDouble())
            dimmed.moveTo(1.0)
            point(event.x, event.y)
            onChanged()
            return
        }
        val width = width(choice.tool)
        val even = choice.tool != InkTool.PEN
        pen =
            InkPen(width, style.density, even).also {
                it.begin(event.x, event.y, event.eventTime)
                live = Mark(choice.colour.argb, choice.tool, it.line)
            }
        marks.invalidate()
    }

    private fun move(event: MotionEvent) {
        if (pointing) {
            if (event.pointerCount == 1) point(event.x, event.y)
            return
        }
        val pen = pen ?: return
        var first = pen.line.size
        for (index in 0 until event.historySize) {
            first =
                minOf(
                    first,
                    pen.move(
                        event.getHistoricalX(index),
                        event.getHistoricalY(index),
                        event.getHistoricalEventTime(index),
                    ),
                )
        }
        first = minOf(first, pen.move(event.x, event.y, event.eventTime))
        if (first < pen.line.size) {
            if (choice.tool != InkTool.MARKER) send(pen.line, maxOf(0, first - 1))
            marks.invalidate()
        }
    }

    private fun point(x: Float, y: Float) {
        spotX.moveTo(x.toDouble())
        spotY.moveTo(y.toDouble())
        loop.start()
    }

    private fun send(line: InkLine, from: Int) {
        val points = FloatArray((line.size - from) * 3)
        for (index in from until line.size) {
            val at = (index - from) * 3
            points[at] = line.x(index)
            points[at + 1] = line.y(index)
            points[at + 2] = line.width(index)
        }
        waiting += points
        fastDrawn = true
        fast.renderFrontBufferedLayer()
    }

    // Hiding the front buffer isn't enough: it comes back with everything in it, so a stroke that
    // was undone or had faded would reappear under the next one.
    private fun wipeFast() {
        root.removeCallbacks(wipe)
        waiting.clear()
        if (!fastDrawn) return
        fastDrawn = false
        fast.clear()
    }

    private fun end(now: Long) {
        if (pointing) {
            pointing = false
            pointedAt = now
            board.lift(now)
            onInking(false)
            loop.start()
            return
        }
        val drawn = pen ?: return
        val tool = live?.tool ?: return
        val colour = live?.colour ?: return
        pen = null
        live = null
        val line = drawn.lift()
        val width = width(tool)
        val tidy =
            when (tool) {
                InkTool.ARROW -> InkShapes.arrow(line, width, style.density)
                InkTool.SHAPE -> InkShapes.shape(line, width, style.density)
                InkTool.MARKER -> InkShapes.marker(line, width, style.density)
                InkTool.PEN,
                InkTool.SPOTLIGHT -> null
            }
        val mark = Mark(colour, tool, line, tidy)
        if (tidy != null) mark.settled.moveTo(1.0)
        board.add(mark)
        board.lift(now)
        onInking(false)
        changed()
        // The finished mark has to be on screen before the front buffer goes, or it blinks.
        root.postOnAnimationDelayed(wipe, FRONT_LINGERS_MILLIS)
    }

    private fun cancel() {
        cancelledAt = SystemClock.uptimeMillis()
        if (pointing) {
            end(cancelledAt)
            return
        }
        pen = null
        live = null
        wipeFast()
        board.lift(cancelledAt)
        onInking(false)
        changed()
    }

    private fun width(tool: InkTool): Float =
        style.dp(
            when (tool) {
                InkTool.PEN -> 5.5f
                InkTool.ARROW,
                InkTool.SHAPE,
                InkTool.SPOTLIGHT -> 4.5f
                InkTool.MARKER -> 20f
            }
        )

    private inner class Root : FrameLayout(context) {
        private var span = 0f
        private var from = 1f

        override fun onAttachedToWindow() {
            super.onAttachedToWindow()
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
            findOnBackInvokedDispatcher()?.registerOnBackInvokedCallback(
                OnBackInvokedDispatcher.PRIORITY_DEFAULT
            ) {
                back()
            }
        }

        override fun dispatchKeyEvent(event: KeyEvent): Boolean {
            if (event.keyCode != KeyEvent.KEYCODE_BACK) return super.dispatchKeyEvent(event)
            if (event.action == KeyEvent.ACTION_UP) back()
            return true
        }

        @SuppressLint("ClickableViewAccessibility")
        override fun onTouchEvent(event: MotionEvent): Boolean {
            if (!drawing) return false
            when (event.actionMasked) {
                MotionEvent.ACTION_DOWN -> begin(event)
                MotionEvent.ACTION_POINTER_DOWN ->
                    if (pointing && event.pointerCount == 2) {
                        span = span(event)
                        from = spotScale
                    }
                MotionEvent.ACTION_MOVE -> {
                    if (pointing && event.pointerCount >= 2 && span > 0f) {
                        spotScale = (from * span(event) / span).coerceIn(0.6f, 2.4f)
                        spotSize.moveTo(style.dp(SPOT_RADIUS).toDouble() * spotScale)
                        loop.start()
                    }
                    move(event)
                }
                MotionEvent.ACTION_UP -> end(event.eventTime)
                MotionEvent.ACTION_CANCEL -> cancel()
            }
            return true
        }

        private fun span(event: MotionEvent) =
            hypot(event.getX(1) - event.getX(0), event.getY(1) - event.getY(0))

        override fun onSizeChanged(width: Int, height: Int, oldWidth: Int, oldHeight: Int) {
            super.onSizeChanged(width, height, oldWidth, oldHeight)
            if (oldWidth == 0 || oldHeight == 0) return
            board.forget()
            dimmed.snapTo(0.0)
            pen = null
            live = null
            onInking(false)
            onChanged()
        }
    }

    private inner class Marks : View(context) {
        private val paint = Paint(Paint.ANTI_ALIAS_FLAG)
        private val dark = Paint(Paint.ANTI_ALIAS_FLAG)
        private val hole = Matrix()
        private val shade =
            RadialGradient(
                0f,
                0f,
                1f,
                intArrayOf(Color.TRANSPARENT, Color.TRANSPARENT, DIM),
                floatArrayOf(0f, 0.86f, 1f),
                Shader.TileMode.CLAMP,
            )

        override fun onDraw(canvas: Canvas) {
            val dim = dimmed.value.toFloat().coerceIn(0f, 1f)
            if (dim > 0f) {
                val reach = spotSize.value.toFloat().coerceAtLeast(1f)
                hole.setScale(reach, reach)
                hole.postTranslate(spotX.value.toFloat(), spotY.value.toFloat())
                shade.setLocalMatrix(hole)
                dark.shader = shade
                dark.alpha = (255 * dim).toInt()
                canvas.drawPaint(dark)
            }
            board.draw(SystemClock.uptimeMillis()) { mark, left -> mark(canvas, mark, left) }
            live?.let { mark(canvas, it, 1f) }
        }

        private fun mark(canvas: Canvas, mark: Mark, left: Float) {
            trace(mark)
            if (mark.tool == InkTool.MARKER) {
                paint.color = mark.colour
                paint.alpha = (MARKER_ALPHA * left).toInt()
                canvas.drawPath(mark.core, paint)
                return
            }
            paint.color = RIM
            paint.alpha = (RIM_ALPHA * left).toInt()
            canvas.drawPath(mark.rim, paint)
            paint.color = mark.colour
            paint.alpha = (255 * left).toInt()
            canvas.drawPath(mark.core, paint)
        }

        private fun trace(mark: Mark) {
            val share = mark.settled.value
            if (mark.traced == share && mark.tracedSize == mark.line.size) return
            mark.traced = share
            mark.tracedSize = mark.line.size
            val tidy = mark.tidy
            val lines =
                if (tidy == null) listOf(mark.line)
                else listOf(tidy.at(share.toFloat())) + tidy.head(share.toFloat(), style.density)
            fill(mark.core, lines, 0f)
            if (mark.tool != InkTool.MARKER) fill(mark.rim, lines, style.dp(RIM_WIDTH))
        }

        private fun fill(path: Path, lines: List<InkLine>, grow: Float) {
            path.rewind()
            for (contour in lines.flatMap { InkOutline.of(it, grow) }) {
                path.moveTo(contour[0], contour[1])
                for (at in 2 until contour.size step 2) path.lineTo(contour[at], contour[at + 1])
                path.close()
            }
        }
    }

    private inner class Fast : LowLatencyCanvasView.Callback {
        private val core =
            Paint(Paint.ANTI_ALIAS_FLAG).apply {
                strokeCap = Paint.Cap.ROUND
                this.style = Paint.Style.STROKE
            }
        private val rim =
            Paint(core).apply {
                color = RIM
                alpha = RIM_ALPHA
                blendMode = BlendMode.DST_OVER
            }

        override fun onRedrawRequested(canvas: Canvas, width: Int, height: Int) = Unit

        override fun onDrawFrontBufferedLayer(canvas: Canvas, width: Int, height: Int) {
            while (true) {
                val points = waiting.poll() ?: return
                core.color = choice.colour.argb
                segments(canvas, points, core, 0f)
                segments(canvas, points, rim, style.dp(RIM_WIDTH) * 2)
            }
        }

        private fun segments(canvas: Canvas, points: FloatArray, paint: Paint, grow: Float) {
            for (at in 3 until points.size step 3) {
                paint.strokeWidth = (points[at - 1] + points[at + 2]) / 2 + grow
                canvas.drawLine(points[at - 3], points[at - 2], points[at], points[at + 1], paint)
            }
        }
    }

    private companion object {
        const val TITLE = "Cap drawing"
        const val MATCH = WindowManager.LayoutParams.MATCH_PARENT
        const val RIM = Color.WHITE
        const val RIM_ALPHA = 225
        const val RIM_WIDTH = 1.4f
        const val MARKER_ALPHA = 96
        const val DIM = 0xB30A0C10.toInt()
        const val SPOT_RADIUS = 84f
        const val SPOT_HOLD_MILLIS = 3_000L
        const val FRONT_LINGERS_MILLIS = 34L
        const val EDGE_REACH = 100f
        const val STRAY_MILLIS = 600L
        const val AGAIN_MILLIS = 2_000L
        val SPOT = SpringSpec(stiffness = 1_400.0, damping = 1.0)
    }
}
