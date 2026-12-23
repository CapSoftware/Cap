package so.cap.mobile.features.analytics

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.drawscope.DrawScope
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
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import so.cap.kit.CapFormat
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit

internal class HeadlineText(val caption: String, val detail: String)

private class Readout(
    val digits: List<TextLayoutResult>,
    val caption: TextLayoutResult,
    val detail: TextLayoutResult,
)

private const val LONGEST_IN_FULL = 7
private const val NOT_YET = "–"
private val Settle = 10.dp

private fun TrendFormat.headline(value: Int?): String =
    if (value == null) NOT_YET
    else number(value).let { if (it.length > LONGEST_IN_FULL) CapFormat.count(value) else it }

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
                    numberStyle.copy(
                        color =
                            if (character == NOT_YET[0]) colors.mutedControl else colors.onCanvas
                    ),
                    maxLines = 1,
                )
            }
        }
        val number = format.headline(scene.total)
        val lines = if (density.fontScale > 1.2f) 2 else 1
        val slots =
            with(density) {
                (size * 1.04f).toDp() to
                    (CapType.reading.lineHeight.toDp() + CapType.bodyText.lineHeight.toDp()) * lines
            }
        Column(
            Modifier.height(slots.first + slots.second).graphicsLayer {
                alpha = if (state.held >= 0) 0f else 1f
                translationY = Settle.toPx() * (1f - state.settled)
            }
        ) {
            Canvas(Modifier.fillMaxWidth().height(slots.first)) {
                drawNumber(number.map(digit), this.size.height)
            }
            BasicText(
                text.caption,
                style = CapType.reading.copy(color = colors.onCanvas),
                maxLines = lines,
                overflow = TextOverflow.Ellipsis,
            )
            BasicText(
                text.detail,
                style = CapType.bodyText.copy(color = colors.onCanvasSecondary),
                maxLines = lines,
                overflow = TextOverflow.Ellipsis,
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
                                    format.detail(scene.range, scene.trend, index),
                                    CapType.bodyText.copy(color = colors.onCanvasSecondary),
                                    lines,
                                ),
                            )
                            .also { readouts[index] = it }
                    }
            val top = slots.first.toPx()
            drawNumber(readout.digits, top)
            drawText(readout.caption, topLeft = Offset(0f, top))
            drawText(
                readout.detail,
                topLeft = Offset(0f, top + readout.caption.size.height),
            )
        }
    }
}

private fun DrawScope.drawNumber(digits: List<TextLayoutResult>, height: Float) {
    var x = 0f
    for (digit in digits) {
        drawText(digit, topLeft = Offset(x, (height - digit.size.height) / 2))
        x += digit.size.width
    }
}

internal fun TrendFormat.sentence(scene: TrendScene, text: HeadlineText): String =
    listOf(scene.total?.let { "${number(it)} ${text.caption}" }.orEmpty(), text.detail)
        .filter { it.isNotEmpty() }
        .joinToString(". ")
