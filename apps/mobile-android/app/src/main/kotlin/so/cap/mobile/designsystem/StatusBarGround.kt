package so.cap.mobile.designsystem

import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf

/**
 * What shows behind the status bar: the page, or the last opened sheet that reaches up to it. Each
 * sheet has a window of its own whose icons replace all the others, so the one in front asks here
 * whether they should be dark.
 */
@Stable
class StatusBarGround {
    var pageIsLight: Boolean? by mutableStateOf(null)
    private val sheets = mutableStateListOf<Sheet>()

    internal fun open(sheet: Sheet) {
        sheets += sheet
    }

    internal fun close(sheet: Sheet) {
        sheets -= sheet
    }

    internal fun isLightUnder(sheet: Sheet): Boolean? =
        sheets.takeWhile { it !== sheet }.lastOrNull { it.isLight != null }?.isLight ?: pageIsLight

    /** [isLight] is null while the sheet leaves the status bar alone. */
    @Stable
    internal class Sheet {
        var isLight: Boolean? by mutableStateOf(null)
    }
}

val LocalStatusBarGround = staticCompositionLocalOf<StatusBarGround?> { null }
