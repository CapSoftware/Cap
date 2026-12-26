package so.cap.mobile.features.screenshot

import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.rememberScrollState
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
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.toSize
import kotlin.math.min

/** A row that may be wider than the screen. A side with more on it fades, so nothing is cut. */
@Composable
fun Modifier.sideways(scroll: ScrollState = rememberScrollState()): Modifier {
    return graphicsLayer {
            compositingStrategy =
                if (scroll.maxValue > 0) CompositingStrategy.Offscreen else CompositingStrategy.Auto
        }
        .drawWithContent {
            drawContent()
            if (scroll.maxValue == 0) return@drawWithContent
            val reach = FADE.toPx()
            fun fade(from: Float, hidden: Int, inwards: Float) {
                val depth = min(reach, hidden.toFloat())
                if (depth <= 0f) return
                val to = from + inwards * depth
                drawRect(
                    Brush.horizontalGradient(
                        listOf(Color.Transparent, Color.Black),
                        startX = from,
                        endX = to,
                    ),
                    Offset(min(from, to), 0f),
                    Size(depth, size.height),
                    blendMode = BlendMode.DstIn,
                )
            }
            fade(0f, scroll.value, 1f)
            fade(size.width, scroll.maxValue - scroll.value, -1f)
        }
        .horizontalScroll(scroll)
}

/**
 * Keeps the chosen item of [row] clear of the fade, with the start of its neighbour showing. Where
 * the row fits it asks for nothing, as the page around it would move instead.
 */
@Composable
fun Modifier.inView(chosen: Boolean, row: ScrollState): Modifier {
    val view = remember { BringIntoViewRequester() }
    var size by remember { mutableStateOf(Size.Zero) }
    val room = with(LocalDensity.current) { (FADE * 1.5f).toPx() }
    if (chosen && size != Size.Zero && row.maxValue > 0)
        LaunchedEffect(size) {
            view.bringIntoView(Rect(-room, 0f, size.width + room, size.height))
        }
    return bringIntoViewRequester(view).onSizeChanged { size = it.toSize() }
}

private val FADE = 28.dp
