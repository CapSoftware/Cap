package so.cap.mobile.features.auth

import androidx.compose.foundation.background
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.width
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
import androidx.compose.ui.platform.LocalDensity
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
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp
import so.cap.kit.VerificationCode
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit

@Composable
fun OneTimeCodeField(
    state: TextFieldState,
    enabled: Boolean,
    modifier: Modifier = Modifier,
    wrong: Boolean = false,
    onEdited: () -> Unit = {},
) {
    val label = stringResource(R.string.sign_in_code_label)
    val empty = stringResource(R.string.sign_in_code_empty)
    val code = state.text.toString()
    val spoken = if (code.isEmpty()) empty else code.toList().joinToString(" ")
    val interactions = remember { MutableInteractionSource() }
    val focused by interactions.collectIsFocusedAsState()
    val hidden = TextSelectionColors(Color.Transparent, Color.Transparent)
    val transformation =
        remember(onEdited) {
            InputTransformation {
                onEdited()
                val typed = asCharSequence().toString()
                val sanitized = VerificationCode.sanitize(typed)
                if (sanitized != typed) replace(0, length, sanitized)
            }
        }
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
            inputTransformation = transformation,
            textStyle = CapType.body.copy(color = Color.Transparent),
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
                Box {
                    field()
                    Row(
                        modifier = Modifier.fillMaxWidth().clearAndSetSemantics {},
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        repeat(VerificationCode.LENGTH) { index ->
                            CodeSlot(
                                digit = code.getOrNull(index)?.toString().orEmpty(),
                                current =
                                    code.length < VerificationCode.LENGTH && index == code.length,
                                focused = focused,
                                wrong = wrong,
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
private fun CodeSlot(
    digit: String,
    current: Boolean,
    focused: Boolean,
    wrong: Boolean,
    modifier: Modifier,
) {
    val density = LocalDensity.current
    val fontScale = if (density.fontScale > 1.15f) 1.15f / density.fontScale else 1f
    val digitStyle =
        CapType.body
            .copy(
                fontSize = (56f * fontScale).sp,
                lineHeight = (64f * fontScale).sp,
                fontWeight = FontWeight.SemiBold,
                letterSpacing = (-0.03f).em,
            )
            .monospacedDigit()
    Column(modifier, verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Box(modifier = Modifier.fillMaxWidth().height(64.dp), contentAlignment = Alignment.Center) {
            if (digit.isNotEmpty()) {
                Text(
                    text = digit,
                    color =
                        if (wrong) CapTheme.colors.textSecondary
                        else MaterialTheme.colorScheme.onSurface,
                    style = digitStyle,
                )
            }
            if (focused && current) {
                Box(
                    modifier =
                        Modifier.width(2.dp)
                            .height(46.dp)
                            .background(
                                CapTheme.colors.blue,
                                androidx.compose.foundation.shape.CircleShape,
                            )
                )
            }
        }
        Box(
            modifier =
                Modifier.fillMaxWidth()
                    .height(2.dp)
                    .background(
                        when {
                            current -> CapTheme.colors.blue
                            digit.isNotEmpty() -> MaterialTheme.colorScheme.onSurface
                            else -> CapTheme.colors.dialRim
                        }
                    )
        )
    }
}
