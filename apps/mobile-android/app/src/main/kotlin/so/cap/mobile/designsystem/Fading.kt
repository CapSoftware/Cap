package so.cap.mobile.designsystem

import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.unit.dp

internal fun Modifier.fadingSides(scroll: ScrollState): Modifier = graphicsLayer {
    compositingStrategy = CompositingStrategy.Offscreen
}
    .drawWithContent {
        drawContent()
        val reach = 40.dp.toPx()
        val shown = listOf(Color.Transparent, Color.Black)
        if (scroll.canScrollBackward) {
            drawRect(
                Brush.horizontalGradient(shown, 0f, reach),
                size = Size(reach, size.height),
                blendMode = BlendMode.DstIn,
            )
        }
        if (scroll.canScrollForward) {
            val start = size.width - reach
            drawRect(
                Brush.horizontalGradient(shown.reversed(), start, size.width),
                topLeft = Offset(start, 0f),
                size = Size(reach, size.height),
                blendMode = BlendMode.DstIn,
            )
        }
    }

/** Text that scrolls up under a heading or a handle fades before it instead of being cut there. */
internal fun Modifier.fadingTop(scroll: ScrollState): Modifier = fadingTop { scroll.value }

internal fun Modifier.fadingTop(list: LazyListState): Modifier = fadingTop {
    if (list.firstVisibleItemIndex > 0) Int.MAX_VALUE else list.firstVisibleItemScrollOffset
}

private fun Modifier.fadingTop(passed: () -> Int): Modifier = graphicsLayer {
    compositingStrategy =
        if (passed() > 0) CompositingStrategy.Offscreen else CompositingStrategy.Auto
}
    .drawWithContent {
        drawContent()
        val reach = 24.dp.toPx()
        val gone = (passed() / reach).coerceIn(0f, 1f)
        if (gone > 0f) {
            drawRect(
                Brush.verticalGradient(
                    listOf(Color.Black.copy(alpha = 1f - gone), Color.Black),
                    0f,
                    reach,
                ),
                size = Size(size.width, reach),
                blendMode = BlendMode.DstIn,
            )
        }
    }
