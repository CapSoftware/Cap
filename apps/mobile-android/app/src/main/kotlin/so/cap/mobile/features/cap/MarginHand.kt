package so.cap.mobile.features.cap

import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme

internal data class HandSpot(val key: Any, val part: Int = 0)

@Stable
internal class MarginHandState(
    private val list: LazyListState,
    private val place: (HandSpot, Int) -> Float?,
) {
    var spot: HandSpot? by mutableStateOf(null)

    val slide = Animatable(0f)

    val presence = Animatable(0f)

    fun y(): Float? {
        val spot = spot ?: return null
        val row = list.layoutInfo.visibleItemsInfo.firstOrNull { it.key == spot.key } ?: return null
        val inside = place(spot, row.size) ?: return null
        return row.offset + inside
    }
}

@Composable
internal fun rememberMarginHand(
    list: LazyListState,
    place: (HandSpot, Int) -> Float?,
    spot: () -> HandSpot?,
): MarginHandState {
    val placed by rememberUpdatedState(place)
    val spotted by rememberUpdatedState(spot)
    val state =
        remember(list) { MarginHandState(list) { at, size -> placed(at, size) } }
    val now by remember { derivedStateOf { spotted() } }
    LaunchedEffect(state) {
        snapshotFlow { now }
            .collect { next ->
                val before = state.y()?.plus(state.slide.value)
                state.spot = next
                val after = state.y()
                if (before != null && after != null) state.slide.snapTo(before - after)
                else state.slide.snapTo(0f)
            }
    }
    LaunchedEffect(state, state.spot) { state.slide.animateTo(0f, CapMotion.smooth()) }
    LaunchedEffect(state, state.spot != null) {
        state.presence.animateTo(if (state.spot != null) 1f else 0f, CapMotion.snappy())
    }
    return state
}

@Composable
internal fun Modifier.marginHand(
    state: MarginHandState,
    list: LazyListState,
    headerKey: Any,
): Modifier {
    val red = CapTheme.colors.playhead
    return drawWithContent {
        drawContent()
        val y = (state.y() ?: return@drawWithContent) + state.slide.value
        val header = list.layoutInfo.visibleItemsInfo.firstOrNull { it.key == headerKey }
        val ceiling = if (header == null) 0f else (header.offset + header.size).toFloat()
        if (y < ceiling + HAND_STROKE.toPx() || y > size.height) return@drawWithContent
        drawHand(red, y, state.presence.value)
    }
}

private fun DrawScope.drawHand(
    color: Color,
    y: Float,
    presence: Float,
) {
    val stroke = HAND_STROKE.toPx()
    val reach = HAND_LENGTH.toPx() * presence
    if (reach <= 0f) return
    val rtl = layoutDirection == LayoutDirection.Rtl
    val edge = if (rtl) size.width else 0f
    val tip = if (rtl) size.width - reach else reach
    drawLine(color, Offset(edge, y), Offset(tip, y), stroke, StrokeCap.Round)
}

private val HAND_STROKE = 3.dp
private val HAND_LENGTH = 12.dp
