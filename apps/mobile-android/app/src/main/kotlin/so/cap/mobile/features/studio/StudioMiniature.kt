package so.cap.mobile.features.studio

import android.content.res.Resources
import android.graphics.Bitmap
import android.graphics.BlurMaskFilter
import androidx.compose.foundation.Canvas
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Canvas as GraphicsCanvas
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.CanvasDrawScope
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipPath
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.res.imageResource
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.LayoutDirection
import androidx.core.graphics.scale
import kotlin.math.roundToInt
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import so.cap.kit.BackgroundSource
import so.cap.kit.DeviceFrames
import so.cap.kit.StudioLayout
import so.cap.kit.StudioProject
import so.cap.kit.StudioRect

/** The frame the editor is on, small enough to be drawn many times over. */
class StudioStills(val screen: ImageBitmap?, val camera: ImageBitmap?) {
    companion object {
        val NONE = StudioStills(null, null)
        private const val LONG_EDGE = 420

        suspend fun of(screen: ImageBitmap?, camera: ImageBitmap?): StudioStills =
            withContext(Dispatchers.Default) { StudioStills(screen?.small(), camera?.small()) }

        private fun ImageBitmap.small(): ImageBitmap {
            val fit = minOf(1f, LONG_EDGE.toFloat() / maxOf(width, height))
            val size =
                IntSize(
                    (width * fit).roundToInt().coerceAtLeast(1),
                    (height * fit).roundToInt().coerceAtLeast(1),
                )
            val pixels = asAndroidBitmap()
            val drawable =
                if (pixels.config == Bitmap.Config.HARDWARE)
                    pixels.copy(Bitmap.Config.ARGB_8888, false)
                else pixels
            return drawable.scale(size.width, size.height).asImageBitmap()
        }
    }
}

/**
 * [project] as it would look, drawn from the person's own frame by the same painters as the
 * picture.
 */
@Composable
internal fun StudioMiniature(
    project: StudioProject,
    stills: StudioStills,
    modifier: Modifier = Modifier,
) {
    val resources = LocalResources.current
    var size by remember { mutableStateOf(IntSize.Zero) }
    val image by
        produceState<ImageBitmap?>(
            null,
            project.background,
            project.aspectRatio,
            project.camera,
            stills,
            size,
        ) {
            if (size == IntSize.Zero) return@produceState
            value = withContext(Dispatchers.Default) { miniature(resources, project, stills, size) }
        }
    Canvas(modifier.onSizeChanged { size = it }) { image?.let { drawImage(it) } }
}

private fun miniature(
    resources: Resources,
    project: StudioProject,
    stills: StudioStills,
    size: IntSize,
): ImageBitmap {
    val bitmap = ImageBitmap(size.width, size.height)
    val area = Size(size.width.toFloat(), size.height.toFloat())
    val output = fitStudioPreview(StudioLayout.baseSize(project), area)
    val frame = StudioLayout.frame(project, output)
    val background = project.background
    val wallpaper =
        (background.source as? BackgroundSource.Wallpaper)
            ?.let { Wallpaper.of(it.id) }
            ?.let { ImageBitmap.imageResource(resources, it.thumbnail) }
    CanvasDrawScope().draw(
        Density(1f),
        LayoutDirection.Ltr,
        GraphicsCanvas(bitmap),
        Size(output.width.toFloat(), output.height.toFloat()),
    ) {
        if (background.source == BackgroundSource.None) drawRect(Color.Black)
        else drawBackground(background.source, wallpaper)
        val device = frame.device
        if (background.shadow > 0)
            drawSoftShadow(
                device?.body ?: frame.display,
                (device?.bodyRadius ?: frame.displayRadius).toFloat(),
                frame.shadow.blur.toFloat(),
                frame.shadow.offsetY.toFloat(),
                frame.shadow.opacity.toFloat(),
            )
        if (device != null) drawDeviceBody(device, background.device.finish)
        drawFilling(stills.screen, frame.display, frame.displayRadius.toFloat(), false)
        if (background.device.line)
            drawRoundRect(
                Color(0xFF1B1B1B),
                Offset(frame.display.x.toFloat(), frame.display.y.toFloat()),
                Size(frame.display.width.toFloat(), frame.display.height.toFloat()),
                CornerRadius(frame.displayRadius.toFloat()),
                Stroke((this.size.width * 3f / 412f).coerceAtLeast(1.5f)),
            )
        if (device != null && background.device.punchHole)
            drawPunchHole(DeviceFrames.punchHole(frame.display, null))
        val camera = frame.camera
        if (camera != null && stills.camera != null)
            drawFilling(
                stills.camera,
                camera,
                frame.cameraRadius.toFloat(),
                project.camera.mirror,
            )
    }
    return bitmap
}

private fun DrawScope.drawSoftShadow(
    rect: StudioRect,
    radius: Float,
    blur: Float,
    down: Float,
    opacity: Float,
) {
    if (blur < 0.5f) return
    val paint =
        android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG).apply {
            color = Color.Black.copy(alpha = opacity).toArgb()
            maskFilter = BlurMaskFilter(blur, BlurMaskFilter.Blur.NORMAL)
        }
    drawIntoCanvas {
        it.nativeCanvas.drawRoundRect(
            rect.x.toFloat(),
            rect.y.toFloat() + down,
            rect.right.toFloat(),
            rect.bottom.toFloat() + down,
            radius,
            radius,
            paint,
        )
    }
}

private fun DrawScope.drawFilling(
    image: ImageBitmap?,
    rect: StudioRect,
    radius: Float,
    mirror: Boolean,
) {
    val area = rect.toRect()
    val shape = Path().apply { addRoundRect(RoundRect(area, CornerRadius(radius))) }
    if (image == null) {
        drawPath(shape, Color.White.copy(alpha = 0.14f))
        return
    }
    clipPath(shape) {
        scale(if (mirror) -1f else 1f, 1f, area.center) { drawCropped(image, area) }
    }
}

internal fun DrawScope.drawCropped(
    image: ImageBitmap,
    area: Rect,
    filter: ColorFilter? = null,
) {
    val fill = maxOf(area.width / image.width, area.height / image.height)
    val width = area.width / fill
    val height = area.height / fill
    drawImage(
        image,
        srcOffset =
            IntOffset(
                ((image.width - width) / 2).roundToInt(),
                ((image.height - height) / 2).roundToInt(),
            ),
        srcSize = IntSize(width.roundToInt(), height.roundToInt()),
        dstOffset = IntOffset(area.left.roundToInt(), area.top.roundToInt()),
        dstSize = IntSize(area.width.roundToInt(), area.height.roundToInt()),
        colorFilter = filter,
        filterQuality = FilterQuality.Medium,
    )
}
