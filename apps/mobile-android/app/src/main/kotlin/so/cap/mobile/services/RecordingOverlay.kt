package so.cap.mobile.services

import android.Manifest
import android.app.AppOpsManager
import android.content.ComponentCallbacks
import android.content.Context
import android.content.pm.PackageManager
import android.content.res.ColorStateList
import android.content.res.Configuration
import android.graphics.Color
import android.graphics.Outline
import android.graphics.PixelFormat
import android.graphics.SurfaceTexture
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.RippleDrawable
import android.hardware.camera2.CameraAccessException
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraManager
import android.hardware.display.DisplayManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.provider.Settings
import android.util.TypedValue
import android.view.Display
import android.view.Gravity
import android.view.MotionEvent
import android.view.Surface
import android.view.TextureView
import android.view.View
import android.view.ViewConfiguration
import android.view.ViewGroup
import android.view.ViewOutlineProvider
import android.view.WindowInsets
import android.view.WindowManager
import android.view.accessibility.AccessibilityManager
import android.widget.Chronometer
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.TextView
import kotlin.math.abs
import kotlin.math.hypot
import kotlin.math.roundToInt
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch
import so.cap.kit.BubbleLayout
import so.cap.kit.BubbleSpot
import so.cap.kit.OverlayArea
import so.cap.kit.OverlayPlacement
import so.cap.kit.RecordingClock
import so.cap.media.CameraCapture
import so.cap.media.GlFrameRenderer
import so.cap.mobile.CapApplication
import so.cap.mobile.R
import so.cap.mobile.app.CapturePreferences
import so.cap.mobile.features.record.recordingClock

class RecordingOverlay(
    service: Context,
    private val preferences: CapturePreferences,
    private val scope: CoroutineScope,
    private val clock: RecordingClock,
    private val onPauseToggle: () -> Unit,
    private val onStop: () -> Unit,
    private val onCameraGone: () -> Unit = {},
) {
    private val context: Context =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            service
                .createDisplayContext(
                    service
                        .getSystemService(DisplayManager::class.java)
                        .getDisplay(Display.DEFAULT_DISPLAY)
                )
                .createWindowContext(WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY, null)
        } else {
            service
        }
    private val display =
        service.getSystemService(DisplayManager::class.java).getDisplay(Display.DEFAULT_DISPLAY)
    private val windows = context.getSystemService(WindowManager::class.java)
    private val app = service.applicationContext as CapApplication
    private val appOps = context.getSystemService(AppOpsManager::class.java)
    private val main = Handler(Looper.getMainLooper())
    private val density = context.resources.displayMetrics.density
    private val hide = Runnable { collapse() }
    private var spot = BubbleSpot.DEFAULT
    private var bubble: Bubble? = null
    private var controls: Controls? = null
    private var expanded = true
    private var shown = false

    private val configuration =
        object : ComponentCallbacks {
            override fun onConfigurationChanged(newConfig: Configuration) = relayout()

            @Deprecated("Deprecated in Java") override fun onLowMemory() = Unit
        }

    private val revoked = AppOpsManager.OnOpChangedListener { _, _ ->
        main.post {
            if (shown && !Settings.canDrawOverlays(context)) {
                dismiss()
                onCameraGone()
            }
        }
    }

    fun show(withCamera: Boolean): Boolean {
        if (shown || !Settings.canDrawOverlays(context)) return false
        shown = true
        context.registerComponentCallbacks(configuration)
        appOps.startWatchingMode(
            AppOpsManager.OPSTR_SYSTEM_ALERT_WINDOW,
            context.packageName,
            revoked,
        )
        scope.launch {
            spot = preferences.bubble()
            if (!shown) return@launch
            val area = area()
            val camera = if (withCamera && granted()) Bubble() else null
            val placed = camera?.place(BubbleLayout.place(spot, area))
            val controls = Controls()
            controls.place(placed, area)
            if (!add(controls.root, controls.params)) {
                camera?.release()
                dismiss()
                return@launch onCameraGone()
            }
            this@RecordingOverlay.controls = controls
            bubble =
                camera?.takeIf { add(it.root, it.params) }
                    ?: run {
                        camera?.release()
                        null
                    }
            if (bubble == null) onCameraGone()
            expand()
        }
        return true
    }

    fun update() {
        controls?.update()
    }

    fun dismiss() {
        if (!shown) return
        shown = false
        main.removeCallbacks(hide)
        appOps.stopWatchingMode(revoked)
        context.unregisterComponentCallbacks(configuration)
        bubble?.let {
            remove(it.root)
            it.release()
        }
        bubble = null
        controls?.let { remove(it.root) }
        controls = null
    }

    private fun granted(): Boolean =
        context.checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED

    private fun add(view: View, params: WindowManager.LayoutParams): Boolean =
        try {
            windows.addView(view, params)
            true
        } catch (_: RuntimeException) {
            false
        }

    private fun remove(view: View) {
        try {
            windows.removeViewImmediate(view)
        } catch (_: IllegalArgumentException) {}
    }

    private fun move(view: View, params: WindowManager.LayoutParams) {
        if (!shown || !view.isAttachedToWindow) return
        windows.updateViewLayout(view, params)
    }

    private fun area(): OverlayArea {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            val metrics = windows.currentWindowMetrics
            val insets =
                metrics.windowInsets.getInsetsIgnoringVisibility(
                    WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout()
                )
            val bounds = metrics.bounds
            return OverlayArea(
                bounds.left + insets.left,
                bounds.top + insets.top,
                bounds.right - insets.right,
                bounds.bottom - insets.bottom,
                density.toDouble(),
            )
        }
        val metrics = context.resources.displayMetrics
        val cutout = display.cutout
        return BubbleLayout.legacyArea(
            metrics.widthPixels,
            metrics.heightPixels,
            cutout?.safeInsetLeft ?: 0,
            cutout?.safeInsetTop ?: 0,
            dp(LEGACY_STATUS_BAR),
            density.toDouble(),
        )
    }

    private fun relayout() {
        if (!shown) return
        val area = area()
        val placed = bubble?.let { it.place(BubbleLayout.place(spot, area)) }
        controls?.place(placed, area)
        bubble?.rotate()
    }

    private fun expand() {
        expanded = true
        controls?.expanded(true)
        relayout()
        main.removeCallbacks(hide)
        app.overlayFoldMillis?.let { main.postDelayed(hide, it) }
    }

    private fun collapse() {
        expanded = false
        controls?.expanded(false)
        relayout()
    }

    private fun touched() {
        main.removeCallbacks(hide)
        if (expanded) app.overlayFoldMillis?.let { main.postDelayed(hide, it) }
    }

    private fun dp(value: Int): Int = (value * density).roundToInt()

    private fun params(title: String, width: Int, height: Int) =
        WindowManager.LayoutParams(
                width,
                height,
                WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY,
                WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or
                    WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL or
                    WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN,
                PixelFormat.TRANSLUCENT,
            )
            .apply {
                this.title = title
                gravity = Gravity.TOP or Gravity.START
                layoutInDisplayCutoutMode =
                    WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) setFitInsetsTypes(0)
            }

    private inner class Bubble : TextureView.SurfaceTextureListener {
        val root = GestureFrame(context)
        val params =
            params(
                BUBBLE_TITLE,
                dp(BubbleSpot.DEFAULT.size.toInt()),
                dp(BubbleSpot.DEFAULT.size.toInt()),
            )
        private val renderer: GlFrameRenderer? =
            try {
                GlFrameRenderer()
            } catch (_: IllegalStateException) {
                null
            }
        private val camera = renderer?.let { frames ->
            CameraCapture(
                context,
                frames,
                onEvent = { event ->
                    if (
                        event is CameraCapture.Event.Failed ||
                            event is CameraCapture.Event.Interrupted
                    ) {
                        main.post { lose() }
                    }
                },
            )
        }
        private var preview: Surface? = null
        private var placed: OverlayPlacement? = null

        init {
            val texture = TextureView(context)
            texture.surfaceTextureListener = this
            root.addView(
                texture,
                FrameLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.MATCH_PARENT,
                ),
            )
            root.outlineProvider =
                object : ViewOutlineProvider() {
                    override fun getOutline(view: View, outline: Outline) {
                        outline.setOval(0, 0, view.width, view.height)
                    }
                }
            root.clipToOutline = true
            root.foreground =
                GradientDrawable().apply {
                    shape = GradientDrawable.OVAL
                    setStroke(dp(3), Color.WHITE)
                }
            root.setBackgroundColor(Color.BLACK)
            root.contentDescription = context.getString(R.string.overlay_bubble)
            root.setOnClickListener { expand() }
            listenForGestures()
            rotate()
            camera?.open(
                if (hasFrontCamera(context)) CameraCapture.Facing.FRONT
                else CameraCapture.Facing.BACK
            )
        }

        fun place(placement: OverlayPlacement): OverlayPlacement {
            placed = placement
            params.x = placement.x
            params.y = placement.y
            params.width = placement.size
            params.height = placement.size
            move(root, params)
            return placement
        }

        fun rotate() {
            renderer?.setDisplayRotation(display.rotation * 90)
        }

        fun release() {
            camera?.close()
            renderer?.setViewfinder(null)
            renderer?.release()
            preview?.release()
            preview = null
        }

        private fun lose() {
            if (bubble !== this) return
            remove(root)
            release()
            bubble = null
            controls?.expanded(expanded)
            relayout()
            onCameraGone()
        }

        private fun listenForGestures() {
            val slop = ViewConfiguration.get(context).scaledTouchSlop
            var startX = 0f
            var startY = 0f
            var fromX = 0
            var fromY = 0
            var dragging = false
            var scaling = false
            var startSpan = 0f
            var startSpot = spot
            root.onGesture = { event ->
                touched()
                var tapped = false
                when (event.actionMasked) {
                    MotionEvent.ACTION_DOWN -> {
                        startX = event.rawX
                        startY = event.rawY
                        fromX = params.x
                        fromY = params.y
                        dragging = false
                        scaling = false
                    }
                    MotionEvent.ACTION_POINTER_DOWN -> {
                        if (event.pointerCount == 2) {
                            scaling = true
                            dragging = false
                            startSpan = span(event)
                            startSpot = spot
                            relayout()
                        }
                    }
                    MotionEvent.ACTION_MOVE -> {
                        if (scaling && event.pointerCount >= 2) {
                            val now = span(event)
                            if (startSpan > 0f && now > 0f) {
                                spot =
                                    BubbleLayout.resize(
                                        startSpot,
                                        (now / startSpan).toDouble(),
                                        area(),
                                    )
                                relayout()
                            }
                        } else if (!scaling) {
                            val dx = event.rawX - startX
                            val dy = event.rawY - startY
                            if (dragging || abs(dx) > slop || abs(dy) > slop) {
                                dragging = true
                                params.x = fromX + dx.roundToInt()
                                params.y = fromY + dy.roundToInt()
                                move(root, params)
                                controls?.place(
                                    OverlayPlacement(params.x, params.y, params.width),
                                    area(),
                                )
                            }
                        }
                    }
                    MotionEvent.ACTION_UP -> {
                        if (dragging) {
                            spot = BubbleLayout.snap(params.x, params.y, params.width, area())
                        } else if (!scaling) {
                            tapped = true
                        }
                        if (dragging || scaling) {
                            val settled = spot
                            scope.launch { preferences.setBubble(settled) }
                            relayout()
                        }
                    }
                    MotionEvent.ACTION_CANCEL -> relayout()
                }
                tapped
            }
        }

        private fun span(event: MotionEvent): Float =
            hypot(event.getRawX(1) - event.getRawX(0), event.getRawY(1) - event.getRawY(0))

        override fun onSurfaceTextureAvailable(texture: SurfaceTexture, width: Int, height: Int) {
            val surface = Surface(texture)
            preview = surface
            renderer?.setViewfinder(surface)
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

    private inner class Controls {
        val root = FrameLayout(context)
        val params =
            params(
                CONTROLS_TITLE,
                WindowManager.LayoutParams.WRAP_CONTENT,
                WindowManager.LayoutParams.WRAP_CONTENT,
            )
        private val pill = LinearLayout(context)
        private val handle = FrameLayout(context)
        private val grip = GestureFrame(context)
        private val dot = GradientDrawable().apply { shape = GradientDrawable.OVAL }
        private val state = label(12, SECONDARY, R.font.geist_regular)
        private val timer = Chronometer(context)
        private val pauseIcon = ImageView(context)
        private val pauseLabel = label(15, INK)
        private val stopIcon = GradientDrawable().apply { cornerRadius = dp(3).toFloat() }
        private val stopLabel = label(15, INK)
        private val pause = button(pauseIcon, pauseLabel, onPauseToggle)
        private val stop = button(View(context).apply { background = stopIcon }, stopLabel, onStop)
        private var dragged: Pair<Int, Int>? = null

        init {
            pill.orientation = LinearLayout.HORIZONTAL
            pill.gravity = Gravity.CENTER_VERTICAL
            pill.background = rounded(PILL_COLOUR, 22).apply { setStroke(1, BORDER) }
            pill.setPadding(dp(2), dp(10), dp(6), dp(10))
            val info = LinearLayout(context).apply { gravity = Gravity.CENTER_VERTICAL }
            val dots =
                ImageView(context).apply {
                    setImageResource(R.drawable.ic_overlay_grip)
                    scaleType = ImageView.ScaleType.CENTER
                }
            info.addView(dots, LinearLayout.LayoutParams(dp(42), dp(18)))
            info.addView(
                View(context).apply { background = dot },
                LinearLayout.LayoutParams(dp(9), dp(9)).apply { marginEnd = dp(8) },
            )
            timer.typeface = context.resources.getFont(R.font.instrument_sans_medium)
            timer.setTextColor(INK)
            timer.setTextSize(TypedValue.COMPLEX_UNIT_SP, 20f)
            timer.includeFontPadding = false
            timer.fontFeatureSettings = "tnum"
            timer.letterSpacing = -0.03f
            timer.setOnChronometerTickListener { showTime() }
            info.addView(
                LinearLayout(context).apply {
                    orientation = LinearLayout.VERTICAL
                    addView(timer)
                    addView(state)
                }
            )
            grip.addView(
                info,
                FrameLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                    Gravity.CENTER_VERTICAL,
                ),
            )
            grip.contentDescription = context.getString(R.string.overlay_move)
            grip.minimumHeight = dp(48)
            enableDrag()
            stopLabel.setText(R.string.overlay_stop_label)
            stop.contentDescription = context.getString(R.string.overlay_stop)
            pill.addView(grip)
            pill.addView(pause)
            pill.addView(stop)
            val bar =
                View(context).apply {
                    background =
                        GradientDrawable().apply {
                            cornerRadius = dp(3).toFloat()
                            setColor(HANDLE_COLOUR)
                        }
                }
            handle.addView(
                bar,
                FrameLayout.LayoutParams(
                    dp(HANDLE_BAR_WIDTH),
                    dp(HANDLE_BAR_HEIGHT),
                    Gravity.CENTER,
                ),
            )
            handle.contentDescription = context.getString(R.string.overlay_show_controls)
            handle.setOnClickListener { expand() }
            root.addView(
                pill,
                FrameLayout.LayoutParams(dp(PILL_WIDTH), ViewGroup.LayoutParams.WRAP_CONTENT),
            )
            root.addView(handle, FrameLayout.LayoutParams(dp(HANDLE_WIDTH), dp(HANDLE_HEIGHT)))
            handle.visibility = View.GONE
            update()
        }

        private fun showTime() {
            timer.text = recordingClock(clock.elapsed(System.currentTimeMillis()) / 1_000)
        }

        fun update() {
            val paused = clock.isPaused
            dot.setColor(if (paused) SECONDARY else MARKER)
            state.setText(if (paused) R.string.widget_paused else R.string.widget_recording)
            pauseIcon.setImageResource(
                if (paused) R.drawable.ic_cap_play else R.drawable.ic_cap_pause
            )
            val text = if (paused) Color.WHITE else INK
            pauseIcon.imageTintList = ColorStateList.valueOf(text)
            pauseLabel.setTextColor(text)
            pauseLabel.setText(
                if (paused) R.string.overlay_resume_label else R.string.overlay_pause_label
            )
            pause.background = feedback(if (paused) COBALT else PAUSE_COLOUR)
            pause.contentDescription =
                context.getString(if (paused) R.string.overlay_resume else R.string.overlay_pause)
            stopIcon.setColor(if (paused) SECONDARY else STOP_COLOUR)
            timer.base = SystemClock.elapsedRealtime() - clock.elapsed(System.currentTimeMillis())
            if (paused) timer.stop() else timer.start()
            showTime()
        }

        fun expanded(open: Boolean) {
            pill.visibility = if (open) View.VISIBLE else View.GONE
            handle.visibility = if (!open && bubble == null) View.VISIBLE else View.GONE
            root.visibility = if (open || bubble == null) View.VISIBLE else View.GONE
        }

        fun place(bubble: OverlayPlacement?, area: OverlayArea) {
            if (expanded) fit(area)
            root.measure(View.MeasureSpec.UNSPECIFIED, View.MeasureSpec.UNSPECIFIED)
            val (x, y) =
                if (expanded)
                    BubbleLayout.toolbar(
                        bubble,
                        dragged,
                        root.measuredWidth,
                        root.measuredHeight,
                        area,
                    )
                else
                    BubbleLayout.controls(
                        bubble,
                        spot,
                        root.measuredWidth,
                        root.measuredHeight,
                        area,
                    )
            params.x = x
            params.y = y
            move(root, params)
        }

        private fun fit(area: OverlayArea) {
            val width = minOf(dp(PILL_WIDTH), area.width - dp(24)).coerceAtLeast(1)
            val compact = width < dp(324) || context.resources.configuration.fontScale > 1.15f
            val actionWidth = if (compact) dp(52) else dp(104)
            if (pill.layoutParams.width == width && pause.layoutParams.width == actionWidth) return
            pill.layoutParams = pill.layoutParams.apply { this.width = width }
            val stopWidth = if (compact) dp(52) else width - dp(241)
            pauseLabel.visibility = if (compact) View.GONE else View.VISIBLE
            stopLabel.visibility = pauseLabel.visibility
            val infoWidth = width - actionWidth - stopWidth - pill.paddingLeft - pill.paddingRight
            grip.layoutParams =
                LinearLayout.LayoutParams(
                    infoWidth.coerceAtLeast(1),
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                )
            pause.layoutParams = LinearLayout.LayoutParams(actionWidth, dp(48))
            stop.layoutParams = LinearLayout.LayoutParams(stopWidth, dp(48))
        }

        private fun enableDrag() {
            var dx = 0f
            var dy = 0f
            var moved = false
            grip.onGesture = { event ->
                when (event.actionMasked) {
                    MotionEvent.ACTION_DOWN -> {
                        main.removeCallbacks(hide)
                        moved = false
                        dx = event.rawX - params.x
                        dy = event.rawY - params.y
                    }
                    MotionEvent.ACTION_MOVE -> {
                        val x = params.x
                        val y = params.y
                        dragged = (event.rawX - dx).roundToInt() to (event.rawY - dy).roundToInt()
                        relayout()
                        moved = moved || params.x != x || params.y != y
                    }
                    MotionEvent.ACTION_UP,
                    MotionEvent.ACTION_CANCEL -> {
                        touched()
                        if (moved && Build.VERSION.SDK_INT == Build.VERSION_CODES.Q) {
                            main.post { refreshAccessibilityWindow() }
                        }
                    }
                }
                false
            }
        }

        private fun refreshAccessibilityWindow() {
            if (controls !== this || !root.isAttachedToWindow) return
            if (!context.getSystemService(AccessibilityManager::class.java).isEnabled) return
            remove(root)
            if (!add(root, params)) {
                dismiss()
                onCameraGone()
            }
        }

        private fun rounded(color: Int, radius: Int) =
            GradientDrawable().apply {
                cornerRadius = dp(radius).toFloat()
                setColor(color)
            }

        private fun feedback(color: Int) =
            RippleDrawable(
                ColorStateList.valueOf(0x240A0C10),
                rounded(color, 12),
                rounded(Color.WHITE, 12),
            )

        private fun label(size: Int, color: Int, font: Int = R.font.geist_medium) =
            TextView(context).apply {
                typeface = resources.getFont(font)
                setTextSize(TypedValue.COMPLEX_UNIT_SP, size.toFloat())
                setTextColor(color)
                includeFontPadding = false
                letterSpacing = -0.02f
            }

        private fun button(icon: View, label: TextView, action: () -> Unit): LinearLayout =
            LinearLayout(context).apply {
                gravity = Gravity.CENTER
                background = feedback(Color.TRANSPARENT)
                val side = dp(if (icon is ImageView) 22 else 14)
                addView(icon, LinearLayout.LayoutParams(side, side))
                addView(
                    label,
                    LinearLayout.LayoutParams(
                            ViewGroup.LayoutParams.WRAP_CONTENT,
                            ViewGroup.LayoutParams.WRAP_CONTENT,
                        )
                        .apply {
                            marginStart = dp(if (icon is ImageView) 3 else 7)
                        },
                )
                setOnClickListener {
                    touched()
                    action()
                }
            }
    }

    companion object {
        private const val BUBBLE_TITLE = "Cap camera bubble"
        private const val CONTROLS_TITLE = "Cap recording controls"
        private const val LEGACY_STATUS_BAR = 24
        private const val PILL_WIDTH = 340
        private const val HANDLE_WIDTH = 24
        private const val HANDLE_HEIGHT = 56
        private const val HANDLE_BAR_WIDTH = 6
        private const val HANDLE_BAR_HEIGHT = 40
        private const val PILL_COLOUR = 0xFFF6F6F9.toInt()
        private const val INK = 0xFF0A0C10.toInt()
        private const val SECONDARY = 0xFF5B6472.toInt()
        private const val MARKER = 0xFFFF345C.toInt()
        private const val PAUSE_COLOUR = 0xFFE7EDF8.toInt()
        private const val COBALT = 0xFF326CE2.toInt()
        private const val BORDER = 0x300A0C10
        private const val HANDLE_COLOUR = 0xB3FFFFFF.toInt()
        private const val STOP_COLOUR = 0xFFC51D43.toInt()
    }
}

fun hasFrontCamera(context: Context): Boolean {
    val manager = context.getSystemService(CameraManager::class.java)
    return try {
        manager.cameraIdList.any {
            manager.getCameraCharacteristics(it).get(CameraCharacteristics.LENS_FACING) ==
                CameraCharacteristics.LENS_FACING_FRONT
        }
    } catch (_: CameraAccessException) {
        false
    }
}

private class GestureFrame(context: Context) : FrameLayout(context) {
    var onGesture: (MotionEvent) -> Boolean = { false }

    override fun onTouchEvent(event: MotionEvent): Boolean {
        if (onGesture(event)) performClick()
        return true
    }

    override fun performClick(): Boolean = super.performClick()
}
