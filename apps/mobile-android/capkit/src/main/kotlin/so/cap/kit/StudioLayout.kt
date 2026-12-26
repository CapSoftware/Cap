package so.cap.kit

import kotlin.math.max
import kotlin.math.min

data class StudioSize(val width: Double, val height: Double) {
    val minAxis: Double
        get() = min(width, height)
}

data class StudioRect(val x: Double, val y: Double, val width: Double, val height: Double) {
    val right: Double
        get() = x + width

    val bottom: Double
        get() = y + height
}

data class StudioShadow(val opacity: Double, val blur: Double, val offsetY: Double)

data class StudioZoom(
    val scale: Double,
    val focusX: Double,
    val focusY: Double,
    val progress: Double,
) {
    fun left(output: StudioSize, display: StudioRect): Double =
        window(focus = (display.x + focusX * display.width) / output.width)

    fun top(output: StudioSize, display: StudioRect): Double =
        window(focus = (display.y + focusY * display.height) / output.height)

    private fun window(focus: Double): Double {
        val span = 1.0 / scale
        return (focus - span / 2).coerceIn(0.0, 1.0 - span)
    }

    companion object {
        val NONE = StudioZoom(1.0, 0.5, 0.5, 0.0)
    }
}

data class StudioMotion(val scale: Double, val x: Double, val y: Double) {
    companion object {
        val STILL = StudioMotion(0.0, 0.0, 0.0)
    }
}

data class StudioFrame(
    val output: StudioSize,
    val display: StudioRect,
    val displayRadius: Double,
    val shadow: StudioShadow,
    val camera: StudioRect?,
    val cameraRadius: Double,
    val device: DeviceGeometry? = null,
)

object StudioLayout {
    const val MAX_PADDING = 0.4
    const val CAMERA_PADDING = 50.0
    const val CAMERA_SCALE_DURING_ZOOM = 0.7
    const val ZOOM_RAMP = 0.6
    private const val BASE_HEIGHT = 1080.0
    private const val CAPTION_WIDTH = 0.86
    private const val CAPTION_LINE = 0.92
    private const val CAPTION_BLOCK = 0.16
    private const val CAPTION_GAP = 0.035

    fun paddingFactor(background: BackgroundConfiguration): Double =
        background.padding.coerceIn(0.0, 100.0) / 100.0 * MAX_PADDING

    fun baseSize(project: StudioProject): StudioSize =
        baseSize(project.recording.screen, project.background, project.aspectRatio)

    fun baseSize(
        source: StudioTrack,
        background: BackgroundConfiguration,
        aspectRatio: AspectRatio,
    ): StudioSize {
        val content = content(source, background)
        val padding = max(content.width, content.height) * paddingFactor(background)
        val padded = StudioSize(content.width + 2 * padding, content.height + 2 * padding)
        val ratio = aspectRatio.ratio ?: return padded
        return if (padded.width / padded.height > ratio) {
            StudioSize(padded.width, padded.width / ratio)
        } else {
            StudioSize(padded.height * ratio, padded.height)
        }
    }

    private fun content(source: StudioTrack, background: BackgroundConfiguration): StudioSize =
        if (background.device.frame) DeviceFrames.framed(source)
        else StudioSize(source.width.toDouble(), source.height.toDouble())

    fun exportSize(base: StudioSize, longEdge: Int, shortEdge: Int): Pair<Int, Int> {
        val landscape = base.width >= base.height
        val maxWidth = if (landscape) longEdge else shortEdge
        val maxHeight = if (landscape) shortEdge else longEdge
        val scale = min(1.0, min(maxWidth / base.width, maxHeight / base.height))
        val width = ((base.width * scale).toInt() + 3) and 3.inv()
        val height = ((base.height * scale).toInt() + 1) and 1.inv()
        return max(4, width) to max(2, height)
    }

    fun display(
        source: StudioTrack,
        background: BackgroundConfiguration,
        aspectRatio: AspectRatio,
        output: StudioSize,
    ): StudioRect {
        val base = baseSize(source, background, aspectRatio)
        val content = content(source, background)
        val scale = min(output.width / base.width, output.height / base.height)
        val padding =
            min(
                max(content.width, content.height) * paddingFactor(background) * scale,
                max(0.0, min((output.width - 1) / 2, (output.height - 1) / 2)),
            )
        val available =
            StudioSize(max(1.0, output.width - 2 * padding), max(1.0, output.height - 2 * padding))
        val aspect = content.width / content.height
        val size =
            if (aspect <= available.width / available.height) {
                StudioSize(available.height * aspect, available.height)
            } else {
                StudioSize(available.width, available.width / aspect)
            }
        val bezel =
            if (background.device.frame) {
                DeviceFrames.bezel(source.width.toDouble(), source.height.toDouble()) * size.width /
                    content.width
            } else {
                0.0
            }
        return StudioRect(
            (output.width - size.width) / 2 + bezel,
            (output.height - size.height) / 2 + bezel,
            size.width - 2 * bezel,
            size.height - 2 * bezel,
        )
    }

    fun radius(background: BackgroundConfiguration, display: StudioRect): Double =
        background.rounding.coerceIn(0.0, 100.0) / 100.0 * 0.5 * min(display.width, display.height)

    fun shadow(background: BackgroundConfiguration, display: StudioRect): StudioShadow {
        val strength = background.shadow.coerceIn(0.0, 100.0) / 100.0
        val minAxis = min(display.width, display.height)
        return StudioShadow(
            opacity = 0.55 * strength,
            blur = 0.12 * minAxis * strength,
            offsetY = 0.025 * minAxis * strength,
        )
    }

    fun frame(
        project: StudioProject,
        output: StudioSize,
        zoom: StudioZoom = StudioZoom.NONE,
    ): StudioFrame {
        val display =
            display(project.recording.screen, project.background, project.aspectRatio, output)
        val camera = project.recording.camera?.takeIf { !project.camera.hide }
        val cameraRect = camera?.let { camera(project.camera, it, output, zoom.progress) }
        val radius = radius(project.background, display)
        val device = device(project.background, display, radius)
        return StudioFrame(
            output = output,
            display = display,
            displayRadius = radius,
            shadow = shadow(project.background, device?.body ?: display),
            camera = cameraRect,
            cameraRadius =
                cameraRect?.let {
                    project.camera.rounding.coerceIn(0.0, 100.0) / 100.0 *
                        0.5 *
                        min(it.width, it.height)
                } ?: 0.0,
            device = device,
        )
    }

    fun device(
        background: BackgroundConfiguration,
        display: StudioRect,
        radius: Double,
    ): DeviceGeometry? =
        if (background.device.frame) DeviceFrames.geometry(display, radius) else null

    fun camera(
        configuration: CameraConfiguration,
        track: StudioTrack,
        output: StudioSize,
        zoomProgress: Double = 0.0,
    ): StudioRect {
        val padding = CAMERA_PADDING * output.height / BASE_HEIGHT
        val scale =
            configuration.size.coerceIn(0.0, 100.0) / 100.0 *
                (1 - (1 - CAMERA_SCALE_DURING_ZOOM) * zoomProgress.coerceIn(0.0, 1.0))
        val side = output.minAxis * scale + padding
        val aspect = track.width.toDouble() / track.height
        val size =
            when (configuration.shape) {
                CameraShape.SQUARE -> StudioSize(side, side)
                CameraShape.SOURCE ->
                    if (aspect >= 1) StudioSize(side * aspect, side)
                    else StudioSize(side, side / aspect)
            }
        val spot = configuration.spot
        return StudioRect(
            padding + (output.width - size.width - 2 * padding) * spot.x,
            padding + (output.height - size.height - 2 * padding) * spot.y,
            size.width,
            size.height,
        )
    }

    /** Where the captions sit. Until someone moves them they stay clear of the camera. */
    fun captionLift(project: StudioProject, output: StudioSize): Double =
        project.captions.lift.takeIf { it != CaptionSettings.DEFAULT_LIFT }
            ?: captionRest(project, output)

    /** The foot of the picture, or just above a camera that is in the way there. */
    fun captionRest(project: StudioProject, output: StudioSize): Double {
        val rest = CaptionSettings.DEFAULT_LIFT
        val track = project.recording.camera?.takeIf { !project.camera.hide } ?: return rest
        val camera = camera(project.camera, track, output)
        val reach = min(output.width * CAPTION_WIDTH, output.minAxis * CAPTION_LINE) / 2
        val bottom = output.height * (1 - rest)
        val top = bottom - output.minAxis * CAPTION_BLOCK
        val clear =
            camera.right <= output.width / 2 - reach ||
                camera.x >= output.width / 2 + reach ||
                camera.bottom <= top ||
                camera.y >= bottom
        if (clear) return rest
        val above = 1 - (camera.y - output.minAxis * CAPTION_GAP) / output.height
        return above.coerceIn(rest, CaptionSettings.MAX_LIFT)
    }

    fun motion(
        segments: List<ZoomSegment>,
        output: StudioSize,
        display: StudioRect,
        time: Double,
        shutter: Double,
    ): StudioMotion {
        val now = zoom(segments, time)
        val before = zoom(segments, time - shutter)
        if (now == before) return StudioMotion.STILL
        return StudioMotion(
            scale = 1 - before.scale / now.scale,
            x = (before.left(output, display) - now.left(output, display)) * before.scale,
            y = (before.top(output, display) - now.top(output, display)) * before.scale,
        )
    }

    fun zoom(segments: List<ZoomSegment>, time: Double): StudioZoom {
        val segment = segments.firstOrNull { it.contains(time) } ?: return StudioZoom.NONE
        val ramp = min(ZOOM_RAMP, segment.duration / 2)
        val linear =
            if (ramp <= 0) 1.0 else min(1.0, min(time - segment.start, segment.end - time) / ramp)
        val progress = linear * linear * (3 - 2 * linear)
        return StudioZoom(1 + (segment.amount - 1) * progress, segment.x, segment.y, progress)
    }
}
