package so.cap.mobile.features.cap

import androidx.compose.animation.animateColorAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicSecureTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.autofill.ContentType
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.contentType
import androidx.compose.ui.semantics.error
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.clearOfCursor

@Composable
internal fun PasswordField(
    password: TextFieldState,
    label: String,
    contentType: ContentType,
    imeAction: ImeAction,
    modifier: Modifier,
    onViewer: Boolean = false,
    problem: String? = null,
    onSubmit: () -> Unit,
) {
    val interactions = remember { MutableInteractionSource() }
    val focused by interactions.collectIsFocusedAsState()
    val ink = if (onViewer) Color.White else CapTheme.colors.onCanvas
    val focus = if (onViewer) CapTheme.colors.viewerFocus else CapTheme.colors.focus
    val shape = RoundedCornerShape(12.dp)
    val ring by
        animateColorAsState(
            targetValue =
                when {
                    problem != null -> CapTheme.colors.warning
                    focused -> focus
                    else -> ink.copy(alpha = 0.18f)
                },
            animationSpec = CapMotion.fade(),
        )
    BasicSecureTextField(
        state = password,
        modifier =
            modifier.fillMaxWidth().semantics {
                contentDescription = label
                this.contentType = contentType
                if (problem != null) error(problem)
            },
        textStyle = CapType.bodyText.copy(color = ink),
        keyboardOptions =
            KeyboardOptions(keyboardType = KeyboardType.Password, imeAction = imeAction),
        onKeyboardAction = { onSubmit() },
        interactionSource = interactions,
        cursorBrush = SolidColor(focus),
        decorator = { field ->
            Box(
                modifier =
                    Modifier.defaultMinSize(minHeight = 58.dp)
                        .background(
                            if (onViewer) CapTheme.colors.tray else CapTheme.colors.panel,
                            shape,
                        )
                        .border(if (focused || problem != null) 2.dp else 1.dp, ring, shape)
                        .padding(horizontal = 18.dp),
                contentAlignment = Alignment.CenterStart,
            ) {
                if (password.text.isEmpty()) {
                    Text(
                        text = label,
                        modifier = Modifier.clearOfCursor(),
                        color = ink.copy(alpha = 0.75f),
                        style = CapType.bodyText,
                    )
                }
                field()
            }
        },
    )
}
