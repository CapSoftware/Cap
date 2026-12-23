package so.cap.mobile.features.home

import android.view.ViewTreeObserver
import android.view.WindowManager.LayoutParams.SOFT_INPUT_MASK_STATE
import android.view.WindowManager.LayoutParams.SOFT_INPUT_STATE_UNCHANGED
import androidx.annotation.DrawableRes
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.InputTransformation
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.DialogWindowProvider
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.ErrorText

// Material gives the sheet's window adjust=nothing from API 30, and the system hides the keyboard
// each time such a window takes focus. That hide reaches the app late and can land after the field
// has asked for the keyboard, so the sheet opens focused with no keyboard: about one opening in
// four on API 37. Material sets the mode again on every recomposition, so the window is told to
// leave the keyboard as it is at the moment it takes focus, just before the system reads the mode.
@Composable
fun rememberSheetFocus(): FocusRequester {
    val focus = remember { FocusRequester() }
    val view = LocalView.current
    DisposableEffect(view) {
        val window = (view.parent as? DialogWindowProvider)?.window
        val keepKeyboard = ViewTreeObserver.OnWindowFocusChangeListener { focused ->
            if (focused && window != null) {
                window.setSoftInputMode(
                    window.attributes.softInputMode and
                        SOFT_INPUT_MASK_STATE.inv() or
                        SOFT_INPUT_STATE_UNCHANGED
                )
            }
        }
        view.viewTreeObserver.addOnWindowFocusChangeListener(keepKeyboard)
        onDispose { view.viewTreeObserver.removeOnWindowFocusChangeListener(keepKeyboard) }
    }
    LaunchedEffect(focus) { focus.requestFocus() }
    return focus
}

@Composable
fun SheetError(message: String) {
    val place = remember { BringIntoViewRequester() }
    LaunchedEffect(message) { place.bringIntoView() }
    ErrorText(message, Modifier.bringIntoViewRequester(place))
}

@Composable
fun SheetHeader(
    title: String,
    confirmLabel: String,
    @DrawableRes confirmIcon: Int,
    confirmEnabled: Boolean,
    isWorking: Boolean,
    onCancel: () -> Unit,
    onConfirm: () -> Unit,
    modifier: Modifier = Modifier,
) {
    Row(modifier = modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        IconButton(onClick = onCancel) {
            Icon(
                painterResource(CapIcons.Close),
                contentDescription = stringResource(R.string.action_cancel),
            )
        }
        Text(
            text = title,
            modifier = Modifier.weight(1f).semantics { heading() },
            textAlign = TextAlign.Center,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            style = CapType.control,
        )
        if (isWorking) {
            Box(Modifier.size(48.dp), Alignment.Center) {
                CircularProgressIndicator(Modifier.size(24.dp), strokeWidth = 2.dp)
            }
        } else {
            IconButton(onClick = onConfirm, enabled = confirmEnabled) {
                Icon(painterResource(confirmIcon), contentDescription = confirmLabel)
            }
        }
    }
}

@Composable
fun SheetField(
    state: TextFieldState,
    label: String,
    keyboardOptions: KeyboardOptions,
    onSubmit: () -> Unit,
    modifier: Modifier = Modifier,
    inputTransformation: InputTransformation? = null,
) {
    val interactions = remember { MutableInteractionSource() }
    val focused by interactions.collectIsFocusedAsState()
    val ink = MaterialTheme.colorScheme.onSurface
    val ring = if (focused) MaterialTheme.colorScheme.primary else Color.Transparent
    BasicTextField(
        state = state,
        modifier = modifier.fillMaxWidth().semantics { contentDescription = label },
        inputTransformation = inputTransformation,
        textStyle = CapType.bodyText.copy(color = ink),
        keyboardOptions = keyboardOptions,
        onKeyboardAction = { onSubmit() },
        lineLimits = TextFieldLineLimits.SingleLine,
        interactionSource = interactions,
        cursorBrush = SolidColor(MaterialTheme.colorScheme.primary),
        decorator = { field ->
            Box(
                modifier =
                    Modifier.defaultMinSize(minHeight = 52.dp)
                        .background(MaterialTheme.colorScheme.surfaceVariant, CircleShape)
                        .border(1.dp, ring, CircleShape)
                        .padding(horizontal = 18.dp),
                contentAlignment = Alignment.CenterStart,
            ) {
                if (state.text.isEmpty()) {
                    Text(
                        text = label,
                        color = MaterialTheme.colorScheme.outline,
                        style = CapType.bodyText,
                    )
                }
                field()
            }
        },
    )
}
