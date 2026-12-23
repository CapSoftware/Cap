package so.cap.mobile.features.analytics

import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.layout.boundsInParent
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.dp
import kotlin.math.abs
import kotlin.math.roundToInt
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.rememberCapHaptics

@Composable
internal fun <T> WordTabs(
    options: List<T>,
    selected: T,
    onSelect: (T) -> Unit,
    label: @Composable (T) -> String,
    modifier: Modifier = Modifier,
) {
    val colors = CapTheme.colors
    val haptics = rememberCapHaptics()
    val index = options.indexOf(selected).coerceAtLeast(0)
    val position = remember { Animatable(index.toFloat()) }
    val words = remember(options.size) { mutableStateListOf(*Array(options.size) { Rect.Zero }) }
    LaunchedEffect(index) { position.animateTo(index.toFloat(), CapMotion.snappy()) }
    val labels = options.map { label(it) }
    val measurer = rememberTextMeasurer(cacheSize = 0)
    val density = LocalDensity.current
    BoxWithConstraints(modifier) {
        val room = constraints.maxWidth
        val fit =
            remember(labels, room, density) {
                fun width(size: Float) = labels.sumOf {
                    measurer.measure(it, CapType.control.sized(size)).size.width
                }
                with(density) {
                    TabFit.of(labels.size, room, 24.dp.roundToPx(), 14.dp.roundToPx(), ::width)
                }
            }
        val style = CapType.control.sized(fit.size)
        val scroll = rememberScrollState()
        if (fit.scrolls) {
            LaunchedEffect(index, room) {
                val word = words[index]
                if (word.width > 0f) {
                    scroll.animateScrollTo(
                        (word.center.x - room / 2).roundToInt(),
                        CapMotion.smooth(),
                    )
                }
            }
        }
        Row(
            Modifier.then(if (fit.scrolls) Modifier.fadingSides(scroll) else Modifier)
                .horizontalScroll(scroll)
                .drawBehind {
                    val left = position.value.toInt().coerceIn(words.indices)
                    val right = (left + 1).coerceAtMost(words.lastIndex)
                    val part = position.value - left
                    val from = words[left]
                    val to = words[right]
                    val start = from.left + (to.left - from.left) * part
                    val width = from.width + (to.width - from.width) * part
                    val thickness = 2.dp.toPx()
                    drawRoundRect(
                        colors.onCanvas,
                        Offset(start, size.height - 8.dp.toPx()),
                        Size(width, thickness),
                        CornerRadius(thickness / 2),
                    )
                }
                .selectableGroup(),
            horizontalArrangement = Arrangement.spacedBy(with(density) { fit.gap.toDp() }),
        ) {
            options.forEachIndexed { place, option ->
                Box(
                    Modifier.onPlaced { words[place] = it.boundsInParent() }
                        .heightIn(min = CapTheme.touchTarget)
                        .widthIn(min = 32.dp)
                        .selectable(
                            selected = place == index,
                            interactionSource = remember { MutableInteractionSource() },
                            indication = null,
                            role = Role.Tab,
                        ) {
                            if (place != index) {
                                haptics.detent()
                                onSelect(option)
                            }
                        },
                    contentAlignment = Alignment.CenterStart,
                ) {
                    BasicText(
                        labels[place],
                        style = style,
                        maxLines = 1,
                        color = {
                            val near = 1f - abs(position.value - place).coerceIn(0f, 1f)
                            lerp(colors.onCanvasSecondary, colors.onCanvas, near)
                        },
                    )
                }
            }
        }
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

private fun TextStyle.sized(size: Float) = copy(fontSize = fontSize * size)

private fun Modifier.fadingSides(scroll: ScrollState): Modifier = graphicsLayer {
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
