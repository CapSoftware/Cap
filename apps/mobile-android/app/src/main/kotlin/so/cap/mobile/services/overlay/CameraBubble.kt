package so.cap.mobile.services.overlay

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Outline
import android.graphics.Paint
import android.graphics.PointF
import android.graphics.SurfaceTexture
import android.os.Handler
import android.os.Looper
import android.view.Gravity
import android.view.HapticFeedbackConstants
import android.view.MotionEvent
import android.view.Surface
import android.view.TextureView
import android.view.View
import android.view.ViewConfiguration
import android.view.ViewOutlineProvider
import android.view.WindowManager
import android.widget.FrameLayout
import kotlin.math.hypot
import kotlin.math.roundToInt
import so.cap.kit.BubbleLayout
import so.cap.kit.BubbleSpot
import so.cap.kit.OverlayArea
import so.cap.kit.OverlayBounds
import so.cap.kit.OverlayRoom
import so.cap.kit.SpringSpec
import so.cap.kit.SpringValue
import so.cap.media.CameraCapture
import so.cap.media.GlFrameRenderer
import so.cap.mobile.R
import so.cap.mobile.services.BubbleCamera

internal class CameraBubble(
    private val context: Context,
    windows: WindowManager,
    private val style: OverlayStyle,
    private val actions: Actions,
) {
    interface Actions {
        fun settled(spot: BubbleSpot, round: Boolean)

        fun lifted()

        fun pull(x: Float, y: Float, reach: Float): PointF?

        fun putAway()

        fun lost()
    }

    private val main = Handler(Looper.getMainLooper())
    private val frame = Frame()
    private val texture = TextureView(context)
    private val window = OverlayWindow(windows, frame, TITLE)
    private val full = style.dp(BubbleSpot.MAX_SIZE.toInt())
    private val midX = SpringValue(0.0, SpringSpec.THROWN)
    private val midY = SpringValue(0.0, SpringSpec.THROWN)
    private val size = SpringValue(0.0, SpringSpec.SMOOTH)
    private val corner = SpringValue(0.5, SpringSpec.SMOOTH, FINE)
    private val shown = SpringValue(0.0, SpringSpec.SNAPPY, FINE)
    private val springs = listOf(midX, midY, size, corner, shown)
    private val loop = FrameLoop(::step)
    private var renderer: GlFrameRenderer? = null
    private var camera: CameraCapture? = null
    private var preview: Surface? = null
    private var area = OverlayArea(0, 0, 1, 1, style.density.toDouble())
    private var room: OverlayBounds? = null
    private var controls: OverlayBounds? = null
    private var spot = BubbleSpot.DEFAULT
    private var round = true

    var open = false
        private set

    val held
        get() = frame.busy

    val bounds: OverlayBounds?
        get() {
            if (!open) return null
            val across = size.target / 2
            return OverlayBounds(
                (midX.target - across).roundToInt(),
                (midY.target - across).roundToInt(),
                (midX.target + across).roundToInt(),
                (midY.target + across).roundToInt(),
            )
        }

    init {
        frame.addView(texture, FrameLayout.LayoutParams(full, full, Gravity.CENTER))
        frame.visibility = View.GONE
    }

    fun add(spot: BubbleSpot, round: Boolean): Boolean {
        this.spot = spot
        this.round = round
        corner.snapTo(if (round) CIRCLE else ROUNDED)
        return window.add()
    }

    fun remove() {
        close()
        loop.stop()
        window.remove()
    }

    fun start(): Boolean {
        if (open) return true
        val frames =
            try {
                GlFrameRenderer()
            } catch (_: IllegalStateException) {
                return false
            }
        renderer = frames
        open = true
        rotate()
        preview?.let(frames::setViewfinder)
        camera =
            CameraCapture(
                    context,
                    frames,
                    targetWidth = CAPTURE_LONG,
                    targetHeight = CAPTURE_SHORT,
                    onEvent = { event ->
                        if (
                            event is CameraCapture.Event.Failed ||
                                event is CameraCapture.Event.Interrupted
                        ) {
                            main.post {
                                if (renderer === frames) {
                                    stop()
                                    actions.lost()
                                }
                            }
                        }
                    },
                )
                .also { it.open(BubbleCamera.available(context)) }
        val placed = place()
        size.snapTo(placed.size.toDouble())
        midX.snapTo(placed.x + placed.size / 2.0)
        midY.snapTo(placed.y + placed.size / 2.0)
        shown.snapTo(0.0)
        shown.moveTo(1.0)
        frame.visibility = View.VISIBLE
        sync()
        loop.start()
        return true
    }

    fun stop() {
        if (!open) return
        close()
        shown.moveTo(0.0)
        loop.start()
    }

    /** Makes way for the [controls], or waits in the [room] Cap's own recording screen leaves. */
    fun relayout(area: OverlayArea, controls: OverlayBounds?, room: OverlayBounds?) {
        this.area = area
        this.controls = controls
        this.room = room
        if (!open || held) return
        if (midX.settled && midY.settled)
            for (mid in listOf(midX, midY)) mid.spec = SpringSpec.SNAPPY
        settle()
    }

    fun rotate() {
        renderer?.setDisplayRotation(
            context
                .getSystemService(android.hardware.display.DisplayManager::class.java)
                .getDisplay(android.view.Display.DEFAULT_DISPLAY)
                .rotation * 90
        )
    }

    private fun close() {
        open = false
        camera?.close()
        camera = null
        renderer?.setViewfinder(null)
        renderer?.release()
        renderer = null
    }

    private fun place() =
        room?.let { BubbleLayout.rest(spot, area, it) }
            ?: OverlayRoom.giveWay(BubbleLayout.place(spot, area), area, controls)

    private fun settle(velocityX: Double = midX.velocity, velocityY: Double = midY.velocity) {
        val placed = place()
        size.moveTo(placed.size.toDouble())
        midX.moveTo(placed.x + placed.size / 2.0, velocityX)
        midY.moveTo(placed.y + placed.size / 2.0, velocityY)
        loop.start()
    }

    private fun step(seconds: Double): Boolean {
        springs.forEach { it.step(seconds) }
        sync()
        val moving = springs.any { !it.settled }
        if (!moving && !open) frame.visibility = View.GONE
        return moving
    }

    private fun sync() {
        val across = size.value.roundToInt().coerceAtLeast(1)
        val room =
            if (frame.pinching) full
            else if (size.settled) across else maxOf(size.value, size.target).roundToInt()
        val held = window.params.width
        val outer = if (!size.settled && held in room..full) held else room
        window.frame(
            (midX.value - outer / 2.0).roundToInt(),
            (midY.value - outer / 2.0).roundToInt(),
            outer,
            outer,
        )
        val grown = shown.value.toFloat().coerceAtLeast(0f)
        val scale = (across + style.dp(2f)) / full
        texture.scaleX = scale
        texture.scaleY = scale
        frame.scaleX = mixed(FIRST_SCALE, 1f, grown)
        frame.scaleY = frame.scaleX
        frame.alpha = grown.coerceIn(0f, 1f)
        frame.invalidateOutline()
        frame.invalidate()
    }

    private inner class Frame :
        FrameLayout(context), ThrowGesture.Hand, TextureView.SurfaceTextureListener {
        private val gesture = ThrowGesture(context, this)
        private val ring = Paint(Paint.ANTI_ALIAS_FLAG)
        private val doubleTap = ViewConfiguration.getDoubleTapTimeout().toLong() * 2 / 3
        private val flip = Runnable { changeShape() }
        private var startX = 0.0
        private var startY = 0.0
        private var pulled = false
        private var span = 0f
        private var pinched = BubbleSpot.DEFAULT
        private var tapPending = false

        var pinching = false
            private set

        val busy
            get() = gesture.dragging || pinching

        init {
            ring.style = Paint.Style.STROKE
            ring.strokeWidth = style.dp(RING)
            setBackgroundColor(Color.BLACK)
            clipToOutline = true
            contentDescription = context.getString(R.string.overlay_bubble)
            isClickable = true
            outlineProvider =
                object : ViewOutlineProvider() {
                    override fun getOutline(view: View, outline: Outline) {
                        val inset = inset()
                        outline.setRoundRect(
                            inset.roundToInt(),
                            inset.roundToInt(),
                            (width - inset).roundToInt(),
                            (height - inset).roundToInt(),
                            radius(),
                        )
                    }
                }
        }

        override fun onAttachedToWindow() {
            super.onAttachedToWindow()
            texture.surfaceTextureListener = this
        }

        private fun inset() = ((width - size.value) / 2).toFloat().coerceAtLeast(0f)

        private fun radius() = (size.value * corner.value).toFloat()

        override fun dispatchDraw(canvas: Canvas) {
            super.dispatchDraw(canvas)
            val inset = inset() + ring.strokeWidth / 2
            ring.color = Color.WHITE
            canvas.drawRoundRect(
                inset,
                inset,
                width - inset,
                height - inset,
                radius() - ring.strokeWidth / 2,
                radius() - ring.strokeWidth / 2,
                ring,
            )
        }

        override fun onInterceptTouchEvent(event: MotionEvent) = true

        @SuppressLint("ClickableViewAccessibility")
        override fun onTouchEvent(event: MotionEvent): Boolean {
            if (event.actionMasked == MotionEvent.ACTION_POINTER_DOWN && event.pointerCount == 2) {
                gesture.abandon()
                cancelTap()
                pinching = true
                span = span(event)
                pinched = spot
                sync()
                return true
            }
            if (!pinching) return gesture.follow(event)
            when (event.actionMasked) {
                MotionEvent.ACTION_MOVE -> {
                    if (event.pointerCount >= 2 && span > 0f) {
                        val next = (span(event) / span).toDouble()
                        val resized = BubbleLayout.resize(pinched, next, area)
                        if (resized.size != spot.size) {
                            val limit =
                                resized.size == BubbleSpot.MIN_SIZE ||
                                    resized.size == BubbleSpot.MAX_SIZE
                            if (limit) performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)
                            spot = resized
                            size.snapTo(resized.size * style.density)
                            sync()
                        }
                    }
                }
                MotionEvent.ACTION_UP,
                MotionEvent.ACTION_CANCEL -> {
                    pinching = false
                    settle()
                    actions.settled(spot, round)
                }
            }
            return true
        }

        private fun span(event: MotionEvent) =
            hypot(event.getRawX(1) - event.getRawX(0), event.getRawY(1) - event.getRawY(0))

        override fun performClick(): Boolean {
            super.performClick()
            changeShape()
            return true
        }

        override fun down() {
            shown.moveTo(PRESSED)
            loop.start()
        }

        override fun let() {
            shown.moveTo(1.0)
            loop.start()
        }

        override fun tapped() {
            if (tapPending) {
                cancelTap()
                performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY)
                spot = BubbleLayout.step(spot, area)
                settle()
                actions.settled(spot, round)
            } else {
                tapPending = true
                postDelayed(flip, doubleTap)
            }
        }

        private fun cancelTap() {
            tapPending = false
            removeCallbacks(flip)
        }

        private fun changeShape() {
            tapPending = false
            performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY)
            round = !round
            corner.moveTo(if (round) CIRCLE else ROUNDED)
            loop.start()
            actions.settled(spot, round)
        }

        override fun grabbed() {
            cancelTap()
            performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)
            startX = midX.value
            startY = midY.value
            pulled = false
            actions.lifted()
        }

        override fun dragged(byX: Float, byY: Float) {
            var toX = startX + byX
            var toY = startY + byY
            val pull = actions.pull(toX.toFloat(), toY.toFloat(), size.value.toFloat() / 2)
            if ((pull != null) != pulled) {
                pulled = pull != null
                performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)
            }
            if (pull != null) {
                toX += (pull.x - toX) * PULL
                toY = minOf(toY + (pull.y - toY) * PULL, pull.y.toDouble())
            }
            midX.snapTo(toX)
            midY.snapTo(toY)
            sync()
        }

        override fun thrown(velocityX: Float, velocityY: Float) {
            if (pulled) {
                pulled = false
                actions.putAway()
                return
            }
            val landed =
                BubbleLayout.land(
                    midX.value - size.value / 2,
                    midY.value - size.value / 2,
                    size.target,
                    velocityX.toDouble(),
                    velocityY.toDouble(),
                    area,
                )
            // It can be smaller than its own size for a while, where it has to make way.
            spot = landed.copy(size = spot.size)
            for (mid in listOf(midX, midY)) mid.spec = SpringSpec.THROWN
            settle(velocityX.toDouble(), velocityY.toDouble())
            actions.settled(spot, round)
        }

        override fun onSurfaceTextureAvailable(texture: SurfaceTexture, width: Int, height: Int) {
            preview = Surface(texture)
            renderer?.setViewfinder(preview)
        }

        override fun onSurfaceTextureSizeChanged(texture: SurfaceTexture, width: Int, height: Int) =
            Unit

        override fun onSurfaceTextureDestroyed(texture: SurfaceTexture): Boolean {
            renderer?.setViewfinder(null)
            preview?.release()
            preview = null
            return true
        }

        override fun onSurfaceTextureUpdated(texture: SurfaceTexture) = Unit
    }

    private companion object {
        const val TITLE = "Cap camera bubble"
        const val FINE = 0.002
        const val CIRCLE = 0.5
        const val ROUNDED = 0.26
        const val RING = 3f
        const val PRESSED = 0.94
        const val FIRST_SCALE = 0.4f
        const val PULL = 0.72
        const val CAPTURE_LONG = 960
        const val CAPTURE_SHORT = 720
    }
}
