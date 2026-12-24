package so.cap.mobile.features.analytics

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.wrapContentHeight
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import so.cap.kit.CapFormat
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit

// What is counted apart, today so far, only shows where it fits beside the detail.
internal class HeadlineText(val caption: String, val detail: String, val apart: String = "") {
    val whole: String = listOf(detail, apart).filter { it.isNotEmpty() }.joinToString(". ")
}

private class Readout(
    val digits: List<TextLayoutResult>,
    val caption: TextLayoutResult,
    val detail: TextLayoutResult,
)

private const val LONGEST_IN_FULL = 7
private const val PATIENCE_MILLIS = 300
private val Settle = 10.dp
private val BesideGap = 16.dp

private fun TrendFormat.headline(value: Int): String =
    number(value).let { if (it.length > LONGEST_IN_FULL) CapFormat.count(value) else it }

// The number and its sentence are one statement: they are replaced together, in one frame, and
// settle into place while the line under them moves.
@Composable
internal fun Headline(
    text: HeadlineText,
    scene: TrendScene,
    state: TrendChartState,
    format: TrendFormat,
    modifier: Modifier = Modifier,
    size: TextUnit = 76.sp,
    isBeside: Boolean = false,
) {
    val colors = CapTheme.colors
    val density = LocalDensity.current
    val measurer = rememberTextMeasurer(cacheSize = 0)
    val sentence = format.sentence(scene, text)
    BoxWithConstraints(
        modifier.fillMaxWidth().clearAndSetSemantics {
            contentDescription = sentence
            heading()
        }
    ) {
        val width = constraints.maxWidth
        // The size never grows back, so a shorter number doesn't come in larger than the last.
        val widest = remember { mutableStateOf("") }
        val longest =
            format.headline(maxOf(scene.total ?: 0, scene.trend.largest)).let {
                if (it.length > widest.value.length) it else widest.value
            }
        SideEffect { widest.value = longest }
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
        val number = scene.total?.let(format::headline)
        val lines = if (density.fontScale > 1.2f) 2 else 1
        val slots =
            with(density) {
                (size * 1.04f).toDp() to
                    (CapType.reading.lineHeight.toDp() + CapType.bodyText.lineHeight.toDp()) * lines
            }
        // In a short window the sentence stands beside the number, which leaves the height to the
        // chart. The room for the number doesn't change with it, so the sentence stays put.
        val counting = stringResource(R.string.analytics_counting)
        val besideStart =
            if (!isBeside) 0
            else
                remember(longest.takeIf { number != null }, numberStyle, density) {
                    val first =
                        if (number != null) measurer.measure(longest, numberStyle, maxLines = 1)
                        else measurer.measure(counting, countingStyle(size), maxLines = 1)
                    first.size.width + with(density) { BesideGap.roundToPx() }
                }
        val textWidth = (width - besideStart).coerceAtLeast(0)
        val height = if (isBeside) maxOf(slots.first, slots.second) else slots.first + slots.second
        val numberHeight = if (isBeside) height else slots.first
        val detailStyle = CapType.bodyText.copy(color = colors.onCanvasSecondary)
        val detail =
            remember(text, textWidth, density, lines) {
                val whole =
                    measurer.measure(
                        text.whole,
                        detailStyle,
                        maxLines = lines,
                        constraints = Constraints(maxWidth = textWidth),
                    )
                if (whole.hasVisualOverflow) text.detail else text.whole
            }
        Box(
            Modifier.height(height).graphicsLayer {
                alpha = if (state.held >= 0) 0f else 1f
                translationY = Settle.toPx() * (1f - state.settled)
            }
        ) {
            if (number == null) Counting(counting, size, numberHeight, isBeside)
            else {
                Canvas(Modifier.fillMaxWidth().height(numberHeight)) {
                    drawNumber(number.map(digit), this.size.height)
                }
            }
            Column(
                with(density) {
                    Modifier.padding(
                            start = besideStart.toDp(),
                            top = if (isBeside) 0.dp else slots.first,
                        )
                        .fillMaxHeight()
                },
                verticalArrangement = if (isBeside) Arrangement.Center else Arrangement.Top,
            ) {
                BasicText(
                    text.caption,
                    style = CapType.reading.copy(color = colors.onCanvas),
                    maxLines = lines,
                    overflow = TextOverflow.Ellipsis,
                )
                if (detail.isNotEmpty()) {
                    BasicText(
                        detail,
                        style = detailStyle,
                        maxLines = lines,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }
        val readouts =
            remember(scene, textWidth, numberStyle, format, colors) {
                arrayOfNulls<Readout>(scene.trend.points.size)
            }
        Canvas(Modifier.matchParentSize()) {
            val index = state.held
            val point = scene.trend.points.getOrNull(index) ?: return@Canvas
            val readout =
                readouts[index]
                    ?: run {
                        val bounds = Constraints(maxWidth = textWidth)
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
                                    format.detail(
                                        scene.range,
                                        scene.trend,
                                        scene.window.total,
                                        index,
                                    ),
                                    CapType.bodyText.copy(color = colors.onCanvasSecondary),
                                    lines,
                                ),
                            )
                            .also { readouts[index] = it }
                    }
            val left = besideStart.toFloat()
            val top = if (isBeside) (height - slots.second).toPx() / 2 else slots.first.toPx()
            drawNumber(readout.digits, numberHeight.toPx())
            drawText(readout.caption, topLeft = Offset(left, top))
            drawText(
                readout.detail,
                topLeft = Offset(left, top + readout.caption.size.height),
            )
        }
    }
}

// Reads on into the caption under it. Numbers that come at once never show it.
@Composable
private fun Counting(text: String, size: TextUnit, height: Dp, isBeside: Boolean) {
    val presence = remember { Animatable(0f) }
    LaunchedEffect(presence) {
        presence.animateTo(1f, tween(CapMotion.IMAGE_FADE_MILLIS, delayMillis = PATIENCE_MILLIS))
    }
    BasicText(
        text,
        modifier =
            Modifier.graphicsLayer { alpha = presence.value }
                .height(height)
                .wrapContentHeight(if (isBeside) Alignment.CenterVertically else Alignment.Bottom),
        style = countingStyle(size).copy(color = CapTheme.colors.onCanvasSecondary),
        maxLines = 1,
        softWrap = false,
    )
}

private const val COUNTING_SCALE = 0.5f

private fun countingStyle(size: TextUnit): TextStyle =
    CapType.libraryTitle.copy(
        fontSize = size * COUNTING_SCALE,
        lineHeight = size * COUNTING_SCALE * 1.2f,
    )

private fun DrawScope.drawNumber(digits: List<TextLayoutResult>, height: Float) {
    var x = 0f
    for (digit in digits) {
        drawText(digit, topLeft = Offset(x, (height - digit.size.height) / 2))
        x += digit.size.width
    }
}

internal fun TrendFormat.sentence(scene: TrendScene, text: HeadlineText): String =
    listOf(scene.total?.let { "${number(it)} ${text.caption}" }.orEmpty(), text.whole)
        .filter { it.isNotEmpty() }
        .joinToString(". ")
