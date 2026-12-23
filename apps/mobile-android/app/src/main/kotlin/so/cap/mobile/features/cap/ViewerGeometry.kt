package so.cap.mobile.features.cap

import androidx.compose.ui.geometry.Rect

/**
 * Where everything on the Cap page sits, in pixels. The page has one header, which is either open
 * with the whole video or shrunk to a strip, and the conversation starts where the header ends.
 */
internal data class ViewerGeometry(
    val width: Float,
    val height: Float,
    val top: Float,
    val bottom: Float,
    val aspect: Float,
    val bar: Float,
    val timeline: Float,
    val strip: Float,
    val stripInset: Float,
    val stripPictureWidth: Float,
    val stripPictureHeight: Float,
    val room: Float,
    val smallestStage: Float,
    val feedWidth: Float = 0f,
) {
    val isBeside: Boolean
        get() = feedWidth > 0f

    val stageWidth: Float
        get() = width - feedWidth

    val stageHeight: Float
        get() {
            val space = height - top - bottom - bar - timeline - if (isBeside) 0f else room
            return (stageWidth / aspect).coerceAtMost(space.coerceAtLeast(smallestStage))
        }

    val stageTop: Float
        get() {
            val start = top + bar
            if (!isBeside) return start
            val spare = height - bottom - start - stageHeight - timeline
            return start + (spare / 2f - bar / 2f).coerceAtLeast(0f)
        }

    val openHeight: Float
        get() = if (isBeside) height else stageTop + stageHeight + timeline

    val shrunkHeight: Float
        get() = if (isBeside) height else top + strip

    val range: Float
        get() = (openHeight - shrunkHeight).coerceAtLeast(0f)

    fun headerHeight(shrunk: Float): Float = openHeight - range * shrunk

    fun openPicture(): Rect =
        fitted(aspect, stageWidth, stageHeight).translate(0f, stageTop)

    fun stripPicture(rightToLeft: Boolean): Rect {
        val box = fitted(aspect, stripPictureWidth, stripPictureHeight)
        val left = if (rightToLeft) width - stripInset - stripPictureWidth else stripInset
        return box.translate(left, top + (strip - stripPictureHeight) / 2f)
    }

    companion object {
        fun fitted(aspect: Float, width: Float, height: Float): Rect {
            val fittedWidth = minOf(width, height * aspect)
            val fittedHeight = fittedWidth / aspect
            val left = (width - fittedWidth) / 2f
            val top = (height - fittedHeight) / 2f
            return Rect(left, top, left + fittedWidth, top + fittedHeight)
        }

        fun besideWidth(width: Float, height: Float, density: Float): Float {
            val wide = width >= 720f * density || (width > height && width >= 560f * density)
            if (!wide) return 0f
            return (width * 0.38f).coerceIn(300f * density, 440f * density)
        }
    }
}
