package so.cap.mobile.designsystem

import androidx.annotation.DrawableRes
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.InputTransformation
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.clearText
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.error
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.flow.first
import so.cap.mobile.R

/**
 * A place to type. [label] names it for a screen reader and is shown above it unless [showsLabel]
 * is off; [problem] replaces [hint] under the field. [takesFocus] opens the keyboard as soon as the
 * window can hold it. [outlined] is for a field among rows, which would share its fill.
 */
@Composable
fun CapField(
    state: TextFieldState,
    label: String,
    modifier: Modifier = Modifier,
    showsLabel: Boolean = true,
    placeholder: String? = null,
    hint: String? = null,
    problem: String? = null,
    @DrawableRes icon: Int? = null,
    clearable: Boolean = false,
    enabled: Boolean = true,
    readOnly: Boolean = false,
    keyboardOptions: KeyboardOptions = KeyboardOptions.Default,
    inputTransformation: InputTransformation? = null,
    lineLimits: TextFieldLineLimits = TextFieldLineLimits.SingleLine,
    takesFocus: Boolean = false,
    outlined: Boolean = false,
    onSubmit: (() -> Unit)? = null,
) {
    val colors = CapTheme.colors
    val interactions = remember { MutableInteractionSource() }
    val focused by interactions.collectIsFocusedAsState()
    val focus = remember { FocusRequester() }
    val window = LocalWindowInfo.current
    if (takesFocus) {
        LaunchedEffect(window) {
            snapshotFlow { window.isWindowFocused }.first { it }
            focus.requestFocus()
        }
    }
    val outline by
        animateDpAsState(
            if (focused || problem != null) CapTheme.focusStroke else CapTheme.hairline,
            CapMotion.fade(),
            label = "fieldOutline",
        )
    val edge =
        when {
            problem != null -> colors.warning
            focused -> colors.focus
            !enabled -> Color.Transparent
            outlined -> colors.mutedControl
            else -> colors.hairline
        }
    val shape = RoundedCornerShape(CapTheme.controlRadius)
    Column(Modifier.fillMaxWidth()) {
        if (showsLabel) {
            Text(
                text = label,
                modifier = Modifier.padding(bottom = 8.dp).clearAndSetSemantics {},
                color = colors.onCanvas,
                style = CapType.control,
            )
        }
        BasicTextField(
            state = state,
            modifier =
                modifier.fillMaxWidth().focusRequester(focus).semantics {
                    contentDescription = label
                    if (problem != null) error(problem)
                },
            enabled = enabled,
            readOnly = readOnly,
            inputTransformation = inputTransformation,
            textStyle =
                CapType.reading.copy(
                    color = if (enabled) colors.onCanvas else colors.onCanvasSecondary
                ),
            keyboardOptions = keyboardOptions,
            onKeyboardAction = if (onSubmit == null) null else { _ -> onSubmit() },
            lineLimits = lineLimits,
            interactionSource = interactions,
            cursorBrush = SolidColor(colors.link),
            decorator = { field ->
                Row(
                    modifier =
                        Modifier.fillMaxWidth()
                            .defaultMinSize(minHeight = 52.dp)
                            .background(if (outlined) colors.canvas else colors.panel, shape)
                            .border(outline, edge, shape)
                            .padding(start = 16.dp, end = if (clearable) 2.dp else 16.dp),
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    if (icon != null) {
                        Icon(
                            painterResource(icon),
                            contentDescription = null,
                            modifier = Modifier.size(capIconSize(22.dp)),
                            tint = colors.onCanvasSecondary,
                        )
                    }
                    Box(
                        Modifier.weight(1f).padding(vertical = 12.dp),
                        contentAlignment = Alignment.CenterStart,
                    ) {
                        if (state.text.isEmpty() && placeholder != null) {
                            Text(
                                text = placeholder,
                                modifier = Modifier.clearOfCursor().clearAndSetSemantics {},
                                color = colors.onCanvasSecondary,
                                style = CapType.reading,
                            )
                        }
                        field()
                    }
                    if (clearable && enabled && state.text.isNotEmpty()) {
                        CapIconButton(
                            CapIcons.Close,
                            stringResource(R.string.field_clear),
                            { state.clearText() },
                            tint = colors.onCanvasSecondary,
                        )
                    }
                }
            },
        )
        val note = problem ?: hint
        if (note != null) {
            Text(
                text = note,
                modifier =
                    Modifier.padding(top = 8.dp).semantics {
                        if (problem != null) liveRegion = LiveRegionMode.Polite
                    },
                color = if (problem != null) colors.warning else colors.onCanvasSecondary,
                style = CapType.secondary,
            )
        }
    }
}

private val CURSOR_WIDTH = 2.dp

/** Keeps the words an empty field shows beside its cursor, not under it. */
fun Modifier.clearOfCursor() = padding(start = CURSOR_WIDTH + 1.dp)
