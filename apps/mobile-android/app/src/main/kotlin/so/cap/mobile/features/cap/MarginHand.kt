package so.cap.mobile.features.cap

import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.launch
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.drawCapHand

internal data class HandSpot(val key: Any, val part: Int = 0)

@Stable
internal class MarginHandState(
    private val list: LazyListState,
    first: HandSpot?,
    private val place: (HandSpot, Int) -> Float?,
) {
    var spot: HandSpot? by mutableStateOf(first)

    val slide = Animatable(0f)

    val presence = Animatable(if (first == null) 0f else 1f)

    fun y(): Float? {
        val spot = spot ?: return null
        val row = list.layoutInfo.visibleItemsInfo.firstOrNull { it.key == spot.key } ?: return null
        val inside = place(spot, row.size) ?: return null
        return row.offset - list.layoutInfo.viewportStartOffset + inside
    }
}

@Composable
internal fun rememberMarginHand(
    list: LazyListState,
    place: (HandSpot, Int) -> Float?,
    spot: () -> HandSpot?,
): MarginHandState =
    key(list) {
        val placed by rememberUpdatedState(place)
        val spotted by rememberUpdatedState(spot)
        // Where the time already is when a page opens, the hand is there with the page.
        val state = remember {
            val first = Snapshot.withoutReadObservation { spot() }
            MarginHandState(list, first) { at, size -> placed(at, size) }
        }
        val now by remember { derivedStateOf { spotted() } }
        // Read only in here: read while composing, each new spot would compose the whole page
        // again.
        LaunchedEffect(state) {
            snapshotFlow { now }
                .collectLatest { next ->
                    val before = state.y()?.plus(state.slide.value)
                    state.spot = next
                    val after = state.y()
                    val apart = if (before != null && after != null) before - after else 0f
                    state.slide.snapTo(apart)
                    coroutineScope {
                        launch {
                            state.presence.animateTo(
                                if (next != null) 1f else 0f,
                                CapMotion.snappy(),
                            )
                        }
                        state.slide.animateTo(0f, CapMotion.smooth())
                    }
                }
        }
        state
    }

@Composable
internal fun Modifier.marginHand(
    state: MarginHandState,
    list: LazyListState,
    headerKey: Any,
    alpha: () -> Float,
): Modifier {
    val red = CapTheme.colors.playhead
    return drawWithContent {
        drawContent()
        drawMarginHand(state, list, headerKey, red.copy(alpha = alpha().coerceIn(0f, 1f)))
    }
}

internal fun DrawScope.drawMarginHand(
    state: MarginHandState,
    list: LazyListState,
    headerKey: Any,
    color: Color,
) {
    val y = (state.y() ?: return) + state.slide.value
    val header = list.layoutInfo.visibleItemsInfo.firstOrNull { it.key == headerKey }
    val ceiling =
        if (header == null) 0f
        else (header.offset + header.size - list.layoutInfo.viewportStartOffset).toFloat()
    if (y < ceiling + HAND_WIDTH.toPx() || y > size.height) return
    drawHand(color, y, state.presence.value)
}

private fun DrawScope.drawHand(color: Color, y: Float, presence: Float) {
    if (presence <= 0f) return
    val rtl = layoutDirection == LayoutDirection.Rtl
    val length = HAND_LENGTH.toPx()
    val reach = HAND_REACH.toPx() * presence - length * (1f - presence)
    drawCapHand(
        Offset(if (rtl) size.width - reach else reach, y),
        length,
        color,
        headWidth = HAND_WIDTH,
        angle = if (rtl) 90f else -90f,
    )
}

private val HAND_WIDTH = 10.dp
private val HAND_LENGTH = 17.dp
private val HAND_REACH = 17.dp
