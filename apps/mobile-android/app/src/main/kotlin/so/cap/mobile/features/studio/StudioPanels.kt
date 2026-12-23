package so.cap.mobile.features.studio

import androidx.compose.foundation.background
import androidx.compose.foundation.focusable
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.setProgress
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import java.util.Locale
import kotlin.math.roundToInt
import so.cap.mobile.designsystem.CapSwitchTrack
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit

@Composable
internal fun PanelSwitchRow(
    title: String,
    checked: Boolean,
    onChange: (Boolean) -> Unit,
    modifier: Modifier = Modifier,
    subtitle: String? = null,
    enabled: Boolean = true,
) {
    Row(
        modifier
            .fillMaxWidth()
            .heightIn(min = 52.dp)
            .clip(RoundedCornerShape(12.dp))
            .toggleable(
                value = checked,
                enabled = enabled,
                role = Role.Switch,
                onValueChange = onChange,
            )
            .padding(vertical = 6.dp)
            .alpha(if (enabled) 1f else 0.65f),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Column(Modifier.weight(1f)) {
            Text(title, color = Color.White, style = CapType.bodyText)
            if (subtitle != null)
                Text(subtitle, color = CapTheme.colors.onCanvasSecondary, style = CapType.secondary)
        }
        CapSwitchTrack(checked)
    }
}

@Composable
internal fun <T> PanelTextChoices(
    options: List<Pair<T, String>>,
    selected: T,
    onSelect: (T) -> Unit,
    tag: String,
    modifier: Modifier = Modifier,
    id: ((T) -> String)? = null,
) {
    val measurer = rememberTextMeasurer()
    val style = CapType.secondary.copy(fontWeight = FontWeight.Medium)
    val labelWidth = options.maxOf { measurer.measure(it.second, style, maxLines = 1).size.width }
    val shape = RoundedCornerShape(12.dp)
    BoxWithConstraints(
        modifier.fillMaxWidth().clip(shape).background(CapTheme.colors.selectedTray).padding(4.dp)
    ) {
        val columns =
            editorColumns(maxWidth, with(LocalDensity.current) { labelWidth.toDp() }, options.size)
        Column(Modifier.fillMaxWidth().selectableGroup()) {
            options.chunked(columns).forEach { row ->
                Row(Modifier.fillMaxWidth()) {
                    row.forEach { (value, label) ->
                        val active = value == selected
                        val key =
                            id?.invoke(value) ?: label.lowercase(Locale.ROOT).replace(' ', '-')
                        Box(
                            Modifier.weight(1f)
                                .heightIn(min = 48.dp)
                                .clip(RoundedCornerShape(9.dp))
                                .background(if (active) CapTheme.colors.link else Color.Transparent)
                                .selectable(
                                    active,
                                    role = Role.RadioButton,
                                    onClick = { onSelect(value) },
                                )
                                .padding(2.dp)
                                .testTag("$tag-$key"),
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(
                                label,
                                color = if (active) CapTheme.colors.viewer else Color.White,
                                style = style,
                                textAlign = TextAlign.Center,
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
internal fun PanelTickSlider(
    label: String,
    value: Double,
    range: ClosedFloatingPointRange<Float>,
    onAdjust: (Double) -> Unit,
    onFinished: () -> Unit,
    modifier: Modifier = Modifier,
    step: Double = 1.0,
    format: (Double) -> String = { it.roundToInt().toString() },
) {
    val display = format(value)
    val track: @Composable () -> Unit = {
        TickTrack(label, display, value, range, step, onAdjust, onFinished, modifier)
    }
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        if (maxWidth / LocalDensity.current.fontScale < 265.dp) {
            Column(Modifier.fillMaxWidth()) {
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    Text(label, Modifier.weight(1f), color = Color.White, style = CapType.bodyText)
                    Text(
                        display,
                        color = CapTheme.colors.onCanvasSecondary,
                        style = CapType.secondary.monospacedDigit(),
                    )
                }
                Box(Modifier.fillMaxWidth().padding(horizontal = 8.dp)) { track() }
            }
        } else {
            Row(
                Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(16.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(label, Modifier.weight(0.36f), color = Color.White, style = CapType.bodyText)
                Box(Modifier.weight(0.49f)) { track() }
                Text(
                    display,
                    Modifier.weight(0.23f),
                    color = CapTheme.colors.onCanvasSecondary,
                    style = CapType.secondary.monospacedDigit(),
                    textAlign = TextAlign.End,
                )
            }
        }
    }
}

private fun tickValue(x: Float, width: Int, range: ClosedFloatingPointRange<Float>): Double {
    if (width <= 0) return range.start.toDouble()
    val fraction = (x / width).coerceIn(0f, 1f)
    return (range.start + (range.endInclusive - range.start) * fraction).toDouble()
}

@Composable
internal fun TickTrack(
    label: String,
    display: String,
    value: Double,
    range: ClosedFloatingPointRange<Float>,
    step: Double,
    onAdjust: (Double) -> Unit,
    onFinished: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val currentOnAdjust by rememberUpdatedState(onAdjust)
    val currentOnFinished by rememberUpdatedState(onFinished)
    val colors = CapTheme.colors
    val rtl = LocalLayoutDirection.current == LayoutDirection.Rtl
    val fraction =
        ((value.toFloat() - range.start) / (range.endInclusive - range.start)).coerceIn(0f, 1f)
    Box(
        modifier
            .fillMaxWidth()
            .heightIn(min = 40.dp)
            .semantics {
                contentDescription = label
                stateDescription = display
                progressBarRangeInfo = ProgressBarRangeInfo(value.toFloat().coerceIn(range), range)
                setProgress { target ->
                    currentOnAdjust(target.coerceIn(range).toDouble())
                    currentOnFinished()
                    true
                }
            }
            .onKeyEvent { event ->
                if (event.type != KeyEventType.KeyDown) return@onKeyEvent false
                val direction =
                    when (event.key) {
                        Key.DirectionLeft -> if (rtl) 1 else -1
                        Key.DirectionRight -> if (rtl) -1 else 1
                        Key.DirectionUp -> 1
                        Key.DirectionDown -> -1
                        else -> return@onKeyEvent false
                    }
                currentOnAdjust(
                    (value + direction * step).coerceIn(
                        range.start.toDouble(),
                        range.endInclusive.toDouble(),
                    )
                )
                currentOnFinished()
                true
            }
            .focusable()
            .pointerInput(range, rtl) {
                detectTapGestures {
                    currentOnAdjust(
                        tickValue(if (rtl) size.width - it.x else it.x, size.width, range)
                    )
                    currentOnFinished()
                }
            }
            .pointerInput(range, rtl) {
                detectHorizontalDragGestures(
                    onDragEnd = { currentOnFinished() },
                    onDragCancel = { currentOnFinished() },
                ) { change, _ ->
                    change.consume()
                    val x = change.position.x
                    currentOnAdjust(tickValue(if (rtl) size.width - x else x, size.width, range))
                }
            }
            .drawBehind {
                val y = center.y
                val x = size.width * if (rtl) 1f - fraction else fraction
                drawLine(
                    Color.White.copy(alpha = 0.28f),
                    Offset(0f, y),
                    Offset(size.width, y),
                    2.dp.toPx(),
                )
                drawLine(
                    colors.link,
                    Offset(if (rtl) size.width else 0f, y),
                    Offset(x, y),
                    2.dp.toPx(),
                )
                drawCircle(Color.White, 8.dp.toPx(), Offset(x, y))
            }
    )
}
