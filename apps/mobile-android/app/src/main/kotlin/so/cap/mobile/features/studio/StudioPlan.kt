package so.cap.mobile.features.studio

import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.coerceIn
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.max
import androidx.compose.ui.unit.min

/**
 * How much of the bench below the picture a tray takes. The picture only gives way to [TALL], and
 * [TEXT] also gets the room a wide picture can't use, and what large text needs on a small screen.
 * [READ] comes before the picture, and before the timeline beside it.
 */
enum class StudioTraySize {
    ROW,
    COVER,
    TALL,
    TEXT,
    READ,
}

/**
 * Where everything in the Studio editor goes. The picture gets what is left and keeps at least half
 * of [screen], the full height of the window, except next to [StudioTraySize.READ] or large text. A
 * picture too wide to fill its room gives the rest to the text, and never gets smaller for it.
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
    private val needed = (width - 32.dp) / aspect + 8.dp
    val beside = beside(width, height, full)
    val filmBesidePicture = beside && height < SHORT
    /** The film runs under the picture and the pane, and the pane has room under its row. */
    val roomy = beside && !filmBesidePicture
    /** The same with the picture alone on the screen, so the player's buttons don't move. */
    val transportUnderPicture = width >= WIDE && height < SHORT
    private val reading = tray == StudioTraySize.READ
    // With the keyboard up a small phone has room for the text or for the header.
    private val crowded = reading && !beside && height < 440.dp
    val header = if (full || crowded) 0.dp else if (tight) 48.dp else 56.dp
    val transport = if (tight) 48.dp else 52.dp
    val row = (if (tight) 64.dp else 72.dp) * fontScale.coerceIn(1f, 1.4f)
    private val free = height - header - transport
    val timeline =
        if (filmBesidePicture)
            when (tray) {
                StudioTraySize.READ -> 0.dp
                StudioTraySize.ROW -> (height - header - row).coerceIn(FILM_ALONE, FILM_WITH_LANES)
                else -> FILM_ALONE
            }
        else if (beside) FILM_WITH_LANES
        else
            max(
                (free - row - screen / 2).coerceIn(64.dp, if (tight) 104.dp else 144.dp),
                min(free - row - needed - 48.dp, 196.dp),
            )
    val pane = if (beside) pane(width, height) else 0.dp
    /** What the pane beside the picture has under its film once nothing moves. */
    val underFilm = height - header - timeline
    private val bench = timeline + row
    val bottom =
        when {
            full -> 0.dp
            beside -> if (filmBesidePicture) 0.dp else timeline
            tray == StudioTraySize.TALL -> max(bench, free - screen / 2)
            tray == StudioTraySize.TEXT ->
                max(
                    max(bench, free - screen / 2),
                    max(
                        min(free - needed, height * 0.6f),
                        min(TEXT_AT_LEAST * fontScale, free * 0.55f),
                    ),
                )
            reading ->
                max(
                    free * if (crowded) 0.72f else if (tight) 0.61f else 0.56f,
                    min(free - needed, height * 0.6f),
                )
            else -> bench
        }
    val picture = height - bottom - transport - if (beside) 0.dp else header

    companion object {
        private fun beside(width: Dp, height: Dp, full: Boolean) =
            !full && width >= WIDE && (height < 500.dp || width >= 840.dp)

        /** On a tablet every tool stands in the row at once. */
        private fun pane(width: Dp, height: Dp) =
            (width * 0.42f).coerceIn(300.dp, if (height < SHORT) 440.dp else 480.dp)

        /** How wide the header and the tools are, whatever is open in them. */
        fun tools(width: Dp, height: Dp, full: Boolean): Dp =
            if (beside(width, height, full)) pane(width, height) else width

        private val WIDE = 560.dp
        private val SHORT = 600.dp

        /** The film and its ruler, without a lane. */
        val FILM_ALONE = 96.dp
        private val FILM_WITH_LANES = 168.dp
        private val TEXT_AT_LEAST = 162.dp
    }
}
