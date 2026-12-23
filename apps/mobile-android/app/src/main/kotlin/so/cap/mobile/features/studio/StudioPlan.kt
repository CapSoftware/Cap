package so.cap.mobile.features.studio

import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.coerceIn
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.max
import androidx.compose.ui.unit.min

/** How much of the bench below the picture a tray takes. The picture only gives way to [TALL]. */
enum class StudioTraySize {
    ROW,
    COVER,
    TALL,
}

/**
 * Where everything in the Studio editor goes. The picture gets what is left and keeps at least half
 * of [screen], the full height of the window, in every state. Only a picture too wide to fill that
 * half gives the rest away, and never gets smaller for it.
 */
internal class StudioPlan(
    width: Dp,
    height: Dp,
    screen: Dp,
    tray: StudioTraySize,
    fontScale: Float,
    full: Boolean,
    /** Set when a [StudioTraySize.TALL] tray may have the room a wide picture can't use. */
    wide: Float? = null,
) {
    private val tight = height < 640.dp
    val beside = !full && width >= 560.dp && (height < 500.dp || width >= 840.dp)
    val filmBesidePicture = beside && height < 600.dp
    val header = if (full) 0.dp else if (tight) 48.dp else 56.dp
    val transport = if (tight) 48.dp else 52.dp
    val row = (if (tight) 64.dp else 72.dp) * fontScale.coerceIn(1f, 1.4f)
    val timeline =
        if (filmBesidePicture) 96.dp
        else if (beside) 168.dp
        else
            (height - header - transport - row - screen / 2).coerceIn(
                64.dp,
                if (tight) 104.dp else 144.dp,
            )
    val pane = if (beside) (width * 0.42f).coerceIn(300.dp, 440.dp) else 0.dp
    private val bench = timeline + row
    val bottom =
        when {
            full -> 0.dp
            beside -> if (filmBesidePicture) 0.dp else timeline
            tray == StudioTraySize.TALL -> {
                val free = height - header - transport
                val unused = wide?.let { free - (width - 32.dp) / it - 8.dp } ?: 0.dp
                max(max(bench, free - screen / 2), min(unused, height * 0.6f))
            }
            else -> bench
        }
    val picture = height - bottom - transport - if (beside) 0.dp else header
}
