package so.cap.mobile.features.studio

import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.coerceIn
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.max
import androidx.compose.ui.unit.min

/**
 * How much of the bench below the picture a tray takes. The picture gives way to [TALL], and more
 * so to [TEXT], which is there to be read.
 */
enum class StudioTraySize {
    ROW,
    COVER,
    TALL,
    TEXT,
}

/**
 * Where everything in the Studio editor goes. The picture gets what is left and keeps at least half
 * of [screen], the full height of the window, except next to text. A picture too wide to fill its
 * room gives the rest to the text, and never gets smaller for it.
 */
internal class StudioPlan(
    width: Dp,
    height: Dp,
    screen: Dp,
    tray: StudioTraySize,
    fontScale: Float,
    full: Boolean,
    /** Width over height of the picture. */
    aspect: Float = 0.5f,
) {
    private val tight = height < 640.dp
    val beside = !full && width >= 560.dp && (height < 500.dp || width >= 840.dp)
    val filmBesidePicture = beside && height < 600.dp
    private val reading = tray == StudioTraySize.TEXT
    // With the keyboard up a small phone has room for the text or for the header.
    private val crowded = reading && !beside && height < 440.dp
    val header = if (full || crowded) 0.dp else if (tight) 48.dp else 56.dp
    val transport = if (tight) 48.dp else 52.dp
    val row = (if (tight) 64.dp else 72.dp) * fontScale.coerceIn(1f, 1.4f)
    val timeline =
        if (filmBesidePicture) if (reading) 0.dp else 96.dp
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
            tray == StudioTraySize.TALL -> max(bench, height - header - transport - screen / 2)
            reading -> {
                val free = height - header - transport
                val unused = free - (width - 32.dp) / aspect - 8.dp
                max(
                    free * if (crowded) 0.72f else if (tight) 0.61f else 0.56f,
                    min(unused, height * 0.6f),
                )
            }
            else -> bench
        }
    val picture = height - bottom - transport - if (beside) 0.dp else header
}
