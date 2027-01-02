package so.cap.mobile.services.capture

import androidx.compose.animation.core.animateDpAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.paneTitle
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapButtonSize
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit

internal sealed interface ScrollSays {
    data class StartsIn(val seconds: Int) : ScrollSays

    data object Scroll : ScrollSays

    data class Screens(val count: Int) : ScrollSays

    data object Slower : ScrollSays

    data object GoBack : ScrollSays

    data object Joining : ScrollSays
}

@Stable
internal class ScrollControlState(strip: PageStrip) {
    var strip by mutableStateOf(strip)
    var says by mutableStateOf<ScrollSays>(ScrollSays.Scroll)

    /** Where the button is on the control. */
    var done = Rect.Zero
}

@Composable
internal fun ScrollControl(
    state: ScrollControlState,
    onDone: () -> Unit,
    onCancel: () -> Unit,
) {
    val colors = CapTheme.colors
    val shape = RoundedCornerShape(20.dp)
    val title = stringResource(R.string.long_screenshot_title)
    val says = state.says
    Row(
        Modifier.padding(CONTROL_MARGIN)
            .fillMaxWidth()
            .shadow(10.dp, shape)
            .background(controlColour(), shape)
            .then(
                if (CapTheme.isDark) Modifier.border(1.dp, colors.onCanvas.copy(0.12f), shape)
                else Modifier
            )
            .padding(start = 12.dp, end = 6.dp, top = 6.dp, bottom = 6.dp)
            .semantics { paneTitle = title },
        verticalAlignment = Alignment.CenterVertically,
    ) {
        BoxWithConstraints(Modifier.weight(1f)) {
            val room = maxWidth - WORDS * LocalDensity.current.fontScale
            Row(verticalAlignment = Alignment.CenterVertically) {
                Strip(state.strip, room)
                Text(
                    words(says),
                    Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                    color = colors.onCanvas,
                    style = CapType.control.monospacedDigit(),
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
        CapIconButton(
            CapIcons.Close,
            stringResource(R.string.long_screenshot_cancel),
            onCancel,
            enabled = says != ScrollSays.Joining,
            tint = colors.onCanvasSecondary,
        )
        CapButton(
            stringResource(R.string.long_screenshot_done),
            onDone,
            Modifier.onGloballyPositioned { state.done = it.boundsInRoot() },
            size = CapButtonSize.Medium,
            enabled = says !is ScrollSays.StartsIn,
            loading = says == ScrollSays.Joining,
        )
    }
}

/**
 * As wide as the page so far, up to [room], but never less than one screen of it. The newest screen
 * slides in as it fills up, so there is always something to see.
 */
@Composable
private fun Strip(strip: PageStrip, room: Dp) {
    val tile = STRIP_HEIGHT * strip.width / strip.tileRows
    val length = (tile + TILE_GAP) * strip.screens - TILE_GAP
    val empty = tile * (1f - strip.newest)
    val width by
        animateDpAsState(
            length.coerceIn(0.dp, room.coerceAtLeast(tile)),
            CapMotion.smooth(),
            label = "strip",
        )
    val shift by
        animateDpAsState(
            (length - empty - room.coerceAtLeast(tile)).coerceAtLeast(0.dp),
            CapMotion.smooth(),
            label = "strip",
        )
    if (strip.screens == 0) return
    val density = LocalDensity.current
    PageStripView(
        strip,
        { with(density) { shift.toPx() } },
        Modifier.width(width)
            .height(STRIP_HEIGHT)
            .clip(RoundedCornerShape(TILE_RADIUS))
            .clearAndSetSemantics {},
    )
    Spacer(Modifier.width(12.dp))
}

@Composable
private fun words(says: ScrollSays): String =
    when (says) {
        is ScrollSays.StartsIn -> stringResource(R.string.long_screenshot_starts, says.seconds)
        ScrollSays.Scroll -> stringResource(R.string.long_screenshot_scroll)
        is ScrollSays.Screens ->
            pluralStringResource(R.plurals.long_screenshot_screens, says.count, says.count)
        ScrollSays.Slower -> stringResource(R.string.long_screenshot_slower)
        ScrollSays.GoBack -> stringResource(R.string.long_screenshot_go_back)
        ScrollSays.Joining -> stringResource(R.string.long_screenshot_joining)
    }

@Composable
internal fun controlColour() =
    if (CapTheme.isDark) CapTheme.colors.panel else CapTheme.colors.canvas

internal val CONTROL_MARGIN = 12.dp
internal val STRIP_HEIGHT = 40.dp

/** What the longest of the words take on one line. */
private val WORDS = 172.dp
