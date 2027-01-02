package so.cap.mobile.features.record

import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.layout.Box
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.ClipOp
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.clipPath
import androidx.compose.ui.graphics.layer.drawLayer
import androidx.compose.ui.graphics.rememberGraphicsLayer
import androidx.compose.ui.unit.IntSize
import kotlin.math.hypot
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme

/**
 * Night opens out of the dial when a recording starts, and closes back into it when it ends. The
 * old colours are a single picture, so only a circle moves and nothing underneath is drawn twice.
 */
@Composable
internal fun RecorderNight(
    dark: Boolean,
    still: Boolean,
    centre: () -> Offset?,
    content: @Composable () -> Unit,
) {
    val layer = rememberGraphicsLayer()
    var shown by remember { mutableStateOf(dark) }
    var before by remember { mutableStateOf<ImageBitmap?>(null) }
    val open = remember { Animatable(1f) }
    val edge = remember { Path() }
    LaunchedEffect(dark) {
        if (dark == shown) return@LaunchedEffect
        if (!still && layer.size != IntSize.Zero) {
            before = layer.toImageBitmap()
            open.snapTo(0f)
        }
        shown = dark
        open.animateTo(1f, CapMotion.gentle())
        before = null
    }
    CapTheme(darkTheme = shown) {
        Box(
            Modifier.drawWithContent {
                layer.record { this@drawWithContent.drawContent() }
                drawLayer(layer)
                val old = before ?: return@drawWithContent
                val middle = centre() ?: center
                val reach =
                    hypot(
                        maxOf(middle.x, size.width - middle.x),
                        maxOf(middle.y, size.height - middle.y),
                    )
                val radius = reach * if (shown) open.value else 1f - open.value
                edge.reset()
                edge.addOval(Rect(middle, radius.coerceAtLeast(0f)))
                clipPath(edge, if (shown) ClipOp.Difference else ClipOp.Intersect) {
                    drawImage(old)
                }
            }
        ) {
            content()
        }
    }
}
