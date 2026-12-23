package so.cap.mobile.designsystem

import android.graphics.BlurMaskFilter
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.graphics.Paint
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.drawOutline
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.nativePaint
import androidx.compose.ui.graphics.shadow.Shadow
import androidx.compose.ui.platform.LocalDensity

/**
 * The same shadow as `dropShadow`, for something whose size or corners animate. `dropShadow` paints
 * every new size into a bitmap on the main thread and keeps them all for as long as the window
 * lives. This one is blurred by the GPU as it is drawn and keeps nothing.
 */
@Composable
fun Modifier.movingShadow(shape: Shape, shadow: Shadow): Modifier {
    val density = LocalDensity.current
    val paint =
        remember(shadow, density) {
            Paint().apply {
                color = shadow.color
                alpha = shadow.alpha
                nativePaint.maskFilter =
                    BlurMaskFilter(
                        with(density) { shadow.radius.toPx() },
                        BlurMaskFilter.Blur.NORMAL,
                    )
            }
        }
    return drawBehind {
        val outline = shape.createOutline(size, layoutDirection, this)
        translate(shadow.offset.x.toPx(), shadow.offset.y.toPx()) {
            drawIntoCanvas { it.drawOutline(outline, paint) }
        }
    }
}
