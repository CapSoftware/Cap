package so.cap.mobile.services.overlay

import android.content.Context
import android.content.res.Configuration
import android.graphics.Typeface
import android.util.TypedValue
import so.cap.mobile.R

internal class OverlayStyle(private val context: Context) {
    val density = context.resources.displayMetrics.density
    val clockFont: Typeface = context.resources.getFont(R.font.instrument_sans_medium)
    val labelFont: Typeface = context.resources.getFont(R.font.geist_medium)
    private val night
        get() =
            context.resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK ==
                Configuration.UI_MODE_NIGHT_YES

    val surface
        get() = if (night) 0xFF141922.toInt() else 0xFFFFFFFF.toInt()

    val ink
        get() = if (night) 0xFFF3F6FB.toInt() else 0xFF0A0C10.toInt()

    val secondary
        get() = if (night) 0xFFAFBBD0.toInt() else 0xFF5B6472.toInt()

    val hairline
        get() = if (night) 0x33AFBBD0 else 0x240A0C10

    val accent
        get() = if (night) 0xFFADC9FF.toInt() else 0xFF326CE2.toInt()

    val onInk
        get() = surface

    val textScale
        get() = context.resources.configuration.fontScale

    fun dp(value: Int): Int = (value * density + 0.5f).toInt()

    fun dp(value: Float): Float = value * density

    fun sp(value: Float): Float {
        val metrics = context.resources.displayMetrics
        val scaled = TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_SP, value, metrics)
        return scaled.coerceAtMost(value * density * LARGEST_TEXT)
    }

    companion object {
        const val TIME = 0xFFFF345C.toInt()
        private const val LARGEST_TEXT = 1.3f
    }
}
