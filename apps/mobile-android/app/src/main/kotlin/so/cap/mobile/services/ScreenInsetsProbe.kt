package so.cap.mobile.services

import android.content.Context
import android.graphics.Bitmap
import android.hardware.display.DisplayManager
import android.os.Build
import android.view.Display
import android.view.Surface
import android.view.WindowInsets
import android.view.WindowManager
import kotlin.math.roundToInt
import so.cap.kit.InsetRect
import so.cap.kit.InsetSpan
import so.cap.kit.Rgb
import so.cap.kit.ScreenInsets
import so.cap.kit.StatusBars
import so.cap.kit.StudioRect

data class AppStatusBar(val height: Int, val turned: Boolean)

data class DisplayState(val rotation: Int, val width: Int, val height: Int)

data class MeasuredInsets(val timeUs: Long, val display: DisplayState, val insets: ScreenInsets)

data class CapturePause(val startUs: Long, val endUs: Long? = null)

object ScreenInsetsProbe {
    fun measure(context: Context, appStatusBar: AppStatusBar): ScreenInsets? {
        val display =
            context.getSystemService(DisplayManager::class.java).getDisplay(Display.DEFAULT_DISPLAY)
                ?: return null
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            val metrics =
                context
                    .createDisplayContext(display)
                    .getSystemService(WindowManager::class.java)
                    .maximumWindowMetrics
            val insets = metrics.windowInsets
            return ScreenInsets(
                metrics.bounds.width(),
                metrics.bounds.height(),
                insets.getInsets(WindowInsets.Type.statusBars()).top,
                insets.displayCutout?.boundingRects.orEmpty().map {
                    InsetRect(it.left, it.top, it.right, it.bottom)
                },
                statusBarMayBeAbsent =
                    Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE,
            )
        }
        if (appStatusBar.height <= 0) return null
        val mode = display.mode
        val turned = isTurned(display.rotation)
        return ScreenInsets(
            if (turned) mode.physicalHeight else mode.physicalWidth,
            if (turned) mode.physicalWidth else mode.physicalHeight,
            fallbackHeight(appStatusBar.height, appStatusBar.turned, turned),
            display.cutout?.boundingRects.orEmpty().map {
                InsetRect(it.left, it.top, it.right, it.bottom)
            },
        )
    }

    fun recording(measured: List<MeasuredInsets>, next: MeasuredInsets): List<MeasuredInsets> {
        val last = measured.lastOrNull() ?: return listOf(next)
        return when {
            last.insets == next.insets -> measured
            last.display == next.display -> measured.dropLast(1) + last.copy(insets = next.insets)
            else -> measured + next
        }
    }

    fun spans(
        measured: List<MeasuredInsets>,
        originUs: Long?,
        pauses: List<CapturePause>,
    ): List<InsetSpan> = measured.mapIndexed { index, reading ->
        val start =
            if (index == 0 || originUs == null) 0.0
            else {
                val paused = pauses.sumOf { pause ->
                    val from = maxOf(pause.startUs, originUs)
                    val to = minOf(pause.endUs ?: reading.timeUs, reading.timeUs)
                    maxOf(0L, to - from)
                }
                maxOf(0.0, (reading.timeUs - originUs - paused) / MICROS)
            }
        InsetSpan(start, reading.insets)
    }

    fun displayState(display: Display): DisplayState =
        DisplayState(display.rotation, display.mode.physicalWidth, display.mode.physicalHeight)

    fun isTurned(rotation: Int): Boolean =
        rotation == Surface.ROTATION_90 || rotation == Surface.ROTATION_270

    fun fallbackHeight(height: Int, measuredTurned: Boolean, turned: Boolean): Int =
        if (turned == measuredTurned) height else 0

    fun barColor(bitmap: Bitmap, bar: StudioRect): Rgb? {
        val left = bar.x.roundToInt().coerceIn(0, bitmap.width)
        val top = bar.y.roundToInt().coerceIn(0, bitmap.height)
        val width = bar.width.roundToInt().coerceAtMost(bitmap.width - left)
        val height = bar.height.roundToInt().coerceAtMost(bitmap.height - top)
        if (width <= 0 || height <= 0) return null
        val pixels = IntArray(width * height)
        bitmap.getPixels(pixels, 0, width, left, top, width, height)
        return StatusBars.backgroundColor(pixels)
    }

    private const val MICROS = 1_000_000.0
}
