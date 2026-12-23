package so.cap.mobile.features.screenshot

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.dp
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt
import so.cap.kit.Annotation
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme

data class BubblePlace(val at: Offset, val upright: Boolean)

/**
 * Beside the picture when the stage has room there, next to the mark it belongs to, or else on its
 * backdrop beside the [shot]. Only a shot that fills the stage has the buttons on it, clear of the
 * mark.
 */
fun bubblePlace(
    mark: Rect,
    picture: Rect,
    shot: Rect,
    stage: Size,
    long: Float,
    short: Float,
    edge: Float,
): BubblePlace {
    fun within(at: Float, length: Float, room: Float) =
        at.coerceIn(edge, max(edge, room - edge - length))
    val y = within(mark.center.y - long / 2, long, stage.height)
    val x = within(mark.center.x - long / 2, long, stage.width)
    fun beside(room: Float) = min(edge * 2, (room - short) / 2)
    val needed = short + edge / 4
    for (kept in listOf(picture, shot)) {
        val left = kept.left
        val right = stage.width - kept.right
        if (max(left, right) >= needed) {
            val onLeft = left >= needed && (right < needed || mark.center.x < kept.center.x)
            val at = if (onLeft) left - beside(left) - short else kept.right + beside(right)
            return BubblePlace(Offset(at, y), upright = true)
        }
        val above = kept.top
        val below = stage.height - kept.bottom
        if (max(above, below) >= needed) {
            val onTop = above >= needed && (below < needed || mark.center.y < kept.center.y)
            val at = if (onTop) above - beside(above) - short else kept.bottom + beside(below)
            return BubblePlace(Offset(x, at), upright = false)
        }
    }
    val gap = edge * 2
    val over = mark.top - gap - short
    val under = mark.bottom + gap
    val at =
        when {
            over >= edge -> over
            under + short <= stage.height - edge -> under
            else -> mark.center.y - short / 2
        }
    return BubblePlace(Offset(x, within(at, short, stage.height)), upright = false)
}

@Composable
fun MarkBubble(
    model: ScreenshotEditorModel,
    viewport: ScreenshotViewport,
    content: Rect,
    hand: Hand,
) {
    val mark = if (model.busy || hand.down) null else model.selectedAnnotation
    var last by remember { mutableStateOf<Annotation?>(null) }
    if (mark != null) last = mark
    AnimatedVisibility(
        mark != null && model.editingText == null,
        enter = fadeIn(CapMotion.fade()),
        exit = fadeOut(CapMotion.fade()),
    ) {
        val name = last?.kind?.let { stringResource(it.label).lowercase() }.orEmpty()
        Layout(
            content = {
                Box(Modifier.background(CapTheme.colors.tray, CircleShape))
                CapIconButton(
                    CapIcons.Copy,
                    stringResource(R.string.screenshot_duplicate, name),
                    { last?.let { model.duplicate(it.id) } },
                    Modifier.testTag("screenshot-duplicate"),
                    tint = Color.White,
                )
                CapIconButton(
                    CapIcons.Delete,
                    stringResource(R.string.screenshot_delete_annotation, name),
                    { last?.let { model.delete(it.id) } },
                    Modifier.testTag("screenshot-delete"),
                    tint = Color.White,
                )
            }
        ) { (tray, first, second), constraints ->
            val buttons = listOf(first, second).map { it.measure(Constraints()) }
            val inset = 4.dp.roundToPx()
            val button = buttons.maxOf { max(it.width, it.height) }
            val long = button * 2 + inset * 2
            val stage = Size(constraints.maxWidth.toFloat(), constraints.maxHeight.toFloat())
            layout(constraints.maxWidth, constraints.maxHeight) {
                val held = last ?: return@layout
                fun onStage(box: Rect) =
                    Rect(
                        viewport.toStage(box.left.toDouble(), box.top.toDouble()),
                        viewport.toStage(box.right.toDouble(), box.bottom.toDouble()),
                    )
                val place =
                    bubblePlace(
                        viewport.space(held),
                        onStage(content),
                        onStage(model.finished.visible.toRect()),
                        stage,
                        long.toFloat(),
                        button.toFloat(),
                        8.dp.toPx(),
                    )
                val x = place.at.x.roundToInt()
                val y = place.at.y.roundToInt()
                val size = if (place.upright) button to long else long to button
                tray.measure(Constraints.fixed(size.first, size.second)).place(x, y)
                buttons.forEachIndexed { index, placed ->
                    val along = inset + button * index
                    if (place.upright) placed.place(x, y + along) else placed.place(x + along, y)
                }
            }
        }
    }
}
