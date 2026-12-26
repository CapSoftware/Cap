package so.cap.mobile.designsystem

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.requiredSize
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp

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
    val haptics = rememberCapHaptics()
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
                    onValueChange = {
                        haptics.detent()
                        onCheckedChange(it)
                    },
                )
                .semantics {
                    if (contentDescription != null) this.contentDescription = contentDescription
                },
        contentAlignment = Alignment.Center,
    ) {
        CapSwitchTrack(checked, pressed = pressed, enabled = enabled)
        if (focused) {
            Box(
                Modifier.requiredSize(SWITCH_FOCUS_WIDTH, SWITCH_FOCUS_HEIGHT)
                    .border(CapTheme.focusStroke, CapTheme.colors.focus, CircleShape)
            )
        }
    }
}

@Composable
fun CapSwitchTrack(
    checked: Boolean,
    modifier: Modifier = Modifier,
    pressed: Boolean = false,
    enabled: Boolean = true,
) {
    val colors = CapTheme.colors
    val on = if (checked) colors.action else colors.switchOffTrack
    val trackColor by
        animateColorAsState(
            if (enabled) on else on.copy(alpha = 0.4f),
            animationSpec = CapMotion.fade(),
        )
    val knobWidth by
        animateDpAsState(
            if (pressed) SWITCH_KNOB + SWITCH_KNOB_STRETCH else SWITCH_KNOB,
            animationSpec = CapMotion.snappy(),
        )
    val knobTravel by
        animateDpAsState(
            if (checked) SWITCH_TRAVEL + SWITCH_KNOB - knobWidth else 0.dp,
            animationSpec = CapMotion.snappy(),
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
    val ring by animateFloatAsState(if (selected) 1f else 0f, CapMotion.snappy())
    val ringColor = CapTheme.colors.link
    val outer = maxOf(size.dp + 8.dp, CapTheme.touchTarget)
    val shape: Shape = RoundedCornerShape(CapTheme.controlRadius)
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
                    .drawBehind {
                        if (ring <= 0f) return@drawBehind
                        val stroke = 2.dp.toPx()
                        val reach = 3.dp.toPx() * ring.coerceAtMost(1.2f)
                        drawRoundRect(
                            ringColor,
                            Offset(-reach, -reach),
                            Size(this.size.width + reach * 2, this.size.height + reach * 2),
                            CornerRadius(CapTheme.controlRadius.toPx() + reach),
                            alpha = ring.coerceIn(0f, 1f),
                            style = Stroke(stroke),
                        )
                    }
                    .then(
                        if (brush != null) Modifier.background(brush, shape)
                        else Modifier.background(color, shape)
                    )
                    .border(
                        1.dp,
                        if (borderColor != Color.Unspecified) borderColor
                        else CapTheme.colors.onCanvas.copy(alpha = 0.1f),
                        shape,
                    )
        )
    }
}
