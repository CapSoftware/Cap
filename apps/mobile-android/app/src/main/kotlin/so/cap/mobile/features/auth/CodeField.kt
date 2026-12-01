package so.cap.mobile.features.auth

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.InputTransformation
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.selection.LocalTextSelectionColors
import androidx.compose.foundation.text.selection.TextSelectionColors
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.autofill.ContentType
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.contentType
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import so.cap.kit.VerificationCode
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit

private val boxShape = RoundedCornerShape(14.dp)

private val digitsOnly = InputTransformation {
    val typed = asCharSequence().toString()
    val sanitized = VerificationCode.sanitize(typed)
    if (sanitized != typed) replace(0, length, sanitized)
}

@Composable
fun OneTimeCodeField(state: TextFieldState, enabled: Boolean, modifier: Modifier = Modifier) {
    val label = stringResource(R.string.sign_in_code_label)
    val empty = stringResource(R.string.sign_in_code_empty)
    val code = state.text.toString()
    val spoken = if (code.isEmpty()) empty else code.toList().joinToString(" ")
    val interactions = remember { MutableInteractionSource() }
    val focused by interactions.collectIsFocusedAsState()
    val hidden = TextSelectionColors(Color.Transparent, Color.Transparent)
    CompositionLocalProvider(LocalTextSelectionColors provides hidden) {
        BasicTextField(
            state = state,
            modifier =
                modifier.fillMaxWidth().semantics {
                    contentDescription = label
                    stateDescription = spoken
                    contentType = ContentType.SmsOtpCode
                },
            enabled = enabled,
            inputTransformation = digitsOnly,
            textStyle = CapType.title.copy(color = Color.Transparent),
            keyboardOptions =
                KeyboardOptions(
                    autoCorrectEnabled = false,
                    keyboardType = KeyboardType.NumberPassword,
                    imeAction = ImeAction.Done,
                ),
            lineLimits = TextFieldLineLimits.SingleLine,
            interactionSource = interactions,
            cursorBrush = SolidColor(Color.Transparent),
            decorator = { field ->
                Box(contentAlignment = Alignment.Center) {
                    field()
                    Row(
                        modifier = Modifier.fillMaxWidth().clearAndSetSemantics {},
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        repeat(VerificationCode.LENGTH) { index ->
                            val last = VerificationCode.LENGTH - 1
                            CodeBox(
                                digit = code.getOrNull(index)?.toString().orEmpty(),
                                active = focused && index == minOf(code.length, last),
                                modifier = Modifier.weight(1f),
                            )
                        }
                    }
                }
            },
        )
    }
}

@Composable
private fun CodeBox(digit: String, active: Boolean, modifier: Modifier) {
    val ink = MaterialTheme.colorScheme.onSurface
    val outline by
        animateColorAsState(
            targetValue =
                if (active) MaterialTheme.colorScheme.primary else ink.copy(alpha = 0.08f),
            animationSpec = CapMotion.focus(),
        )
    val width by
        animateDpAsState(
            targetValue = if (active) 2.dp else 1.dp,
            animationSpec = CapMotion.focus(),
        )
    Box(
        modifier =
            modifier
                .defaultMinSize(minHeight = 58.dp)
                .background(MaterialTheme.colorScheme.surfaceVariant, boxShape)
                .border(width, outline, boxShape),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text = digit,
            color = ink,
            style = CapType.title.copy(fontWeight = FontWeight.SemiBold).monospacedDigit(),
        )
    }
}
