package so.cap.mobile.designsystem

import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.layout.positionInParent
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import kotlin.math.abs
import kotlin.math.floor

@Composable
fun CapTabs(
    options: List<String>,
    selectedIndex: Int,
    onSelect: (Int) -> Unit,
    modifier: Modifier = Modifier,
    trailing: @Composable () -> Unit = {},
) {
    val colors = CapTheme.colors
    val haptics = rememberCapHaptics()
    val position = remember { Animatable(selectedIndex.toFloat()) }
    val spans = remember { mutableStateMapOf<Int, Pair<Float, Float>>() }
    LaunchedEffect(selectedIndex) {
        position.animateTo(selectedIndex.toFloat(), CapMotion.snappy())
    }
    Box(modifier.fillMaxWidth()) {
        CapHairline(Modifier.align(Alignment.BottomCenter))
        Row(verticalAlignment = Alignment.CenterVertically) {
            BoxWithConstraints(Modifier.weight(1f)) {
                val room = constraints.maxWidth
                val fit =
                    rememberTabFit(options, room, minWidth = CapTheme.touchTarget)
                val style = CapType.control.sized(fit.size)
                val scroll = rememberScrollState()
                ShowChosenTab(fit, selectedIndex, room, scroll) {
                    spans[selectedIndex]?.let { (left, width) -> left + width / 2f }
                }
                Row(
                    modifier =
                        Modifier.then(if (fit.scrolls) Modifier.fadingSides(scroll) else Modifier)
                            .horizontalScroll(scroll)
                            .drawBehind {
                                val at = position.value.coerceIn(0f, options.lastIndex.toFloat())
                                val from = spans[floor(at).toInt()] ?: return@drawBehind
                                val to = spans[floor(at).toInt() + 1] ?: from
                                val part = at - floor(at)
                                val left = from.first + (to.first - from.first) * part
                                val width = from.second + (to.second - from.second) * part
                                val stroke = 2.dp.toPx()
                                drawRoundRect(
                                    colors.onCanvas,
                                    Offset(left, size.height - stroke),
                                    Size(width, stroke),
                                    CornerRadius(stroke / 2),
                                )
                            }
                            .selectableGroup(),
                    horizontalArrangement =
                        Arrangement.spacedBy(with(LocalDensity.current) { fit.gap.toDp() }),
                ) {
                    options.forEachIndexed { index, label ->
                        Box(
                            modifier =
                                Modifier.onPlaced {
                                        spans[index] =
                                            it.positionInParent().x to it.size.width.toFloat()
                                    }
                                    .defaultMinSize(
                                        minWidth = CapTheme.touchTarget,
                                        minHeight = CapTheme.touchTarget,
                                    )
                                    .selectable(
                                        selected = index == selectedIndex,
                                        role = Role.Tab,
                                        onClick = {
                                            if (index != selectedIndex) haptics.detent()
                                            onSelect(index)
                                        },
                                    ),
                            contentAlignment = Alignment.Center,
                        ) {
                            BasicText(
                                text = label,
                                style = style,
                                maxLines = 1,
                                color = {
                                    val near = 1f - abs(position.value - index).coerceIn(0f, 1f)
                                    lerp(colors.onCanvasSecondary, colors.onCanvas, near)
                                },
                            )
                        }
                    }
                }
            }
            trailing()
        }
    }
}
