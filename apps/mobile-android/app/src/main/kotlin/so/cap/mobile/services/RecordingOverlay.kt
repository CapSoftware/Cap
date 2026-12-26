package so.cap.mobile.services

import android.Manifest
import android.app.AppOpsManager
import android.content.ComponentCallbacks
import android.content.Context
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.graphics.PointF
import android.hardware.display.DisplayManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.provider.Settings
import android.util.Size
import android.view.Display
import android.view.WindowInsets
import android.view.WindowManager
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.merge
import kotlinx.coroutines.launch
import so.cap.kit.BubbleLayout
import so.cap.kit.BubbleSpot
import so.cap.kit.DockSpot
import so.cap.kit.InkChoice
import so.cap.kit.OverlayArea
import so.cap.kit.OverlayBounds
import so.cap.kit.TalkingWhileMuted
import so.cap.mobile.CapApplication
import so.cap.mobile.R
import so.cap.mobile.app.CapturePreferences
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.services.overlay.CameraBubble
import so.cap.mobile.services.overlay.InkCanvas
import so.cap.mobile.services.overlay.OverlayFloor
import so.cap.mobile.services.overlay.OverlayStyle
import so.cap.mobile.services.overlay.PutAwayTarget
import so.cap.mobile.services.overlay.RecordingControls

class RecordingOverlay(
    service: Context,
    private val preferences: CapturePreferences,
    private val scope: CoroutineScope,
    private val live: LiveRecording,
    private val mutedLevel: () -> Float,
    private val onPauseToggle: () -> Unit,
    private val onStop: () -> Unit,
    private val onMicrophoneToggle: () -> Unit,
    private val onCamera: ((on: Boolean) -> Boolean)? = null,
    private val onShown: (controls: OverlayBounds?, display: Size, open: Boolean) -> Unit =
        { _, _, _ ->
        },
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
    private val talking = TalkingWhileMuted()
    private var dots = context.resources.configuration.densityDpi
    private var pieces = Pieces()
    private val ink
        get() = pieces.ink

    private val bubble
        get() = pieces.bubble

    private val target
        get() = pieces.target

    private val controls
        get() = pieces.controls

    private var shown = false
    private var begun = false
    private var covers: OverlayBounds? = null
    private var open = false
    private var lifting: Job? = null
    private var standing: Job? = null
    private var keyboard = 0
    private var keyboardSeenAt = 0L

    private val configuration =
        object : ComponentCallbacks {
            override fun onConfigurationChanged(newConfig: Configuration) {
                if (newConfig.densityDpi != dots) {
                    dots = newConfig.densityDpi
                    rebuild()
                    return
                }
                controls.restyle()
                relayout()
                bubble.rotate()
            }

            @Deprecated("Deprecated in Java") override fun onLowMemory() = Unit
        }

    private val revoked = AppOpsManager.OnOpChangedListener { _, _ ->
        main.post {
            if (shown && !Settings.canDrawOverlays(context)) {
                val filming = bubble.open
                dismiss()
                if (filming) onCamera?.invoke(false)
            }
        }
    }

    /** Stands from the countdown on, if there is one. The camera waits for [begin]. */
    fun show(): Boolean {
        if (shown || !Settings.canDrawOverlays(context)) return false
        shown = true
        lifting = scope.launch {
            merge(OverlayFloor.top, OverlayFloor.room).collect {
                standBack()
                relayout()
            }
        }
        context.registerComponentCallbacks(configuration)
        appOps.startWatchingMode(
            AppOpsManager.OPSTR_SYSTEM_ALERT_WINDOW,
            context.packageName,
            revoked,
        )
        stand(withCamera = false)
        return true
    }

    /**
     * Counts over Cap's own page too, and returns once the countdown and its Cancel are on the
     * screen, so Cap can leave and something is always counting. False if they can't stand there.
     */
    suspend fun takeOver(): Boolean {
        do {
            standing?.join()
            val asked = pieces
            if (shown) asked.controls.takeOver()
        } while (shown && asked !== pieces)
        return shown
    }

    /** Takes the countdown down, and returns once no picture of the screen can still show it. */
    suspend fun clear() {
        do {
            standing?.join()
            val asked = pieces
            if (shown) asked.controls.clear()
        } while (shown && asked !== pieces)
    }

    /** The recording has started. */
    fun begin(withCamera: Boolean) {
        scope.launch {
            standing?.join()
            if (!shown) return@launch
            begun = true
            tell()
            if (withCamera) film(true)
            update()
        }
    }

    private fun stand(withCamera: Boolean) {
        val pieces = pieces
        standing = scope.launch {
            val bubbleSpot = preferences.bubble()
            val round = preferences.bubbleRound()
            val dock = preferences.dock()
            val choice = preferences.ink()
            if (!shown || pieces !== this@RecordingOverlay.pieces) return@launch
            ink.choose(choice)
            // The order is the stacking order: ink under the camera, the camera under the controls.
            val added = ink.add() && bubble.add(bubbleSpot, round) && target.add()
            standBack()
            if (!added || !controls.show(dock, area())) {
                dismiss()
                onCamera?.invoke(false)
                return@launch
            }
            relayout()
            val filming = withCamera && granted() && bubble.start()
            describe()
            if (withCamera && !filming) onCamera?.invoke(false)
        }
    }

    // Unfolding a phone can change how big a dp is, and everything here is sized once.
    private fun rebuild() {
        if (!shown) return
        val filming = bubble.open
        pieces.remove()
        pieces = Pieces()
        stand(filming)
    }

    private fun tell() = onShown(covers, whole(), open)

    fun update() {
        if (shown) describe()
    }

    fun dismiss() {
        if (!shown) return
        shown = false
        lifting?.cancel()
        standing?.cancel()
        appOps.stopWatchingMode(revoked)
        context.unregisterComponentCallbacks(configuration)
        pieces.remove()
    }

    private fun describe() {
        val canFilm = onCamera != null && granted()
        controls.recording(microphone(), if (canFilm) bubble.open else null)
        controls.ink(ink.drawing, ink.choice, ink.canUndo)
    }

    private fun microphone(): Boolean? =
        when (live.microphone) {
            MicrophoneStatus.ON,
            MicrophoneStatus.TAKEN_BY_ANOTHER_APP -> true
            MicrophoneStatus.MUTED -> false
            MicrophoneStatus.OFF,
            MicrophoneStatus.UNAVAILABLE -> null
        }

    private fun inking(inking: Boolean) {
        controls.inking(inking)
    }

    private fun doneDrawing() {
        ink.stop()
        inkChanged()
    }

    private fun inkChanged() {
        controls.ink(ink.drawing, ink.choice, ink.canUndo)
    }

    private fun granted(): Boolean =
        context.checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED

    private fun whole(): Size {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            return windows.maximumWindowMetrics.bounds.run { Size(width(), height()) }
        }
        val mode = display.mode
        return if (ScreenInsetsProbe.isTurned(display.rotation))
            Size(mode.physicalHeight, mode.physicalWidth)
        else Size(mode.physicalWidth, mode.physicalHeight)
    }

    private fun area(): OverlayArea {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            val metrics = windows.currentWindowMetrics
            val insets =
                metrics.windowInsets.getInsetsIgnoringVisibility(
                    WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout()
                )
            val bounds = metrics.bounds
            val clear = bounds.bottom - maxOf(insets.bottom, keyboard)
            return OverlayArea(
                bounds.left + insets.left,
                bounds.top + insets.top,
                bounds.right - insets.right,
                bounds.bottom - insets.bottom,
                pieces.style.density.toDouble(),
                floor = minOf(clear, OverlayFloor.top.value ?: clear),
            )
        }
        val metrics = context.resources.displayMetrics
        val cutout = display.cutout
        return BubbleLayout.legacyArea(
            metrics.widthPixels,
            metrics.heightPixels,
            cutout?.safeInsetLeft ?: 0,
            cutout?.safeInsetTop ?: 0,
            pieces.style.dp(LEGACY_STATUS_BAR),
            pieces.style.density.toDouble(),
        )
    }

    // Our windows float above the keyboard and Android doesn't tell them when it opens, so this
    // looks now and then and moves everything off the keys.
    private fun watchKeyboard() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return
        val now = SystemClock.uptimeMillis()
        if (now - keyboardSeenAt < KEYBOARD_LOOK_MILLIS) return
        keyboardSeenAt = now
        val height =
            windows.currentWindowMetrics.windowInsets.getInsets(WindowInsets.Type.ime()).bottom
        if (height == keyboard) return
        keyboard = height
        relayout()
    }

    private fun relayout() {
        if (!shown) return
        val area = area()
        controls.relayout(area)
        makeWay(area)
    }

    // The controls keep their place, the camera gives way to them, and a message fits in what is
    // left. Whatever is under the finger is on its way elsewhere and takes no room yet.
    private fun makeWay(area: OverlayArea) {
        val claim = controls.claim
        bubble.relayout(area, claim, OverlayFloor.room.value)
        target.relayout(
            area,
            listOfNotNull(
                claim.takeUnless { controls.held },
                bubble.bounds.takeUnless { bubble.held },
            ),
        )
    }

    // Cap's own recording screen has all of these controls, and nothing to draw on.
    private fun standBack() {
        controls.away = OverlayFloor.room.value != null
        if (controls.away && ink.drawing) doneDrawing()
    }

    private fun film(on: Boolean) {
        val change = onCamera ?: return
        if (on) {
            if (!change(true)) return
            if (!bubble.start()) change(false)
        } else {
            bubble.stop()
            change(false)
        }
        describe()
        relayout()
    }

    private inner class Pieces {
        val style = OverlayStyle(context)
        val ink = InkCanvas(context, windows, style, ::inking, ::inkChanged, ::doneDrawing)
        val bubble = CameraBubble(context, windows, style, BubbleActions())
        val target = PutAwayTarget(context, windows, style)
        val controls =
            RecordingControls(context, windows, style, live, ControlActions()) {
                app.overlayFoldMillis
            }

        fun remove() {
            controls.remove()
            target.remove()
            bubble.remove()
            ink.remove()
        }
    }

    private inner class ControlActions : RecordingControls.Actions {
        override fun togglePause() = onPauseToggle()

        override fun stop() = onStop()

        override fun draw(on: Boolean) {
            if (!on) return doneDrawing()
            ink.start()
            inkChanged()
        }

        override fun toggleCamera() = film(!bubble.open)

        override fun toggleMicrophone() = onMicrophoneToggle()

        override fun choose(choice: InkChoice) {
            ink.choose(choice)
            inkChanged()
            scope.launch { preferences.setInk(choice) }
        }

        override fun undoInk() = ink.undo()

        override fun clearInk() = ink.clear()

        override fun shown(controls: OverlayBounds?, open: Boolean) {
            covers = controls
            this@RecordingOverlay.open = open
            if (begun) tell()
        }

        override fun beat() {
            watchKeyboard()
            // It speaks up once, so it only listens while there is room to say it.
            if (!controls.canSpeak) return
            val muted =
                live.microphone == MicrophoneStatus.MUTED && live.stage == RecordingStage.RECORDING
            if (!talking.heard(mutedLevel(), muted, SystemClock.uptimeMillis())) return
            controls.say(
                context.getString(R.string.overlay_muted_notice),
                context.getString(R.string.overlay_muted_action),
                CapIcons.Mic,
            ) {
                if (live.microphone == MicrophoneStatus.MUTED) onMicrophoneToggle()
            }
        }

        override fun reshaped() = makeWay(area())

        override fun lifted() {
            if (ink.drawing) return
            makeWay(area())
            target.offer(R.string.overlay_hide_target)
        }

        override fun pull(x: Float, y: Float, reach: Float): PointF? =
            if (ink.drawing) null else target.pull(x, y, reach)

        override fun landed(spot: DockSpot) {
            target.dismiss()
            makeWay(area())
            scope.launch { preferences.setDock(spot) }
        }

        override fun putAway() {
            makeWay(area())
            target.say(R.string.overlay_hidden) { controls.bringBack() }
        }
    }

    private inner class BubbleActions : CameraBubble.Actions {
        override fun settled(spot: BubbleSpot, round: Boolean) {
            target.dismiss()
            scope.launch { preferences.setBubble(spot, round) }
        }

        override fun lifted() {
            makeWay(area())
            target.offer(R.string.overlay_hide_camera_target)
        }

        override fun pull(x: Float, y: Float, reach: Float): PointF? = target.pull(x, y, reach)

        override fun putAway() {
            film(false)
            target.say(R.string.overlay_camera_hidden) { film(true) }
        }

        override fun lost() {
            onCamera?.invoke(false)
            describe()
            relayout()
        }
    }

    private companion object {
        const val LEGACY_STATUS_BAR = 24
        const val KEYBOARD_LOOK_MILLIS = 100L
    }
}
