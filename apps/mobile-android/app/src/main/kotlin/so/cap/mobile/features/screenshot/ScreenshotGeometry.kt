package so.cap.mobile.features.screenshot

import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import kotlin.math.max
import kotlin.math.roundToInt
import so.cap.kit.DeviceFrames
import so.cap.kit.DeviceGeometry
import so.cap.kit.ScreenshotProject
import so.cap.kit.ScreenshotRect
import so.cap.kit.StatusBarGeometry
import so.cap.kit.StudioCircle
import so.cap.kit.StudioLayout
import so.cap.kit.StudioRect
import so.cap.kit.StudioSize

class ScreenshotGeometry(
    val output: StudioSize,
    val display: StudioRect,
    val radius: Double,
    val visible: ScreenshotRect,
    val device: DeviceGeometry?,
) {
    val scale: Double
        get() = display.width / visible.width

    fun statusBar(project: ScreenshotProject): StatusBarGeometry? {
        val origin = toCanvas(0.0, 0.0)
        return project.statusBar?.placed(scale, origin.x.toDouble(), origin.y.toDouble())
    }

    fun punchHole(project: ScreenshotProject): StudioCircle? =
        if (visible.y > 0.0) null else DeviceFrames.punchHole(display, statusBar(project))

    fun toCanvas(x: Double, y: Double): Offset =
        Offset(
            (display.x + (x - visible.x) * scale).toFloat(),
            (display.y + (y - visible.y) * scale).toFloat(),
        )

    companion object {
        fun of(project: ScreenshotProject, output: StudioSize): ScreenshotGeometry {
            val display =
                StudioLayout.display(
                    project.visibleTrack,
                    project.background,
                    project.aspectRatio,
                    output,
                )
            val radius = StudioLayout.radius(project.background, display)
            return ScreenshotGeometry(
                output,
                display,
                radius,
                project.visible,
                StudioLayout.device(project.background, display, radius),
            )
        }

        fun fit(project: ScreenshotProject, bounds: Size): StudioSize {
            val base =
                StudioLayout.baseSize(project.visibleTrack, project.background, project.aspectRatio)
            val fit = minOf(bounds.width / base.width, bounds.height / base.height)
            return StudioSize(base.width * fit, base.height * fit)
        }

        // One picture pixel is one file pixel, and the picture starts on a whole one, so framing a
        // screenshot never softens it.
        fun exact(project: ScreenshotProject): ScreenshotGeometry {
            val base =
                StudioLayout.baseSize(project.visibleTrack, project.background, project.aspectRatio)
            val width = max(1, base.width.roundToInt())
            val height = max(1, base.height.roundToInt())
            val visible = project.visible
            val display =
                StudioRect(
                    ((width - visible.width) / 2).roundToInt().toDouble(),
                    ((height - visible.height) / 2).roundToInt().toDouble(),
                    visible.width,
                    visible.height,
                )
            val radius = StudioLayout.radius(project.background, display)
            return ScreenshotGeometry(
                StudioSize(width.toDouble(), height.toDouble()),
                display,
                radius,
                visible,
                StudioLayout.device(project.background, display, radius),
            )
        }
    }
}
