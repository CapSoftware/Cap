package so.cap.mobile.services.capture

import androidx.annotation.DrawableRes
import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.Outline
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionOnScreen
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.paneTitle
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.DpSize
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.toSize
import androidx.compose.ui.util.lerp
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit

@Stable
internal class CardState(val picture: ImageBitmap?, val length: String? = null) {
    /** The picture is in the card rather than on its way there. */
    var landed by mutableStateOf(false)

    /** How far the card has opened around its picture. */
    val opened = Animatable(0f)

    /** How much of what is beside the picture can still be seen once the card has been tapped. */
    val rest = Animatable(1f)

    /** What is left of the card's time, from 1 to 0. */
    val time = Animatable(1f)
    val leaving = Animatable(0f)
    var kept by mutableStateOf(false)
    var reaching by mutableStateOf(false)
    var done by mutableStateOf<CardAction?>(null)
    var failed by mutableStateOf(false)

    /** Where the picture sits on the screen. */
    var spot by mutableStateOf<Rect?>(null)
}

internal class CardAction(
    @DrawableRes val icon: Int,
    val label: String,
    val done: String? = null,
    val failed: String? = null,
    val ready: Boolean = true,
    val run: () -> Unit,
)

/** What is said above the actions: [now], in the room that the longest of [all] needs. */
internal class CardStatus(val now: Int, val all: List<Int>)

@Composable
internal fun CaptureCard(
    state: CardState,
    title: String,
    openLabel: String,
    status: CardStatus?,
    actions: List<CardAction>,
    reached: CardAction?,
    onOpen: () -> Unit,
    onKeep: () -> Unit,
    onDismiss: () -> Unit,
) {
    val colors = CapTheme.colors
    val keepLabel = stringResource(R.string.capture_card_keep)
    val dismissLabel = stringResource(R.string.capture_card_dismiss)
    val picture = pictureSize(state.picture)
    val ground = if (CapTheme.isDark) colors.panel else colors.canvas
    Row(
        Modifier.padding(CARD_MARGIN)
            .graphicsLayer {
                val open = state.opened.value
                alpha = if (state.landed || open > 0f) 1f - state.leaving.value else 0f
                translationX = state.leaving.value * 24.dp.toPx()
                shadowElevation = 10.dp.toPx() * open.coerceIn(0f, 1f) * state.rest.value
                shape = OpeningShape(open, picture)
                clip = true
            }
            .drawBehind { drawRect(ground, alpha = state.rest.value) }
            .then(
                if (CapTheme.isDark)
                    Modifier.border(
                        1.dp,
                        colors.onCanvas.copy(alpha = 0.12f),
                        RoundedCornerShape(CARD_RADIUS),
                    )
                else Modifier
            )
            .padding(INSET)
            .semantics {
                paneTitle = title
                liveRegion = LiveRegionMode.Polite
                customActions =
                    listOf(
                        CustomAccessibilityAction(keepLabel) {
                            onKeep()
                            true
                        },
                        CustomAccessibilityAction(dismissLabel) {
                            onDismiss()
                            true
                        },
                    )
            },
        verticalAlignment = Alignment.CenterVertically,
    ) {
        CardPicture(state, openLabel, onOpen)
        Column(
            Modifier.graphicsLayer {
                    alpha = ((state.opened.value - 0.35f) / 0.65f) * state.rest.value
                }
                .width(IntrinsicSize.Max)
                .padding(start = 4.dp)
        ) {
            if (status != null) {
                Box(
                    Modifier.fillMaxWidth()
                        .heightIn(min = CapTheme.touchTarget)
                        .padding(start = 12.dp, end = 16.dp),
                    contentAlignment = Alignment.CenterStart,
                ) {
                    status.all.forEach { Reserved(stringResource(it), CapType.secondary) }
                    Text(
                        stringResource(status.now),
                        color = colors.onCanvas,
                        style = CapType.secondary,
                    )
                }
            }
            actions.forEach { action ->
                CardRow(
                    action,
                    outcome =
                        when {
                            state.done !== action -> null
                            state.failed -> action.failed
                            else -> action.done
                        },
                    failed = state.failed,
                    dimmed =
                        !action.ready ||
                            state.done?.let { it !== action }
                                ?: (state.reaching && reached !== action),
                    reached = state.reaching && reached === action,
                )
            }
        }
    }
}

@Composable
private fun CardPicture(state: CardState, label: String, onOpen: () -> Unit) {
    val colors = CapTheme.colors
    val picture = state.picture
    val shape = RoundedCornerShape(PICTURE_RADIUS)
    Box(
        Modifier.size(pictureSize(picture))
            .onGloballyPositioned {
                state.spot = Rect(it.positionOnScreen(), it.size.toSize())
            }
            .graphicsLayer { alpha = if (state.landed) 1f else 0f }
            .clip(shape)
            .then(if (picture == null) Modifier.background(colors.viewer) else Modifier)
            .border(1.dp, colors.onCanvas.copy(alpha = 0.10f), shape)
            .clickable(role = Role.Button, onClick = onOpen)
            .semantics { contentDescription = label }
            .drawWithContent {
                drawContent()
                val left = state.time.value
                if (!state.kept && state.done == null && left < 1f) {
                    val inset = 12.dp.toPx()
                    val y = size.height - TIME_LINE.toPx()
                    drawLine(
                        colors.playhead,
                        Offset(inset, y),
                        Offset(inset + (size.width - 2 * inset) * left, y),
                        strokeWidth = 3.dp.toPx(),
                        cap = StrokeCap.Round,
                    )
                }
            }
    ) {
        if (picture != null) {
            Image(
                picture,
                null,
                Modifier.fillMaxSize(),
                contentScale = ContentScale.FillBounds,
                filterQuality = FilterQuality.Medium,
            )
        }
        if (state.length != null) {
            Text(
                state.length,
                Modifier.align(Alignment.BottomStart)
                    .padding(start = 6.dp, bottom = TIME_LINE * 2)
                    .clip(RoundedCornerShape(6.dp))
                    .background(Color.Black.copy(alpha = 0.72f))
                    .padding(horizontal = 6.dp, vertical = 1.dp),
                color = Color.White,
                style = CapType.secondary.monospacedDigit(),
            )
        }
    }
}

@Composable
private fun CardRow(
    action: CardAction,
    outcome: String?,
    failed: Boolean,
    dimmed: Boolean,
    reached: Boolean,
) {
    val colors = CapTheme.colors
    val color = if ((outcome != null && !failed) || reached) colors.link else colors.onCanvas
    Row(
        Modifier.fillMaxWidth()
            .clip(RoundedCornerShape(PICTURE_RADIUS))
            .clickable(enabled = action.ready, role = Role.Button, onClick = action.run)
            .heightIn(min = CapTheme.touchTarget)
            .padding(start = 12.dp, end = 16.dp)
            .alpha(if (dimmed) 0.35f else 1f),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Icon(
            painterResource(
                when {
                    outcome == null -> action.icon
                    failed -> CapIcons.Error
                    else -> CapIcons.Check
                }
            ),
            null,
            Modifier.size(20.dp),
            tint = color,
        )
        Box {
            listOfNotNull(action.done, action.failed).forEach { Reserved(it, CapType.control) }
            Text(outcome ?: action.label, color = color, style = CapType.control, maxLines = 1)
        }
    }
}

/** Holds the room [words] need, so the card keeps its width when it comes to say them. */
@Composable
private fun Reserved(words: String, style: TextStyle) =
    Text(words, Modifier.alpha(0f).clearAndSetSemantics {}, style = style, maxLines = 1)

/** From the picture alone, at 0, to the whole card, at 1. */
private class OpeningShape(private val open: Float, private val picture: DpSize) : Shape {
    override fun createOutline(
        size: Size,
        layoutDirection: LayoutDirection,
        density: Density,
    ): Outline =
        with(density) {
            val inset = INSET.toPx()
            val pictureHeight = picture.height.toPx()
            val at = open.coerceAtLeast(0f)
            val width = lerp(inset + picture.width.toPx(), size.width, at).coerceAtMost(size.width)
            val top = lerp((size.height - pictureHeight) / 2, 0f, at.coerceAtMost(1f))
            val start = lerp(inset, 0f, at.coerceAtMost(1f))
            val left = if (layoutDirection == LayoutDirection.Ltr) start else size.width - width
            val right = if (layoutDirection == LayoutDirection.Ltr) width else size.width - start
            Outline.Rounded(
                RoundRect(
                    left,
                    top,
                    maxOf(right, left),
                    size.height - top,
                    CornerRadius(lerp(PICTURE_RADIUS.toPx(), CARD_RADIUS.toPx(), at)),
                )
            )
        }
}

/** The whole picture in its own shape, as large as [PICTURE_ROOM] lets it be. */
private fun pictureSize(picture: ImageBitmap?): DpSize {
    val shape = if (picture == null) 9f / 16 else picture.width.toFloat() / picture.height
    val room = PICTURE_ROOM
    return if (shape > room.width / room.height) DpSize(room.width, room.width / shape)
    else DpSize(room.height * shape, room.height)
}

internal val CARD_MARGIN = 16.dp
private val PICTURE_ROOM = DpSize(168.dp, 144.dp)
internal val PICTURE_RADIUS = 14.dp
private val CARD_RADIUS = 22.dp
private val INSET = 8.dp
private val TIME_LINE = 7.dp
