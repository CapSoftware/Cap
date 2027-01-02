package so.cap.mobile.features.studio

import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas as BitmapCanvas
import androidx.core.graphics.createBitmap
import kotlin.math.floor
import kotlin.math.max
import kotlin.math.min
import so.cap.kit.CameraShape
import so.cap.kit.CaptionFrame
import so.cap.kit.CaptionTrack
import so.cap.kit.ExportFrame
import so.cap.kit.StudioLayout
import so.cap.kit.StudioMotion
import so.cap.kit.StudioProject
import so.cap.kit.StudioRect
import so.cap.kit.StudioSize
import so.cap.kit.StudioZoom
import so.cap.kit.ZoomSegment

/**
 * Draws one picture of the edited video. The background, shadow and phone are painted once and laid
 * over every picture as a single layer with a hole where the recording shows.
 */
internal class ExportScene(
    context: Context,
    private val canvas: ExportCanvas,
    private val project: StudioProject,
    private val width: Int,
    private val height: Int,
    private val motionBlur: Boolean,
    private val captions: CaptionTrack?,
    private val effects: List<PictureEffect>,
) {
    private val output = StudioSize(width.toDouble(), height.toDouble())
    private val frame = StudioLayout.frame(project, output)
    private val display = frame.display
    private val whole = StudioRect(0.0, 0.0, output.width, output.height)
    private val layer =
        if (
            display == whole &&
                frame.displayRadius <= 0 &&
                frame.device == null &&
                !project.background.device.line
        )
            null
        else
            backgroundWithHole(context, project, width, height, frame).let {
                canvas.upload(it).also { _ -> it.recycle() }
            }
    private val bars =
        deviceBars(context, project, frame, width, height).mapValues { (_, bar) ->
            canvas.upload(bar.bitmap) to bar.at
        }
    private val captionLayer = captions?.let { CaptionLayer(canvas, it, project, width, height) }
    private var moving: Buffer? = null
    private val covered = arrayOfNulls<Buffer>(2)

    fun draw(shot: ExportFrame, screen: Picture, camera: Picture?) {
        val time = shot.outputUs / MICROS
        val zoom = StudioLayout.zoom(project.zoomSegments, time)
        val motion =
            if (motionBlur)
                StudioLayout.motion(project.zoomSegments, output, display, time, SHUTTER)
            else StudioMotion.STILL
        val picture = withEffects(screen, shot)
        if (motion == StudioMotion.STILL) {
            canvas.begin()
            drawRecording(picture, zoom, time)
        } else {
            val buffer = moving ?: Buffer(width, height).also { moving = it }
            canvas.begin(buffer)
            drawRecording(picture, zoom, time)
            canvas.begin()
            canvas.drawBlurred(buffer.picture, motion)
        }
        if (camera != null) drawCamera(camera, zoom)
        if (captions != null) captionLayer?.draw(captions.at(time))
    }

    private fun withEffects(screen: Picture, shot: ExportFrame): Picture {
        var picture = screen
        for (effect in effects) {
            if (!effect.active(shot)) continue
            if (picture === screen) {
                val upright = buffer(0, screen)
                canvas.begin(upright)
                val all = StudioRect(0.0, 0.0, screen.width.toDouble(), screen.height.toDouble())
                canvas.draw(screen, all, screen.width, screen.height, opaque = true)
                picture = upright.picture
            }
            val next = buffer(if (picture === covered[0]?.picture) 1 else 0, screen)
            canvas.begin(next)
            effect.draw(picture.texture, screen.width, screen.height, shot)
            picture = next.picture
        }
        return picture
    }

    private fun buffer(index: Int, size: Picture): Buffer =
        covered[index] ?: Buffer(size.width, size.height).also { covered[index] = it }

    private fun drawRecording(screen: Picture, zoom: StudioZoom, time: Double) {
        // A pixel more on every side, under the layer, so no edge of the hole shows through.
        val spill = if (layer == null) 0.0 else 1.0
        val at =
            StudioRect(
                display.x - spill,
                display.y - spill,
                display.width + 2 * spill,
                display.height + 2 * spill,
            )
        val crop =
            StudioRect(
                -spill / display.width,
                -spill / display.height,
                at.width / display.width,
                at.height / display.height,
            )
        canvas.draw(screen, at.zoomed(zoom), crop = crop, opaque = true)
        if (layer != null) canvas.draw(layer, whole.zoomed(zoom))
        if (bars.isNotEmpty()) {
            val (bar, place) =
                bars[project.insetsAt(time)?.look(project.background.device.cleanStatusBar)]
                    ?: bars.values.first()
            canvas.draw(bar, place.zoomed(zoom))
        }
    }

    private fun StudioRect.zoomed(zoom: StudioZoom): StudioRect {
        if (zoom.scale <= 1.0) return this
        val left = zoom.left(output, display) * output.width
        val top = zoom.top(output, display) * output.height
        return StudioRect(
            (x - left) * zoom.scale,
            (y - top) * zoom.scale,
            width * zoom.scale,
            height * zoom.scale,
        )
    }

    private fun drawCamera(camera: Picture, zoom: StudioZoom) {
        val track = checkNotNull(project.recording.camera)
        val rect = StudioLayout.camera(project.camera, track, output, zoom.progress)
        val radius =
            project.camera.rounding.coerceIn(0.0, 100.0) / 100.0 *
                0.5 *
                min(rect.width, rect.height)
        val crop =
            if (project.camera.shape == CameraShape.SQUARE) {
                val edge = min(track.width, track.height).toDouble()
                val across = edge / track.width
                val down = edge / track.height
                StudioRect((1 - across) / 2, (1 - down) / 2, across, down)
            } else WHOLE
        canvas.draw(
            camera,
            rect,
            crop = crop,
            mirrored = project.camera.mirror,
            mask = Mask(rect, radius),
        )
    }

    fun release() = effects.forEach { it.release() }

    companion object {
        private const val MICROS = 1_000_000.0
        private const val SHUTTER = 1.0 / 30

        /** Whether a zoom shows on [shot], or its motion blur still does. */
        fun zooms(segments: List<ZoomSegment>, shot: ExportFrame): Boolean {
            val time = shot.outputUs / MICROS
            return StudioLayout.zoom(segments, time).scale > 1 ||
                StudioLayout.zoom(segments, time - SHUTTER).scale > 1
        }
    }
}

/** The words on screen, painted only when they change and only as large as captions get. */
private class CaptionLayer(
    private val canvas: ExportCanvas,
    track: CaptionTrack,
    project: StudioProject,
    width: Int,
    height: Int,
) {
    private val lift =
        StudioLayout.captionLift(project, StudioSize(width.toDouble(), height.toDouble()))
    private val painter = CaptionPainter(project.captions.style, width, height)
    private val top =
        floor(painter.top(track.pages.maxOf { it.lines.size }, lift))
            .toInt()
            .coerceIn(0, height - 1)
    private val bitmap: Bitmap = createBitmap(width, height - top)
    private val surface = BitmapCanvas(bitmap).apply { translate(0f, -top.toFloat()) }
    private val picture = canvas.upload(bitmap)
    private val at =
        StudioRect(0.0, top.toDouble(), width.toDouble(), max(1, height - top).toDouble())
    private var shown: CaptionFrame? = null

    fun draw(frame: CaptionFrame?) {
        if (frame == null) return
        if (frame != shown) {
            shown = frame
            bitmap.eraseColor(android.graphics.Color.TRANSPARENT)
            painter.draw(surface, frame, lift)
            canvas.replace(picture, bitmap)
        }
        canvas.draw(picture, at)
    }
}
