package so.cap.mobile.features.home

import android.view.ViewTreeObserver
import android.view.WindowManager.LayoutParams.SOFT_INPUT_MASK_STATE
import android.view.WindowManager.LayoutParams.SOFT_INPUT_STATE_UNCHANGED
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.window.DialogWindowProvider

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
