package so.cap.mobile.services

import android.Manifest
import android.app.AppOpsManager
import android.content.ComponentCallbacks
import android.content.Context
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.graphics.PointF
import android.hardware.camera2.CameraAccessException
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraManager
import android.hardware.display.DisplayManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.provider.Settings
import android.view.Display
import android.view.WindowInsets
import android.view.WindowManager
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch
import so.cap.kit.BubbleLayout
import so.cap.kit.BubbleSpot
import so.cap.kit.DockSpot
import so.cap.kit.InkChoice
import so.cap.kit.OverlayArea
import so.cap.kit.TalkingWhileMuted
import so.cap.mobile.CapApplication
import so.cap.mobile.R
import so.cap.mobile.app.CapturePreferences
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.services.overlay.CameraBubble
import so.cap.mobile.services.overlay.InkCanvas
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
    private val style = OverlayStyle(context)
    private val talking = TalkingWhileMuted()
    private val ink: InkCanvas = InkCanvas(context, windows, style, ::inking, ::inkChanged)
    private val bubble: CameraBubble = CameraBubble(context, windows, style, BubbleActions())
    private val target = PutAwayTarget(context, windows, style)
    private val controls: RecordingControls =
        RecordingControls(context, windows, style, live, ControlActions()) {
            app.overlayFoldMillis
        }
    private var shown = false
    private var keyboard = 0
    private var keyboardSeenAt = 0L

    private val configuration =
        object : ComponentCallbacks {
            override fun onConfigurationChanged(newConfig: Configuration) {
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
            val bubbleSpot = preferences.bubble()
            val round = preferences.bubbleRound()
            val dock = preferences.dock()
            val choice = preferences.ink()
            if (!shown) return@launch
            ink.choose(choice)
            val area = area()
            // The order is the stacking order: ink under the camera, the camera under the controls.
            val added = ink.add() && bubble.add(bubbleSpot, round, area) && target.add(area)
            val filming = added && withCamera && granted() && bubble.start()
            describe()
            if (!added || !controls.show(dock, area, bubble.bounds)) {
                dismiss()
                onCamera?.invoke(false)
                return@launch
            }
            if (withCamera && !filming) onCamera?.invoke(false)
        }
        return true
    }

    fun update() {
        if (shown) describe()
    }

    fun dismiss() {
        if (!shown) return
        shown = false
        appOps.stopWatchingMode(revoked)
        context.unregisterComponentCallbacks(configuration)
        controls.remove()
        target.remove()
        bubble.remove()
        ink.remove()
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

    private fun inkChanged() {
        controls.ink(ink.drawing, ink.choice, ink.canUndo)
    }

    private fun granted(): Boolean =
        context.checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED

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
                style.density.toDouble(),
                keyboardTop = bounds.bottom - maxOf(insets.bottom, keyboard),
            )
        }
        val metrics = context.resources.displayMetrics
        val cutout = display.cutout
        return BubbleLayout.legacyArea(
            metrics.widthPixels,
            metrics.heightPixels,
            cutout?.safeInsetLeft ?: 0,
            cutout?.safeInsetTop ?: 0,
            style.dp(LEGACY_STATUS_BAR),
            style.density.toDouble(),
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
        bubble.relayout(area)
        target.relayout(area)
        controls.relayout(area, bubble.bounds)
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

    private inner class ControlActions : RecordingControls.Actions {
        override fun togglePause() = onPauseToggle()

        override fun stop() = onStop()

        override fun draw(on: Boolean) {
            if (on) ink.start() else ink.stop()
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

        override fun beat() {
            watchKeyboard()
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

        override fun lifted() {
            if (!ink.drawing) target.offer(R.string.overlay_hide_target)
        }

        override fun pull(x: Float, y: Float): PointF? =
            if (ink.drawing) null else target.pull(x, y)

        override fun landed(spot: DockSpot) {
            target.dismiss()
            scope.launch { preferences.setDock(spot) }
        }

        override fun putAway() = target.say(R.string.overlay_hidden) { controls.bringBack() }
    }

    private inner class BubbleActions : CameraBubble.Actions {
        override fun moved() = controls.relayout(area(), bubble.bounds)

        override fun settled(spot: BubbleSpot, round: Boolean) {
            target.dismiss()
            scope.launch { preferences.setBubble(spot, round) }
        }

        override fun lifted() = target.offer(R.string.overlay_hide_camera_target)

        override fun pull(x: Float, y: Float): PointF? = target.pull(x, y)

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
        const val KEYBOARD_LOOK_MILLIS = 300L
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
