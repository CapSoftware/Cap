package so.cap.kit

import kotlin.math.min
import kotlin.math.roundToInt

data class CropSquare(val left: Int, val top: Int, val side: Int)

data class PhotoCrop(
    val width: Int,
    val height: Int,
    val centerX: Double = width / 2.0,
    val centerY: Double = height / 2.0,
    val zoom: Double = 1.0,
) {
    init {
        require(width > 0 && height > 0) { "A photo needs a size" }
    }

    val side: Double
        get() = min(width, height) / zoom

    val maxZoom: Double
        get() = (min(width, height) / SMALLEST_SIDE).coerceIn(1.0, FURTHEST_ZOOM)

    val square: CropSquare
        get() {
            val whole = side.roundToInt().coerceIn(1, min(width, height))
            return CropSquare(
                (centerX - whole / 2.0).roundToInt().coerceIn(0, width - whole),
                (centerY - whole / 2.0).roundToInt().coerceIn(0, height - whole),
                whole,
            )
        }

    fun held(): PhotoCrop {
        val kept = copy(zoom = zoom.coerceIn(1.0, maxZoom))
        val half = kept.side / 2
        return kept.copy(
            centerX = centerX.coerceIn(half, width - half),
            centerY = centerY.coerceIn(half, height - half),
        )
    }

    // Distances are measured in the crop frame, whose edge is `frame` long, from its middle.
    fun moved(
        dragX: Double,
        dragY: Double,
        factor: Double,
        focusX: Double,
        focusY: Double,
        frame: Double,
    ): PhotoCrop {
        val before = side / frame
        val next = (zoom * factor).coerceIn(1.0, maxZoom)
        val after = min(width, height) / next / frame
        return copy(
                centerX = centerX + (focusX - dragX) * before - focusX * after,
                centerY = centerY + (focusY - dragY) * before - focusY * after,
                zoom = next,
            )
            .held()
    }

    fun turned(): PhotoCrop =
        PhotoCrop(height, width, centerX = height - centerY, centerY = centerX, zoom = zoom)

    companion object {
        const val SMALLEST_SIDE = 160.0
        const val FURTHEST_ZOOM = 6.0
    }
}
