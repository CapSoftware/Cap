package so.cap.mobile.features.auth

import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.exclude
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import kotlinx.coroutines.flow.first

/**
 * The code field's keyboard is still up when its screen gives way to the next one. That screen is
 * laid out at its full size behind it, instead of growing as the keyboard goes.
 */
@Composable
internal fun Modifier.underLeavingKeyboard(): Modifier {
    val keyboard = WindowInsets.ime
    val density = LocalDensity.current
    var leaving by remember { mutableStateOf(keyboard.getBottom(density) > 0) }
    if (!leaving) return this
    LaunchedEffect(keyboard, density) {
        snapshotFlow { keyboard.getBottom(density) }.first { it == 0 }
        leaving = false
    }
    return consumeWindowInsets(keyboard.exclude(WindowInsets.navigationBars))
}
