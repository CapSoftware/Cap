package so.cap.mobile.features.analytics

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.ContentTransform
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.clipRect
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
    val digits: List<TextLayoutResult>,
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
        val digits = remember(numberStyle, colors) { mutableMapOf<Char, TextLayoutResult>() }
        val digit = { character: Char ->
            digits.getOrPut(character) {
                measurer.measure(
                    character.toString(),
                    numberStyle.copy(color = colors.onCanvas),
                    maxLines = 1,
                )
            }
        }
        val lines = if (density.fontScale > 1.2f) 2 else 1
        val slots =
            with(density) {
                (size * 1.04f).toDp() to
                    (CapType.reading.lineHeight.toDp() + CapType.bodyText.lineHeight.toDp()) * lines
            }
        Column(
            Modifier.height(slots.first + slots.second).graphicsLayer {
                alpha = if (state.held >= 0) 0f else if (isPending) 0.4f else 1f
            }
        ) {
            RollingNumber(
                format.headline(text.count),
                text.count,
                digit,
                Modifier.fillMaxWidth().height(slots.first),
            )
            ChangingLine(
                text.caption,
                CapType.reading.copy(color = colors.onCanvas),
                lines,
            )
            ChangingLine(
                text.detail,
                CapType.bodyText.copy(color = colors.onCanvasSecondary),
                lines,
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
                                format.headline(point.value).map(digit),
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
            drawNumber(readout.digits, height = number)
            drawText(readout.caption, topLeft = Offset(0f, number))
            drawText(
                readout.detail,
                topLeft = Offset(0f, number + readout.caption.size.height),
            )
        }
    }
}

private fun lineChange() =
    ContentTransform(
        fadeIn(tween(140, delayMillis = 50)),
        fadeOut(tween(60)),
        sizeTransform = null,
    )

private class Roll(var from: String, var to: String, var value: Int) {
    var isRising = true
}

@Composable
private fun RollingNumber(
    text: String,
    value: Int,
    digit: (Char) -> TextLayoutResult,
    modifier: Modifier,
) {
    val roll = remember { Roll(text, text, value) }
    val progress = remember { Animatable(1f) }
    LaunchedEffect(text) {
        if (text == roll.to) return@LaunchedEffect
        roll.from = roll.to
        roll.to = text
        roll.isRising = value >= roll.value
        roll.value = value
        progress.snapTo(0f)
        progress.animateTo(1f, CapMotion.smooth())
    }
    Canvas(modifier) {
        val part = progress.value
        val from = roll.from.map(digit)
        val to = roll.to.map(digit)
        when {
            part == 1f -> drawNumber(to)
            from.size != to.size -> {
                drawNumber(from, alpha = (1f - part / 0.3f).coerceIn(0f, 1f))
                drawNumber(to, alpha = ((part - 0.3f) / 0.7f).coerceIn(0f, 1f))
            }
            else -> {
                val travel = if (roll.isRising) size.height else -size.height
                clipRect {
                    drawNumber(from, top = { if (from[it] === to[it]) 0f else -travel * part })
                    drawNumber(to, top = { if (from[it] === to[it]) 0f else travel * (1f - part) })
                }
            }
        }
    }
}

private fun DrawScope.drawNumber(
    digits: List<TextLayoutResult>,
    height: Float = size.height,
    alpha: Float = 1f,
    top: (Int) -> Float = { 0f },
) {
    if (alpha <= 0f) return
    var x = 0f
    digits.forEachIndexed { index, digit ->
        drawText(
            digit,
            topLeft = Offset(x, (height - digit.size.height) / 2 + top(index)),
            alpha = alpha,
        )
        x += digit.size.width
    }
}

@Composable
private fun ChangingLine(text: String, style: TextStyle, lines: Int) {
    AnimatedContent(
        targetState = text,
        transitionSpec = { lineChange() },
        label = "line",
    ) { value ->
        BasicText(value, style = style, maxLines = lines, overflow = TextOverflow.Ellipsis)
    }
}
