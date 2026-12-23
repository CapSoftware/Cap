package so.cap.mobile.designsystem

import androidx.annotation.DrawableRes
import androidx.compose.animation.core.MutableTransitionState
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.rememberTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.DpOffset
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntRect
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Popup
import androidx.compose.ui.window.PopupPositionProvider
import androidx.compose.ui.window.PopupProperties

@Composable
fun CapMenu(
    expanded: Boolean,
    onDismiss: () -> Unit,
    modifier: Modifier = Modifier,
    offset: DpOffset = DpOffset(0.dp, 4.dp),
    content: @Composable ColumnScope.() -> Unit,
) {
    val open = remember { MutableTransitionState(false) }
    open.targetState = expanded
    if (!open.currentState && !open.targetState) return
    val density = LocalDensity.current
    val placement = remember(density, offset) { MenuPlacement(density, offset) }
    Popup(
        popupPositionProvider = placement,
        onDismissRequest = onDismiss,
        properties = PopupProperties(focusable = true, clippingEnabled = false),
    ) {
        val transition = rememberTransition(open, label = "menu")
        val scale by
            transition.animateFloat({ CapMotion.snappy() }, label = "menuScale") {
                if (it) 1f else CLOSED_SCALE
            }
        val alpha by
            transition.animateFloat({ tween(FADE_MILLIS) }, label = "menuAlpha") {
                if (it) 1f else 0f
            }
        CapRaisedTheme {
            val colors = CapTheme.colors
            val shape = RoundedCornerShape(18.dp)
            // The shadow fades with the menu only while both are inside the layer that fades.
            Box(
                Modifier.graphicsLayer {
                        this.alpha = alpha
                        scaleX = scale
                        scaleY = scale
                        transformOrigin = placement.origin
                    }
                    .pointerInput(onDismiss) { detectTapGestures { onDismiss() } }
                    .padding(SHADOW_ROOM)
            ) {
                Column(
                    modifier =
                        modifier
                            .widthIn(min = 216.dp, max = 320.dp)
                            .width(IntrinsicSize.Max)
                            .shadow(
                                elevation = 14.dp,
                                shape = shape,
                                ambientColor = MENU_SHADOW,
                                spotColor = MENU_SHADOW,
                            )
                            .background(colors.canvas)
                            .then(
                                if (colors.isDark) {
                                    Modifier.border(CapTheme.hairline, colors.hairline, shape)
                                } else {
                                    Modifier
                                }
                            )
                            .verticalScroll(rememberScrollState())
                            .padding(vertical = 6.dp),
                    content = content,
                )
            }
        }
    }
}

private class MenuPlacement(density: Density, offset: DpOffset) : PopupPositionProvider {
    private val room = with(density) { SHADOW_ROOM.roundToPx() }
    private val side = with(density) { 12.dp.roundToPx() }
    private val end = with(density) { 48.dp.roundToPx() }
    private val shift = with(density) { IntOffset(offset.x.roundToPx(), offset.y.roundToPx()) }

    var origin by mutableStateOf(TransformOrigin(0f, 0f))
        private set

    override fun calculatePosition(
        anchorBounds: IntRect,
        windowSize: IntSize,
        layoutDirection: LayoutDirection,
        popupContentSize: IntSize,
    ): IntOffset {
        val width = popupContentSize.width - room * 2
        val height = popupContentSize.height - room * 2
        val leftward = anchorBounds.right - shift.x - width
        val rightward = anchorBounds.left + shift.x
        val fitsRightward = rightward + width <= windowSize.width - side
        val fitsLeftward = leftward >= side
        val fromLeft =
            if (layoutDirection == LayoutDirection.Ltr) fitsRightward || !fitsLeftward
            else fitsRightward && !fitsLeftward
        val x =
            (if (fromLeft) rightward else leftward).coerceIn(
                side,
                maxOf(side, windowSize.width - side - width),
            )
        val below = anchorBounds.bottom + shift.y
        val above = anchorBounds.top - shift.y - height
        val upward = below + height > windowSize.height - end && above >= end
        val y =
            if (upward) above else below.coerceAtMost(maxOf(end, windowSize.height - end - height))
        origin =
            TransformOrigin(
                pivotFractionX = edge(fromLeft, width, popupContentSize.width),
                pivotFractionY = edge(!upward, height, popupContentSize.height),
            )
        return IntOffset(x - room, y - room)
    }

    private fun edge(first: Boolean, inner: Int, outer: Int): Float =
        if (outer == 0) 0f else (if (first) room else room + inner) / outer.toFloat()
}

private val SHADOW_ROOM = 24.dp
private val MENU_SHADOW = Color.Black.copy(alpha = 0.55f)
private const val CLOSED_SCALE = 0.86f
private const val FADE_MILLIS = 90

@Composable
fun CapMenuItem(
    text: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    @DrawableRes icon: Int? = null,
    detail: String? = null,
    selected: Boolean? = null,
    enabled: Boolean = true,
) {
    val colors = CapTheme.colors
    val ink = if (enabled) colors.onCanvas else colors.onCanvasSecondary.copy(alpha = 0.6f)
    Row(
        modifier =
            modifier
                .fillMaxWidth()
                .defaultMinSize(minHeight = CapTheme.touchTarget)
                .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
                .semantics { if (selected != null) this.selected = selected }
                .padding(horizontal = 16.dp, vertical = 8.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (icon != null) {
            Icon(
                painterResource(icon),
                contentDescription = null,
                modifier = Modifier.size(capIconSize(20.dp)),
                tint = ink,
            )
        }
        Column(Modifier.weight(1f)) {
            Text(text, color = ink, style = CapType.control)
            if (detail != null) {
                Text(detail, color = colors.onCanvasSecondary, style = CapType.caption)
            }
        }
        if (selected == true) {
            Icon(
                painterResource(CapIcons.Check),
                contentDescription = null,
                modifier = Modifier.size(capIconSize(20.dp)),
                tint = colors.link,
            )
        }
    }
}

@Composable
fun CapMenuDivider() {
    Box(
        Modifier.padding(vertical = 6.dp)
            .fillMaxWidth()
            .height(CapTheme.hairline)
            .background(CapTheme.colors.hairline)
    )
}
