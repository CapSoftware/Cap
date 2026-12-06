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
import android.widget.Chronometer
import android.widget.FrameLayout
import android.widget.ImageButton
import android.widget.LinearLayout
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
        private val pause = ImageButton(context)
        private val timer = Chronometer(context)
        private val stop = ImageButton(context)

        init {
            pill.orientation = LinearLayout.HORIZONTAL
            pill.gravity = Gravity.CENTER_VERTICAL
            pill.background =
                GradientDrawable().apply {
                    cornerRadius = dp(PILL_HEIGHT).toFloat()
                    setColor(PILL_COLOUR)
                }
            pill.setPadding(dp(4), 0, dp(4), 0)
            button(pause) { onPauseToggle() }
            timer.setTextColor(Color.WHITE)
            timer.setTextSize(TypedValue.COMPLEX_UNIT_SP, 15f)
            timer.fontFeatureSettings = "tnum"
            timer.setPadding(dp(4), 0, dp(8), 0)
            button(stop) { onStop() }
            stop.setImageResource(R.drawable.ic_stop)
            stop.imageTintList = ColorStateList.valueOf(STOP_COLOUR)
            stop.contentDescription = context.getString(R.string.overlay_stop)
            pill.addView(pause, LinearLayout.LayoutParams(dp(PILL_HEIGHT), dp(PILL_HEIGHT)))
            pill.addView(timer)
            pill.addView(stop, LinearLayout.LayoutParams(dp(PILL_HEIGHT), dp(PILL_HEIGHT)))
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
            root.addView(pill)
            root.addView(handle, FrameLayout.LayoutParams(dp(HANDLE_WIDTH), dp(HANDLE_HEIGHT)))
            update()
        }

        fun update() {
            val paused = clock.isPaused
            pause.setImageResource(if (paused) R.drawable.ic_play_arrow else R.drawable.ic_pause)
            pause.contentDescription =
                context.getString(if (paused) R.string.overlay_resume else R.string.overlay_pause)
            timer.base = SystemClock.elapsedRealtime() - clock.elapsed(System.currentTimeMillis())
            if (paused) timer.stop() else timer.start()
        }

        fun expanded(open: Boolean) {
            pill.visibility = if (open) View.VISIBLE else View.GONE
            handle.visibility = if (!open && bubble == null) View.VISIBLE else View.GONE
            root.visibility = if (open || bubble == null) View.VISIBLE else View.GONE
        }

        fun place(bubble: OverlayPlacement?, area: OverlayArea) {
            root.measure(View.MeasureSpec.UNSPECIFIED, View.MeasureSpec.UNSPECIFIED)
            val (x, y) =
                BubbleLayout.controls(bubble, spot, root.measuredWidth, root.measuredHeight, area)
            params.x = x
            params.y = y
            move(root, params)
        }

        private fun button(view: ImageButton, action: () -> Unit) {
            view.background = null
            view.imageTintList = ColorStateList.valueOf(Color.WHITE)
            view.setOnClickListener {
                touched()
                action()
            }
        }
    }

    companion object {
        private const val BUBBLE_TITLE = "Cap camera bubble"
        private const val CONTROLS_TITLE = "Cap recording controls"
        private const val LEGACY_STATUS_BAR = 24
        private const val PILL_HEIGHT = 48
        private const val HANDLE_WIDTH = 24
        private const val HANDLE_HEIGHT = 56
        private const val HANDLE_BAR_WIDTH = 6
        private const val HANDLE_BAR_HEIGHT = 40
        private const val PILL_COLOUR = 0xE6161618.toInt()
        private const val HANDLE_COLOUR = 0xB3FFFFFF.toInt()
        private const val STOP_COLOUR = 0xFFFF453A.toInt()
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
