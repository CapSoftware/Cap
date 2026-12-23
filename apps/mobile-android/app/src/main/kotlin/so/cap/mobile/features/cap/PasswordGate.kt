package so.cap.mobile.features.cap

import androidx.compose.animation.animateColorAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicSecureTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.autofill.ContentType
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.contentType
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

@Composable
internal fun ViewerMessage(
    icon: Int,
    title: String,
    description: String? = null,
    actions: @Composable () -> Unit = {},
) {
    Column(
        Modifier.fillMaxSize()
            .background(CapTheme.colors.viewer)
            .imePadding()
            .verticalScroll(rememberScrollState())
            .padding(horizontal = CapTheme.compactMargin, vertical = 36.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(24.dp, Alignment.CenterVertically),
    ) {
        Box(
            Modifier.size(66.dp)
                .background(CapTheme.colors.selectedTray, RoundedCornerShape(22.dp)),
            contentAlignment = Alignment.Center,
        ) {
            Icon(
                painterResource(icon),
                contentDescription = null,
                modifier = Modifier.size(28.dp),
                tint = CapTheme.colors.viewerFocus,
            )
        }
        Column(
            modifier = Modifier.widthIn(max = 440.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Text(title, style = CapType.section, color = Color.White, textAlign = TextAlign.Center)
            if (description != null) {
                Text(
                    description,
                    style = CapType.bodyText,
                    textAlign = TextAlign.Center,
                    color = Color.White.copy(alpha = 0.76f),
                )
            }
        }
        Column(
            Modifier.widthIn(max = 440.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            actions()
        }
    }
}

@Composable
internal fun PasswordField(
    password: TextFieldState,
    label: String,
    contentType: ContentType,
    imeAction: ImeAction,
    modifier: Modifier,
    onViewer: Boolean = false,
    onSubmit: () -> Unit,
) {
    val interactions = remember { MutableInteractionSource() }
    val focused by interactions.collectIsFocusedAsState()
    val ink = if (onViewer) Color.White else CapTheme.colors.onCanvas
    val focus = if (onViewer) CapTheme.colors.viewerFocus else CapTheme.colors.focus
    val shape = RoundedCornerShape(12.dp)
    val ring by
        animateColorAsState(
            targetValue = if (focused) focus else ink.copy(alpha = 0.18f),
            animationSpec = CapMotion.focus(),
        )
    BasicSecureTextField(
        state = password,
        modifier =
            modifier.fillMaxWidth().semantics {
                contentDescription = label
                this.contentType = contentType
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
                        .border(if (focused) 2.dp else 1.dp, ring, shape)
                        .padding(horizontal = 18.dp),
                contentAlignment = Alignment.CenterStart,
            ) {
                if (password.text.isEmpty()) {
                    Text(
                        text = label,
                        color = ink.copy(alpha = 0.75f),
                        style = CapType.bodyText,
                    )
                }
                field()
            }
        },
    )
}
