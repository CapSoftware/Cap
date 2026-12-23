package so.cap.media

import android.graphics.Rect
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraMetadata
import android.hardware.camera2.CaptureRequest
import android.hardware.camera2.params.MeteringRectangle
import android.os.Build
import kotlin.math.roundToInt

/** What one camera can do with its lens: how far it zooms and whether it can be aimed. */
internal class CameraOptics(
    private val active: Rect,
    val zoom: ClosedFloatingPointRange<Float>,
    private val zoomsByRatio: Boolean,
    private val focuses: Boolean,
    private val meters: Boolean,
) {
    val aims: Boolean
        get() = focuses || meters

    fun zoom(request: CaptureRequest.Builder, ratio: Float) {
        if (zoomsByRatio && Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            request.set(CaptureRequest.CONTROL_ZOOM_RATIO, ratio)
        } else {
            request.set(CaptureRequest.SCALER_CROP_REGION, crop(ratio).toRect())
        }
    }

    fun aim(request: CaptureRequest.Builder, spot: Spot, ratio: Float) {
        val area = arrayOf(MeteringRectangle(spot.toRect(), MeteringRectangle.METERING_WEIGHT_MAX))
        if (focuses) {
            request.set(CaptureRequest.CONTROL_AF_MODE, CameraMetadata.CONTROL_AF_MODE_AUTO)
            request.set(CaptureRequest.CONTROL_AF_REGIONS, area)
        }
        if (meters) request.set(CaptureRequest.CONTROL_AE_REGIONS, area)
        zoom(request, ratio)
    }

    /** Where a point of the camera's own picture, 0 to 1 each way, sits on the sensor. */
    fun spot(x: Float, y: Float, width: Int, height: Int, ratio: Float): Spot =
        CameraAim.spot(x, y, width, height, if (zoomsByRatio) crop(1f) else crop(ratio))

    private fun crop(ratio: Float): Spot =
        CameraAim.crop(Spot(active.left, active.top, active.right, active.bottom), ratio)

    companion object {
        val FIXED = CameraOptics(Rect(), 1f..1f, false, false, false)

        fun of(characteristics: CameraCharacteristics): CameraOptics {
            val active =
                characteristics.get(CameraCharacteristics.SENSOR_INFO_ACTIVE_ARRAY_SIZE)
                    ?: return FIXED
            val ratios =
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R)
                    characteristics.get(CameraCharacteristics.CONTROL_ZOOM_RATIO_RANGE)
                else null
            val digital =
                characteristics.get(CameraCharacteristics.SCALER_AVAILABLE_MAX_DIGITAL_ZOOM) ?: 1f
            val modes = characteristics.get(CameraCharacteristics.CONTROL_AF_AVAILABLE_MODES)
            return CameraOptics(
                active,
                if (ratios != null) ratios.lower..ratios.upper.coerceAtMost(FURTHEST)
                else 1f..digital.coerceIn(1f, FURTHEST),
                ratios != null,
                (characteristics.get(CameraCharacteristics.CONTROL_MAX_REGIONS_AF) ?: 0) > 0 &&
                    modes?.contains(CameraMetadata.CONTROL_AF_MODE_AUTO) == true,
                (characteristics.get(CameraCharacteristics.CONTROL_MAX_REGIONS_AE) ?: 0) > 0,
            )
        }

        private const val FURTHEST = 8f
    }
}

internal data class Spot(val left: Int, val top: Int, val right: Int, val bottom: Int) {
    val width: Int
        get() = right - left

    val height: Int
        get() = bottom - top

    fun toRect() = Rect(left, top, right, bottom)
}

internal object CameraAim {
    private const val SHARE = .12f

    /** The middle of the sensor that fills the picture at this zoom. */
    fun crop(active: Spot, ratio: Float): Spot {
        val width = (active.width / ratio).roundToInt()
        val height = (active.height / ratio).roundToInt()
        val left = active.left + (active.width - width) / 2
        val top = active.top + (active.height - height) / 2
        return Spot(left, top, left + width, top + height)
    }

    /**
     * The camera's picture is the middle of [crop] cut to the picture's own shape, so a point in it
     * is a point in that part of the sensor.
     */
    fun spot(x: Float, y: Float, width: Int, height: Int, crop: Spot): Spot {
        val scale = minOf(crop.width / width.toFloat(), crop.height / height.toFloat())
        val across = width * scale
        val down = height * scale
        val side = (across.coerceAtMost(down) * SHARE).roundToInt().coerceAtLeast(1)
        val centreX = crop.left + (crop.width - across) / 2 + across * x
        val centreY = crop.top + (crop.height - down) / 2 + down * y
        val left = (centreX - side / 2f).roundToInt().coerceIn(crop.left, crop.right - side)
        val top = (centreY - side / 2f).roundToInt().coerceIn(crop.top, crop.bottom - side)
        return Spot(left, top, left + side, top + side)
    }

    /**
     * From a point on the upright picture someone sees, top left 0,0, to the same point in the
     * camera's own unturned picture.
     */
    fun unturned(
        x: Float,
        y: Float,
        source: FrameSource,
        displayRotation: Int,
        shownWidth: Int,
        shownHeight: Int,
    ): Pair<Float, Float> {
        val turn = FrameGeometry.rotation(source.sensorOrientation, source.front, displayRotation)
        val map =
            FrameGeometry.cover(
                source.width,
                source.height,
                turn,
                shownWidth,
                shownHeight,
                source.front,
            )
        // Textures count up from the bottom.
        return map.x(x, 1f - y).coerceIn(0f, 1f) to (1f - map.y(x, 1f - y)).coerceIn(0f, 1f)
    }
}
