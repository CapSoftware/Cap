package so.cap.mobile.designsystem

import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf

/**
 * Whether what shows behind the status bar is light. A sheet has a window of its own, whose icons
 * replace those of the page or sheet it opened from, so it follows this until it covers the bar.
 */
@Stable
class StatusBarGround {
    var isLight: Boolean? by mutableStateOf(null)
}

val LocalStatusBarGround = staticCompositionLocalOf<StatusBarGround?> { null }
