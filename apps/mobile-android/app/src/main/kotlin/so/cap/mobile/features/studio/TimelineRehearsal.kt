package so.cap.mobile.features.studio

import android.graphics.HardwareRenderer
import android.graphics.PixelFormat
import android.graphics.RenderNode
import android.hardware.HardwareBuffer
import android.media.ImageReader
import androidx.compose.runtime.withFrameNanos
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/**
 * Draws the timeline's shapes once where nobody sees them. The first time a shape is drawn its
 * shader is built, which holds up a frame for tens of milliseconds. Every window shares them, so
 * this moves that wait from the first drag to the moment the editor has just opened, a piece at a
 * time with a frame in between.
 */
internal suspend fun rehearse(painter: TimelinePainter) {
    val reader =
        ImageReader.newInstance(
            SIZE,
            SIZE,
            PixelFormat.RGBA_8888,
            2,
            HardwareBuffer.USAGE_GPU_COLOR_OUTPUT or HardwareBuffer.USAGE_GPU_SAMPLED_IMAGE,
        )
    val renderer = HardwareRenderer()
    try {
        renderer.setSurface(reader.surface)
        for (part in 0 until PARTS) {
            withFrameNanos {}
            val node = RenderNode("rehearsal").apply { setPosition(0, 0, SIZE, SIZE) }
            painter.rehearse(node.beginRecording(), part)
            node.endRecording()
            withContext(Dispatchers.Default) {
                renderer.setContentRoot(node)
                renderer.createRenderRequest().setWaitForPresent(true).syncAndDraw()
                reader.acquireLatestImage()?.close()
            }
        }
    } finally {
        renderer.destroy()
        reader.close()
    }
}

private const val SIZE = 256
private const val PARTS = 4
