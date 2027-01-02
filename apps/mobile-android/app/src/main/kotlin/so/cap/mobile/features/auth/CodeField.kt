package so.cap.mobile.features.auth

import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.InputTransformation
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.selection.LocalTextSelectionColors
import androidx.compose.foundation.text.selection.TextSelectionColors
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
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
import androidx.compose.ui.semantics.disabled
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.sp
import so.cap.kit.VerificationCode
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit

/** Locked keeps the keyboard up and the digits in place while they can't be changed. */
@Composable
internal fun OneTimeCodeField(
    state: TextFieldState,
    locked: Boolean,
    interactions: MutableInteractionSource,
    onEdited: () -> Unit,
    height: Dp,
    modifier: Modifier = Modifier,
) {
    val label = stringResource(R.string.sign_in_code_label)
    val empty = stringResource(R.string.sign_in_code_empty)
    val code = state.text.toString()
    val spoken = if (code.isEmpty()) empty else code.toList().joinToString(" ")
    val hidden = TextSelectionColors(Color.Transparent, Color.Transparent)
    val isLocked by rememberUpdatedState(locked)
    val edited by rememberUpdatedState(onEdited)
    val transformation = remember {
        InputTransformation {
            if (isLocked) {
                revertAllChanges()
                return@InputTransformation
            }
            val typed = asCharSequence().toString()
            val digits = VerificationCode.find(typed)
            if (digits != originalText.toString()) edited()
            if (digits != typed) replace(0, length, digits)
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
                    if (locked) disabled()
                },
            inputTransformation = transformation,
            textStyle = CapType.bodyText.copy(color = Color.Transparent),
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
                Box(Modifier.heightIn(min = height), Alignment.Center) {
                    field()
                    Row(
                        modifier = Modifier.fillMaxWidth().clearAndSetSemantics {},
                        horizontalArrangement = Arrangement.spacedBy(CODE_GAP),
                    ) {
                        repeat(VerificationCode.LENGTH) { index ->
                            Digit(code.getOrNull(index), Modifier.weight(1f))
                        }
                    }
                }
            },
        )
    }
}

@Composable
private fun Digit(digit: Char?, modifier: Modifier) {
    BoxWithConstraints(modifier, contentAlignment = Alignment.Center) {
        val size =
            with(LocalDensity.current) {
                minOf(CapType.libraryTitle.fontSize.value, maxWidth.toSp().value * 1.1f).sp
            }
        Text(
            text = digit?.toString().orEmpty(),
            color = CapTheme.colors.onCanvas,
            style =
                CapType.libraryTitle
                    .monospacedDigit()
                    .copy(fontSize = size, lineHeight = size * 1.16f),
            maxLines = 1,
        )
    }
}
