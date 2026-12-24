package so.cap.mobile.features.launch

import android.graphics.Canvas
import android.graphics.ColorFilter
import android.graphics.LinearGradient
import android.graphics.Matrix
import android.graphics.Paint
import android.graphics.PixelFormat
import android.graphics.Shader
import android.graphics.drawable.Drawable
import androidx.annotation.ColorInt
import androidx.core.graphics.ColorUtils
import kotlin.math.roundToInt

/**
 * The splash's ground as it rises off the page with the ring. The page shows only below the ring,
 * so no word is ever seen through it.
 */
internal class LaunchGround(@ColorInt color: Int, private val softness: Float) : Drawable() {
    private val solid = Paint().apply { this.color = color }
    private val fall =
        LinearGradient(
            0f,
            0f,
            0f,
            softness,
            color,
            ColorUtils.setAlphaComponent(color, 0),
            Shader.TileMode.CLAMP,
        )
    private val soft = Paint().apply { shader = fall }
    private val place = Matrix()
    private var edge = Float.MAX_VALUE

    /**
     * What lies under an opaque ground is never drawn, so the page would be drawn for the first
     * time just as the ring sets off. One step short of opaque looks the same and has it ready by
     * then.
     */
    fun letThePageDraw() = raise(edge, shown = 254f / 255f)

    /** Clears everything more than [softness] below [edge], and thins what is left to [shown]. */
    fun raise(edge: Float, shown: Float) {
        this.edge = edge
        val alpha = (shown.coerceAtLeast(0f) * 255).roundToInt()
        solid.alpha = alpha
        soft.alpha = alpha
        invalidateSelf()
    }

    override fun draw(canvas: Canvas) {
        val width = bounds.width().toFloat()
        canvas.drawRect(0f, 0f, width, minOf(edge, bounds.height().toFloat()), solid)
        if (edge >= bounds.height()) return
        place.setTranslate(0f, edge)
        fall.setLocalMatrix(place)
        canvas.drawRect(0f, edge, width, edge + softness, soft)
    }

    override fun setAlpha(alpha: Int) = raise(edge, alpha / 255f)

    override fun setColorFilter(filter: ColorFilter?) = Unit

    @Deprecated("Deprecated in Java") override fun getOpacity() = PixelFormat.TRANSLUCENT
}
