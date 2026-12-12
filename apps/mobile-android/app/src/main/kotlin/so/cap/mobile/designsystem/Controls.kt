package so.cap.mobile.designsystem

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.requiredSize
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.setProgress
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt

@Composable
fun CapSwitch(
    checked: Boolean,
    onCheckedChange: (Boolean) -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    contentDescription: String? = null,
) {
    val interactionSource = remember { MutableInteractionSource() }
    val pressed by interactionSource.collectIsPressedAsState()
    val focused by interactionSource.collectIsFocusedAsState()
    Box(
        modifier =
            modifier
                .size(CapTheme.touchTarget)
                .toggleable(
                    value = checked,
                    interactionSource = interactionSource,
                    indication = null,
                    enabled = enabled,
                    role = Role.Switch,
                    onValueChange = onCheckedChange,
                )
                .semantics {
                    if (contentDescription != null) this.contentDescription = contentDescription
                },
        contentAlignment = Alignment.Center,
    ) {
        CapSwitchTrack(checked, pressed = pressed)
        if (focused) {
            Box(
                Modifier.requiredSize(SWITCH_FOCUS_WIDTH, SWITCH_FOCUS_HEIGHT)
                    .border(CapTheme.focusStroke, CapTheme.colors.focus, CircleShape)
            )
        }
    }
}

@Composable
fun CapSwitchTrack(checked: Boolean, modifier: Modifier = Modifier, pressed: Boolean = false) {
    val trackColor by
        animateColorAsState(
            if (checked) CapTheme.colors.action else CapTheme.colors.switchOffTrack,
            animationSpec = CapMotion.colour(),
        )
    val knobWidth by
        animateDpAsState(
            if (pressed) SWITCH_KNOB + SWITCH_KNOB_STRETCH else SWITCH_KNOB,
            animationSpec = CapMotion.press(),
        )
    val knobTravel by
        animateDpAsState(
            if (checked) SWITCH_TRAVEL + SWITCH_KNOB - knobWidth else 0.dp,
            animationSpec = CapMotion.colour(),
        )
    Box(
        modifier =
            modifier
                .size(width = SWITCH_WIDTH, height = SWITCH_HEIGHT)
                .background(trackColor, CircleShape)
                .padding(3.dp)
    ) {
        Box(
            modifier =
                Modifier.align(Alignment.CenterStart)
                    .offset { IntOffset(knobTravel.roundToPx(), 0) }
                    .size(width = knobWidth, height = SWITCH_KNOB)
                    .background(Color.White, CircleShape)
        )
    }
}

private val SWITCH_WIDTH = 48.dp
private val SWITCH_HEIGHT = 28.dp
private val SWITCH_KNOB = 22.dp
private val SWITCH_KNOB_STRETCH = 5.dp
private val SWITCH_TRAVEL = SWITCH_WIDTH - SWITCH_HEIGHT
private val SWITCH_FOCUS_WIDTH = SWITCH_WIDTH + (CapTheme.focusGap + CapTheme.focusStroke) * 2
private val SWITCH_FOCUS_HEIGHT = SWITCH_HEIGHT + (CapTheme.focusGap + CapTheme.focusStroke) * 2

@Composable
fun CapTickSlider(
    label: String,
    value: Int,
    range: IntRange,
    onValueChange: (Int) -> Unit,
    modifier: Modifier = Modifier,
) {
    val currentOnValueChange by rememberUpdatedState(onValueChange)
    Column(modifier) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.Bottom,
        ) {
            Text(text = label, color = CapTheme.colors.onCanvasSecondary, style = CapType.bodyText)
            Text(
                text = value.toString(),
                color = MaterialTheme.colorScheme.onSurface,
                style = CapType.sliderValue,
            )
        }
        Box(
            modifier =
                Modifier.fillMaxWidth()
                    .height(CapTheme.touchTarget)
                    .semantics {
                        progressBarRangeInfo =
                            ProgressBarRangeInfo(
                                value.toFloat(),
                                range.first.toFloat()..range.last.toFloat(),
                            )
                        stateDescription = value.toString()
                        setProgress { target ->
                            onValueChange(target.roundToInt().coerceIn(range.first, range.last))
                            true
                        }
                    }
                    .pointerInput(range) {
                        detectTapGestures { offset ->
                            currentOnValueChange(tickSliderValue(offset.x, size.width, range))
                        }
                    }
                    .pointerInput(range) {
                        detectHorizontalDragGestures { change, _ ->
                            currentOnValueChange(
                                tickSliderValue(change.position.x, size.width, range)
                            )
                            change.consume()
                        }
                    },
            contentAlignment = Alignment.BottomStart,
        ) {
            CapTickStrip(
                fraction =
                    ((value - range.first).toFloat() / (range.last - range.first).coerceAtLeast(1))
                        .coerceIn(0f, 1f),
                modifier = Modifier.fillMaxWidth(),
            )
        }
    }
}

private fun tickSliderValue(x: Float, width: Int, range: IntRange): Int {
    if (width <= 0) return range.first
    val fraction = (x / width).coerceIn(0f, 1f)
    val span = range.last - range.first
    return (range.first + span * fraction).roundToInt()
}

@Composable
private fun CapTickStrip(fraction: Float, modifier: Modifier = Modifier) {
    val tickColor = CapTheme.colors.mutedControl
    val indexColor = CapTheme.colors.blue
    val tickSpacing = 8.dp
    val tickWidth = 1.dp
    val indexWidth = 2.dp
    Canvas(modifier.height(22.dp)) {
        val spacing = tickSpacing.toPx()
        val width = tickWidth.toPx()
        var x = 0f
        while (x <= size.width) {
            drawLine(
                color = tickColor,
                start = Offset(x, size.height - 10.dp.toPx()),
                end = Offset(x, size.height),
                strokeWidth = width,
            )
            x += spacing
        }
        val lineWidth = indexWidth.toPx()
        val centre = (size.width * fraction).coerceIn(lineWidth / 2, size.width - lineWidth / 2)
        drawRoundRect(
            color = indexColor,
            topLeft = Offset(centre - lineWidth / 2, 0f),
            size = Size(lineWidth, size.height),
            cornerRadius = CornerRadius(lineWidth / 2),
        )
    }
}

enum class CapNumericSize(val textStyle: TextStyle) {
    Huge(CapType.hugeNumeric),
    Count(CapType.libraryCount),
    Option(CapType.bigOption),
    Metric(CapType.largeMetric),
    Notification(CapType.notificationNumeric),
}

@Composable
fun CapLargeNumericReadout(
    value: String,
    modifier: Modifier = Modifier,
    size: CapNumericSize = CapNumericSize.Huge,
    color: Color = Color.Unspecified,
) {
    Text(text = value, modifier = modifier, color = color, style = size.textStyle)
}

@Composable
fun CapColorSwatch(
    label: String,
    selected: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    color: Color = Color.Unspecified,
    brush: Brush? = null,
    size: Int = 40,
    borderColor: Color = Color.Unspecified,
) {
    val shape: Shape = RoundedCornerShape(CapTheme.controlRadius)
    val outer = maxOf(size.dp + 4.dp, CapTheme.touchTarget)
    Box(
        modifier =
            modifier
                .size(outer)
                .selectable(selected = selected, onClick = onClick, role = Role.RadioButton)
                .semantics { contentDescription = label },
        contentAlignment = Alignment.Center,
    ) {
        Box(
            modifier =
                Modifier.size(size.dp)
                    .then(
                        if (selected) Modifier.border(2.dp, CapTheme.colors.editorText, shape)
                        else Modifier
                    )
                    .padding(2.dp)
                    .then(
                        if (borderColor != Color.Unspecified)
                            Modifier.border(1.dp, borderColor, shape)
                        else Modifier
                    )
                    .then(
                        if (brush != null) Modifier.background(brush, shape)
                        else Modifier.background(color, shape)
                    )
        )
    }
}
