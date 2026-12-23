package so.cap.mobile.features.analytics

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.sp
import so.cap.kit.CapFormat
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit

internal class HeadlineText(val count: Int, val caption: String, val detail: String)

private class Readout(
    val number: TextLayoutResult,
    val caption: TextLayoutResult,
    val detail: TextLayoutResult,
)

private const val LONGEST_IN_FULL = 7

private fun TrendFormat.headline(value: Int): String =
    number(value).let { if (it.length > LONGEST_IN_FULL) CapFormat.count(value) else it }

@Composable
internal fun Headline(
    text: HeadlineText,
    scene: TrendScene,
    state: TrendChartState,
    format: TrendFormat,
    isPending: Boolean,
    modifier: Modifier = Modifier,
    size: TextUnit = 76.sp,
) {
    val colors = CapTheme.colors
    val density = LocalDensity.current
    val measurer = rememberTextMeasurer(cacheSize = 0)
    val sentence =
        listOf("${format.number(text.count)} ${text.caption}", text.detail)
            .filter { it.isNotEmpty() }
            .joinToString(". ")
    BoxWithConstraints(
        modifier.fillMaxWidth().clearAndSetSemantics {
            contentDescription = sentence
            heading()
        }
    ) {
        val width = constraints.maxWidth
        val longest = format.headline(maxOf(text.count, scene.trend.largest))
        val numberStyle =
            remember(longest, width, size, density) {
                val style =
                    CapType.libraryTitle
                        .monospacedDigit()
                        .copy(fontSize = size, lineHeight = size * 1.08f)
                val needed = measurer.measure(longest, style, maxLines = 1).size.width
                if (needed <= width) style
                else style.copy(fontSize = size * (width * 0.98f / needed))
            }
        val lines = if (density.fontScale > 1.2f) 2 else 1
        val slots =
            with(density) {
                Triple(
                    (size * 1.08f).toDp(),
                    (CapType.reading.lineHeight * lines).toDp(),
                    (CapType.bodyText.lineHeight * lines).toDp(),
                )
            }
        Column(
            Modifier.graphicsLayer {
                alpha = if (state.held >= 0) 0f else if (isPending) 0.4f else 1f
            }
        ) {
            Box(Modifier.height(slots.first), contentAlignment = Alignment.CenterStart) {
                RollingNumber(format.headline(text.count), text.count, numberStyle)
            }
            ChangingLine(
                text.caption,
                CapType.reading.copy(color = colors.onCanvas),
                lines,
                Modifier.height(slots.second),
            )
            ChangingLine(
                text.detail,
                CapType.bodyText.copy(color = colors.onCanvasSecondary),
                lines,
                Modifier.height(slots.third),
            )
        }
        val readouts =
            remember(scene, width, numberStyle, format, colors) {
                arrayOfNulls<Readout>(scene.trend.points.size)
            }
        Canvas(Modifier.matchParentSize()) {
            val index = state.held
            val point = scene.trend.points.getOrNull(index) ?: return@Canvas
            val readout =
                readouts[index]
                    ?: run {
                        val bounds = Constraints(maxWidth = width)
                        fun measure(value: String, style: TextStyle, maxLines: Int) =
                            measurer.measure(
                                value,
                                style,
                                overflow = TextOverflow.Ellipsis,
                                maxLines = maxLines,
                                constraints = bounds,
                            )
                        val moment = format.moment(scene.range, point)
                        Readout(
                                measure(
                                    format.headline(point.value),
                                    numberStyle.copy(color = colors.onCanvas),
                                    1,
                                ),
                                measure(
                                    format.caption(scene.metric, point.value, moment),
                                    CapType.reading.copy(color = colors.onCanvas),
                                    lines,
                                ),
                                measure(
                                    format.detail(scene.trend, index),
                                    CapType.bodyText.copy(color = colors.onCanvasSecondary),
                                    lines,
                                ),
                            )
                            .also { readouts[index] = it }
                    }
            val number = slots.first.toPx()
            drawText(
                readout.number,
                topLeft = Offset(0f, (number - readout.number.size.height) / 2),
            )
            drawText(readout.caption, topLeft = Offset(0f, number))
            drawText(readout.detail, topLeft = Offset(0f, number + slots.second.toPx()))
        }
    }
}

@Composable
private fun RollingNumber(text: String, value: Int, style: TextStyle) {
    Row {
        text.forEachIndexed { index, _ ->
            key(text.length - index) {
                AnimatedContent(
                    targetState = value to text[index],
                    transitionSpec = {
                        val direction = if (targetState.first >= initialState.first) 1 else -1
                        (slideInVertically(CapMotion.smooth()) { it / 3 * direction } +
                            fadeIn(CapMotion.fade())) togetherWith
                            (slideOutVertically(CapMotion.smooth()) { -it / 3 * direction } +
                                fadeOut(CapMotion.fade())) using
                            null
                    },
                    contentKey = { it.second },
                    label = "digit",
                ) { (_, digit) ->
                    Text(
                        digit.toString(),
                        style = style,
                        color = CapTheme.colors.onCanvas,
                        maxLines = 1,
                    )
                }
            }
        }
    }
}

@Composable
private fun ChangingLine(text: String, style: TextStyle, lines: Int, modifier: Modifier) {
    AnimatedContent(
        targetState = text,
        modifier = modifier,
        transitionSpec = {
            fadeIn(tween(140, delayMillis = 70)) togetherWith fadeOut(tween(70)) using null
        },
        label = "line",
    ) { value ->
        Text(value, style = style, maxLines = lines, overflow = TextOverflow.Ellipsis)
    }
}
