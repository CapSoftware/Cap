package so.cap.mobile.features.studio

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Paint
import android.graphics.PorterDuff
import android.graphics.PorterDuffXfermode
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Canvas
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.CanvasDrawScope
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.clipPath
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.LayoutDirection
import kotlin.math.ceil
import kotlin.math.floor
import kotlin.math.max
import so.cap.kit.BackgroundSource
import so.cap.kit.DeviceFrames
import so.cap.kit.InsetSpan
import so.cap.kit.Rgb
import so.cap.kit.ScreenInsets
import so.cap.kit.StatusBars
import so.cap.kit.StudioFrame
import so.cap.kit.StudioProject
import so.cap.kit.StudioRect

/** Everything around the recording, painted once, with a hole where the recording shows. */
internal fun backgroundWithHole(
    context: Context,
    project: StudioProject,
    width: Int,
    height: Int,
    frame: StudioFrame,
): Bitmap {
    val display = frame.display
    val radius = frame.displayRadius
    val image = ImageBitmap(width, height)
    val wallpaper =
        (project.background.source as? BackgroundSource.Wallpaper)?.let { source ->
            Wallpaper.of(source.id)?.let {
                BitmapFactory.decodeResource(context.resources, it.image)?.asImageBitmap()
            }
        }
    draw(image, width, height) { drawBackground(project.background.source, wallpaper) }
    val bitmap = image.asAndroidBitmap()
    val canvas = android.graphics.Canvas(bitmap)
    val left = display.x.toFloat()
    val top = display.y.toFloat()
    val right = display.right.toFloat()
    val bottom = display.bottom.toFloat()
    val corner = radius.toFloat()
    val shadow = frame.shadow
    val device = frame.device
    if (shadow.opacity > 0) {
        val paint =
            Paint(Paint.ANTI_ALIAS_FLAG).apply {
                color = android.graphics.Color.BLACK
                setShadowLayer(
                    max(1f, shadow.blur.toFloat()),
                    0f,
                    shadow.offsetY.toFloat(),
                    Color.Black.copy(alpha = shadow.opacity.toFloat()).toArgb(),
                )
            }
        val body = device?.body ?: display
        val bodyCorner = (device?.bodyRadius ?: radius).toFloat()
        canvas.drawRoundRect(
            body.x.toFloat(),
            body.y.toFloat(),
            body.right.toFloat(),
            body.bottom.toFloat(),
            bodyCorner,
            bodyCorner,
            paint,
        )
    }
    val hole =
        Paint(Paint.ANTI_ALIAS_FLAG).apply { xfermode = PorterDuffXfermode(PorterDuff.Mode.CLEAR) }
    canvas.drawRoundRect(left, top, right, bottom, corner, corner, hole)
    if (project.background.device.line) {
        val line =
            Paint(Paint.ANTI_ALIAS_FLAG).apply {
                color = android.graphics.Color.rgb(0x1B, 0x1B, 0x1B)
                style = Paint.Style.STROKE
                strokeWidth = (width * 3f / 412f).coerceAtLeast(1f)
            }
        canvas.drawRoundRect(left, top, right, bottom, corner, corner, line)
    }
    if (device != null) {
        draw(image, width, height) { drawDeviceBody(device, project.background.device.finish) }
    }
    return bitmap
}

private fun draw(image: ImageBitmap, width: Int, height: Int, block: DrawScope.() -> Unit) =
    CanvasDrawScope()
        .draw(
            Density(1f),
            LayoutDirection.Ltr,
            Canvas(image),
            Size(width.toFloat(), height.toFloat()),
            block,
        )

/** The clean status bar and camera hole for each look the phone had while it recorded. */
internal fun deviceBars(
    context: Context,
    project: StudioProject,
    frame: StudioFrame,
    width: Int,
    height: Int,
): Map<BarLook?, PlacedBar> {
    val style = project.background.device
    val hole = frame.device != null && style.punchHole
    if (!hole && !style.cleanStatusBar) return emptyMap()
    val looks = project.recording.insets.map { it.look(style.cleanStatusBar) }.distinct()
    if (!hole && looks.isEmpty()) return emptyMap()
    val text = exportTextMeasurer(context)
    val track = project.recording.screen
    val display = frame.display
    val scale = display.width / track.width
    return looks
        .ifEmpty { listOf(null) }
        .associateWith { look ->
            val statusBar =
                look
                    ?.let { StatusBars.geometry(it.insets, track) }
                    ?.placed(scale, display.x, display.y)
            val bar = statusBar?.takeIf { style.cleanStatusBar }
            val punch = if (hole) DeviceFrames.punchHole(display, statusBar) else null
            val areas =
                listOfNotNull(
                    bar?.bar,
                    punch?.let {
                        StudioRect(
                            it.x - it.radius,
                            it.y - it.radius,
                            2 * it.radius,
                            2 * it.radius,
                        )
                    },
                )
            val left =
                areas.minOfOrNull { it.x }?.let { floor(it).toInt() }?.coerceIn(0, width - 1) ?: 0
            val top =
                areas.minOfOrNull { it.y }?.let { floor(it).toInt() }?.coerceIn(0, height - 1) ?: 0
            val right =
                areas.maxOfOrNull { it.right }?.let { ceil(it).toInt() }?.coerceIn(left + 1, width)
                    ?: 1
            val bottom =
                areas.maxOfOrNull { it.bottom }?.let { ceil(it).toInt() }?.coerceIn(top + 1, height)
                    ?: 1
            val image = ImageBitmap(right - left, bottom - top)
            draw(image, right - left, bottom - top) {
                translate(-left.toFloat(), -top.toFloat()) {
                    if (bar != null) {
                        clipPath(
                            Path().apply {
                                addRoundRect(
                                    RoundRect(
                                        display.toRect(),
                                        CornerRadius(frame.displayRadius.toFloat()),
                                    )
                                )
                            }
                        ) {
                            drawStatusBar(StatusBars.layout(bar), look.barColor, text)
                        }
                    }
                    if (punch != null) drawPunchHole(punch)
                }
            }
            PlacedBar(
                image.asAndroidBitmap(),
                StudioRect(
                    left.toDouble(),
                    top.toDouble(),
                    (right - left).toDouble(),
                    (bottom - top).toDouble(),
                ),
            )
        }
}

internal data class BarLook(val insets: ScreenInsets, val barColor: Rgb?)

internal fun InsetSpan.look(withColor: Boolean): BarLook =
    BarLook(insets, barColor.takeIf { withColor })

internal class PlacedBar(val bitmap: Bitmap, val at: StudioRect)
