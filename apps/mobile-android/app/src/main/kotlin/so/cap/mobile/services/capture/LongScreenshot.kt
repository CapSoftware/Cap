package so.cap.mobile.services.capture

import android.content.Context
import android.graphics.Color as Argb
import android.graphics.Point
import android.graphics.Rect
import android.hardware.display.DisplayManager
import android.media.projection.MediaProjection
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.util.Size
import android.view.Display
import android.view.Gravity
import android.view.View
import android.view.WindowInsets
import android.view.WindowManager
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.platform.AndroidUiDispatcher
import androidx.compose.ui.util.lerp
import java.io.File
import kotlin.math.ceil
import kotlin.math.roundToInt
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import so.cap.mobile.app.Appearance
import so.cap.mobile.designsystem.CapHaptics
import so.cap.mobile.designsystem.CapTheme

/**
 * One tall screenshot of a page, made while the person scrolls it. A small control over the app
 * shows the page so far; where Cap can't draw one, [onUnseen] is called and the person ends it from
 * the notification instead.
 */
internal class LongScreenshot(
    private val context: Context,
    private val projection: MediaProjection,
    private val folder: File,
    private val statusBar: Int,
    private val appearance: Flow<Appearance>,
    private val onStart: () -> Unit,
    private val onUnseen: () -> Unit,
    private val onEnd: (End) -> Unit,
) {
    sealed interface End {
        /** Cap [mayOpen] by itself unless this was ended from outside Cap. */
        data class Page(val page: RecordedPage, val mayOpen: Boolean) : End

        data object Cancelled : End

        data object Failed : End

        data object NoRoom : End
    }

    private val scope = CoroutineScope(SupervisorJob() + AndroidUiDispatcher.Main)
    private var screen = measure()
    private val density = context.resources.displayMetrics.density
    private val state = ScrollControlState(strip())
    private var surface = Argb.WHITE
    private var action = Argb.WHITE
    private val control =
        overlayContext(context)?.let { overlay ->
            ComposeOverlay(overlay, TITLE) {
                    val chosen by appearance.collectAsState(Appearance.System)
                    val dark =
                        when (chosen) {
                            Appearance.System -> isSystemInDarkTheme()
                            Appearance.Light -> false
                            Appearance.Dark -> true
                        }
                    CapTheme(dark) {
                        val card = controlColour().toArgb()
                        val button = CapTheme.colors.action.toArgb()
                        SideEffect {
                            surface = card
                            action = button
                        }
                        ScrollControl(state, { end(mayOpen = true) }, ::cancel)
                    }
                }
                .apply {
                    params.gravity = Gravity.BOTTOM or Gravity.CENTER_HORIZONTAL
                    fit(params)
                }
        }
    private val haptics = control?.let { CapHaptics(it.root) }
    private var recorder: PageRecorder? = null
    private var length = 0f
    private var moved = false
    private var warned: Job? = null
    private var ending = false

    /** Counts down to [at], in clock time, and then starts watching. */
    fun start(at: Long) {
        val shown = control?.open() == true
        scope.launch {
            while (true) {
                val left = at - System.currentTimeMillis()
                if (left <= 0) break
                val seconds = ceil(left / 1000.0).toInt()
                state.says = ScrollSays.StartsIn(seconds)
                delay(left - (seconds - 1) * 1000L)
            }
            state.says = ScrollSays.Scroll
            refit()
            if (shown) drawn()
            haptics?.detent()
            onStart()
            watch(shown)
        }
    }

    /** The phone may be turned, or folded, right up to when the page starts. */
    fun refit() {
        if (recorder != null) return
        val now = measure()
        if (now == screen) return
        screen = now
        state.strip = strip()
        control?.run {
            fit(params)
            update()
        }
    }

    private fun fit(params: WindowManager.LayoutParams) {
        val widest = (WIDEST * density).roundToInt()
        params.width = minOf(screen.size.width - screen.sides, widest)
        params.y = screen.size.height - screen.area.bottom
    }

    private fun strip(): PageStrip {
        val rows = (STRIP_HEIGHT.value * density).roundToInt()
        return PageStrip(maxOf(1, rows * screen.size.width / screen.area.height()), rows)
    }

    private suspend fun watch(shown: Boolean) {
        val place = if (shown) place() else null
        val area = Rect(screen.area)
        if (shown && Build.VERSION.SDK_INT < Build.VERSION_CODES.R) {
            val at = IntArray(2)
            control?.root?.getLocationOnScreen(at)
            area.bottom = at[1] + (control?.root?.height ?: 0)
        }
        val started =
            try {
                PageRecorder(
                        projection,
                        screen.size,
                        context.resources.configuration.densityDpi,
                        area,
                        state.strip.run { width to tileRows },
                        folder,
                        Handler(Looper.getMainLooper()),
                        ::heard,
                    )
                    .also { recorder = it }
                    .start(place)
            } catch (_: SecurityException) {
                return conclude(End.Failed)
            }
        if (!started) onUnseen()
    }

    private fun heard(step: PageStep) {
        if (ending) return
        when (step) {
            is PageStep.Placed -> {
                if (step.restarted) state.strip.clear()
                step.added.forEach(state.strip::put)
                val more = ceil(step.screens) > ceil(length) && step.moved
                length = step.screens
                moved = step.moved
                if (more) haptics?.detent()
                if (warned == null) say()
            }
            is PageStep.Lost -> {
                if (!moved) return
                val says = if (step.still) ScrollSays.GoBack else ScrollSays.Slower
                if (state.says != says && state.says != ScrollSays.GoBack) haptics?.reject()
                state.says = says
                // Long enough to be read, even if the next screen is fine again.
                warned?.cancel()
                warned = scope.launch {
                    delay(WARNING_MILLIS)
                    warned = null
                    if (!step.still) say()
                }
            }
            PageStep.Full -> end(mayOpen = true)
            PageStep.Failed -> conclude(End.NoRoom)
        }
    }

    private fun say() {
        state.says =
            if (moved) ScrollSays.Screens(ceil(length - 0.05f).toInt().coerceAtLeast(1))
            else ScrollSays.Scroll
    }

    /**
     * Ends it with the page as it is. [atLast] is whether what is on screen now, with the control
     * out of the way, is still the page.
     */
    fun end(mayOpen: Boolean, atLast: Boolean = mayOpen) {
        val recording = recorder ?: return cancel()
        if (ending) return
        ending = true
        scope.launch {
            if (atLast) {
                control?.root?.visibility = View.INVISIBLE
                recording.finish()
            }
            recorder = null
            val page = recording.stop()
            warned?.cancel()
            state.says = ScrollSays.Joining
            control?.root?.visibility = View.VISIBLE
            onEnd(if (page == null) End.Failed else End.Page(page, mayOpen && control != null))
        }
    }

    fun cancel() = conclude(End.Cancelled)

    private fun conclude(end: End) {
        if (ending) return
        ending = true
        val recording = recorder
        recorder = null
        scope.launch {
            recording?.stop()?.close()
            onEnd(end)
        }
    }

    fun close() {
        control?.close()
        val recording = recorder
        recorder = null
        if (recording == null) return scope.cancel()
        ending = true
        scope.launch {
            recording.stop()?.close()
            scope.cancel()
        }
    }

    private suspend fun drawn() {
        val done = CompletableDeferred<Unit>()
        control?.root?.afterDrawn { done.complete(Unit) }
        withTimeoutOrNull(DRAWN_MILLIS) { done.await() }
    }

    private fun place(): ControlPlace? {
        val root = control?.root ?: return null
        val at = IntArray(2)
        root.getLocationOnScreen(at)
        val inset = ((CONTROL_MARGIN.value + 6) * density).roundToInt()
        val card = CARD_PARTS.map { part ->
            val y = at[1] + (root.height * part).roundToInt()
            ControlMark(at[0] + inset, y, surface, near = 3)
        }
        // Plenty of pages are as plain as the card. The button may still be lit by the tap on it.
        val button = CARD_PARTS.map { part ->
            val x = at[0] + (state.done.right - 5 * density).roundToInt()
            val y = at[1] + lerp(state.done.top, state.done.bottom, part).roundToInt()
            ControlMark(x, y, action, near = 60)
        }
        return ControlPlace(at[1], card + button)
    }

    private data class Screen(val size: Size, val area: Rect, val sides: Int)

    private fun measure(): Screen {
        val display =
            context.getSystemService(DisplayManager::class.java).getDisplay(Display.DEFAULT_DISPLAY)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            val metrics =
                context
                    .createDisplayContext(display)
                    .getSystemService(WindowManager::class.java)
                    .maximumWindowMetrics
            val edges =
                metrics.windowInsets.getInsetsIgnoringVisibility(
                    WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout()
                )
            val width = metrics.bounds.width()
            val height = metrics.bounds.height()
            return Screen(
                Size(width, height),
                Rect(0, edges.top, width, height - edges.bottom),
                edges.left + edges.right,
            )
        }
        val size = Point()
        @Suppress("DEPRECATION") display.getRealSize(size)
        return Screen(Size(size.x, size.y), Rect(0, statusBar, size.x, size.y), 0)
    }

    private companion object {
        const val TITLE = "Cap whole page"
        const val WIDEST = 480
        val CARD_PARTS = listOf(0.4f, 0.5f, 0.6f)
        const val DRAWN_MILLIS = 500L
        const val WARNING_MILLIS = 1_200L
    }
}
