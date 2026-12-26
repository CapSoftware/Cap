package so.cap.kit

import kotlin.math.abs

/** What a drag or pinch on the Studio picture means, and where it catches. */
object StudioTouch {
    const val MAX_PADDING = 40.0
    const val MIN_CAMERA = 10.0
    const val MAX_CAMERA = 60.0
    private const val CATCH = 0.035
    private const val PADDING_CATCH = 0.8

    private val rests = listOf(0.0, 0.5, 1.0)

    /** Where [camera] ends up after a drag of [dx], [dy] output pixels, inside the margins. */
    fun cameraPlace(
        camera: CameraConfiguration,
        track: StudioTrack,
        output: StudioSize,
        dx: Double,
        dy: Double,
        zoomProgress: Double = 0.0,
    ): CameraPlace {
        fun at(end: Double) =
            StudioLayout.camera(
                camera.copy(place = CameraPlace(end, end)),
                track,
                output,
                zoomProgress,
            )
        val first = at(0.0)
        val last = at(1.0)
        return CameraPlace(
            moved(camera.spot.x, dx, last.x - first.x),
            moved(camera.spot.y, dy, last.y - first.y),
        )
    }

    private fun moved(from: Double, by: Double, room: Double): Double =
        if (room < 1) from else (from + by / room).coerceIn(0.0, 1.0)

    fun caught(place: CameraPlace): CameraPlace = CameraPlace(caught(place.x), caught(place.y))

    private fun caught(value: Double): Double =
        rests.firstOrNull { abs(value - it) < CATCH } ?: value

    fun isResting(value: Double): Boolean = value in rests

    fun cameraSize(size: Double, factor: Double): Double =
        (size * factor).coerceIn(MIN_CAMERA, MAX_CAMERA)

    /** Pinching the picture by [factor] scales the recording by the same amount. */
    fun padding(padding: Double, factor: Double): Double {
        val share = padding.coerceIn(0.0, MAX_PADDING) / 100 * StudioLayout.MAX_PADDING
        val scale = (factor / (1 + 2 * share)).coerceIn(0.01, 1.0)
        val next = (1 / scale - 1) / 2 / StudioLayout.MAX_PADDING * 100
        return next.coerceIn(0.0, MAX_PADDING)
    }

    fun caughtPadding(padding: Double): Double =
        listOf(0.0, Studio.DEFAULT_PADDING).firstOrNull { abs(padding - it) < PADDING_CATCH }
            ?: padding

    fun zoomAmount(amount: Double, factor: Double): Double =
        (amount * factor).coerceIn(Studio.MIN_ZOOM_AMOUNT, Studio.MAX_ZOOM_AMOUNT)

    /** Captions dropped where they [rest] by themselves go back to following the camera. */
    fun lift(
        lift: Double,
        dragged: Double,
        rest: Double = CaptionSettings.DEFAULT_LIFT,
    ): Double {
        val next = (lift - dragged).coerceIn(CaptionSettings.MIN_LIFT, CaptionSettings.MAX_LIFT)
        return if (abs(next - rest) < CATCH / 2) CaptionSettings.DEFAULT_LIFT else next
    }
}
