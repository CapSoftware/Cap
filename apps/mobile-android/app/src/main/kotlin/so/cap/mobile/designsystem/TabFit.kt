package so.cap.mobile.designsystem

import androidx.compose.foundation.ScrollState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt

@Composable
internal fun rememberTabFit(
    labels: List<String>,
    room: Int,
    minWidth: Dp,
    gap: Dp = 24.dp,
    tightGap: Dp = 14.dp,
): TabFit {
    val measurer = rememberTextMeasurer(cacheSize = 0)
    val density = LocalDensity.current
    return remember(labels, room, density) {
        with(density) {
            TabFit.of(labels.size, room, gap.roundToPx(), tightGap.roundToPx()) { size ->
                labels.sumOf {
                    maxOf(
                        measurer.measure(it, CapType.control.sized(size)).size.width,
                        minWidth.roundToPx(),
                    )
                }
            }
        }
    }
}

/** Brings the chosen tab to the middle when they don't all fit. */
@Composable
internal fun ShowChosenTab(
    fit: TabFit,
    index: Int,
    room: Int,
    scroll: ScrollState,
    center: () -> Float?,
) {
    if (!fit.scrolls) return
    LaunchedEffect(index, room) {
        val middle = center() ?: return@LaunchedEffect
        scroll.animateScrollTo((middle - room / 2).roundToInt(), CapMotion.smooth())
    }
}

// Large text first closes the gaps, then gives up to a seventh of its size, so every tab stays
// in view. Past that the tabs scroll and fade at the side where there are more.
internal class TabFit(val size: Float, val gap: Int, val scrolls: Boolean) {
    companion object {
        private val sizes = listOf(1f, 0.97f, 0.94f, 0.91f, 0.88f, 0.86f)

        // Android scales large text by a curve, so each size is measured, not worked out.
        fun of(count: Int, room: Int, gap: Int, tightGap: Int, width: (Float) -> Int): TabFit {
            val gaps = (count - 1).coerceAtLeast(1)
            for (size in sizes) {
                val left = (room - width(size)) / gaps
                if (left >= tightGap) return TabFit(size, minOf(gap, left), false)
            }
            return TabFit(1f, gap, true)
        }
    }
}

internal fun TextStyle.sized(size: Float) = copy(fontSize = fontSize * size)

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
