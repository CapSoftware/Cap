package so.cap.mobile.features.record

import androidx.annotation.DrawableRes
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

internal enum class ActionTone {
    Go,
    Strong,
    Quiet,
}

internal sealed interface ActionGlyph {
    data object Record : ActionGlyph

    data object Stop : ActionGlyph

    data class Icon(@DrawableRes val id: Int) : ActionGlyph
}

internal class RecorderAction(
    val label: String,
    val glyph: ActionGlyph?,
    val tone: ActionTone,
    val enabled: Boolean = true,
    val description: String = label,
    val state: String? = null,
    val tag: String = "recorder-shutter",
    val onClick: () -> Unit,
)

internal val RecorderActionHeight = 64.dp

/**
 * One button that changes what it says and, while recording, makes room for a second. Without a
 * [primary] it keeps its place but is gone.
 */
@Composable
internal fun RecorderActionBar(
    primary: RecorderAction?,
    leading: RecorderAction?,
    modifier: Modifier = Modifier,
) {
    var kept by remember { mutableStateOf(leading) }
    if (leading != null) kept = leading
    var said by remember { mutableStateOf(primary) }
    if (primary != null) said = primary
    val present by
        animateFloatAsState(
            if (primary != null) 1f else 0f,
            CapMotion.fade(),
            label = "recorder-action-present",
        )
    val room by
        animateFloatAsState(
            if (leading != null) 1f else 0f,
            CapMotion.smooth(),
            label = "recorder-action-room",
            finishedListener = { if (it == 0f) kept = null },
        )
    Layout(
        modifier = modifier.fillMaxWidth(),
        content = {
            Box(
                Modifier.graphicsLayer { alpha = present }
                    .then(if (primary == null) Modifier.clearAndSetSemantics {} else Modifier)
            ) {
                said?.let { ActionButton(it, enabled = primary?.enabled == true) }
            }
            kept?.let { action ->
                Box(Modifier.graphicsLayer { alpha = ((room - .4f) / .6f).coerceIn(0f, 1f) }) {
                    ActionButton(action, enabled = leading != null)
                }
            }
        },
    ) { children, constraints ->
        val width = constraints.maxWidth
        val gap = minOf(12.dp.roundToPx(), width)
        val half = (width - gap) / 2
        val taken = (room.coerceIn(0f, 1f) * (half + gap)).roundToInt()
        val main = children[0].measure(Constraints.fixedWidth(width - taken))
        val side = children.getOrNull(1)?.measure(Constraints.fixedWidth(half))
        val height = maxOf(main.height, side?.height ?: 0)
        layout(width, height) {
            side?.placeRelative(taken - gap - half, 0)
            main.placeRelative(taken, 0)
        }
    }
}

@Composable
private fun ActionButton(action: RecorderAction, enabled: Boolean = action.enabled) {
    val colors = CapTheme.colors
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val press by
        animateFloatAsState(if (pressed) .975f else 1f, CapMotion.snappy(), label = "action-press")
    val fill by
        animateColorAsState(
            when {
                !action.enabled -> colors.panel
                action.tone == ActionTone.Go -> colors.action
                action.tone == ActionTone.Strong -> colors.onCanvas
                else -> colors.panel
            },
            CapMotion.fade(),
            label = "action-fill",
        )
    val ink by
        animateColorAsState(
            when {
                !action.enabled -> colors.onCanvasSecondary
                action.tone == ActionTone.Go -> colors.onAction
                action.tone == ActionTone.Strong -> colors.canvas
                else -> colors.onCanvas
            },
            CapMotion.fade(),
            label = "action-ink",
        )
    Box(
        Modifier.fillMaxWidth()
            .heightIn(min = RecorderActionHeight)
            .graphicsLayer {
                scaleX = press
                scaleY = press
            }
            .clip(RoundedCornerShape(20.dp))
            .background(fill)
            .testTag(action.tag)
            .clickable(
                interactionSource = interaction,
                indication = null,
                enabled = enabled && action.enabled,
                role = Role.Button,
                onClickLabel = action.label,
                onClick = action.onClick,
            )
            .semantics {
                contentDescription = action.description
                action.state?.let { stateDescription = it }
            }
            .padding(horizontal = 12.dp, vertical = 8.dp),
        contentAlignment = Alignment.Center,
    ) {
        AnimatedContent(
            action.label to action.glyph,
            transitionSpec = {
                (fadeIn(CapMotion.fade()) +
                    slideInVertically(CapMotion.snappy()) { it / 3 }) togetherWith
                    (fadeOut(CapMotion.fade()) + slideOutVertically(CapMotion.snappy()) { -it / 3 })
            },
            contentAlignment = Alignment.Center,
            label = "action-label",
        ) { (label, glyph) ->
            Row(
                horizontalArrangement = Arrangement.spacedBy(12.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                glyph?.let { Glyph(it, ink) }
                Text(label, style = CapType.control, color = ink, textAlign = TextAlign.Center)
            }
        }
    }
}

@Composable
private fun Glyph(glyph: ActionGlyph, ink: Color) {
    when (glyph) {
        is ActionGlyph.Icon ->
            Icon(painterResource(glyph.id), null, Modifier.size(22.dp), tint = ink)
        ActionGlyph.Record ->
            Canvas(Modifier.size(24.dp)) {
                drawCircle(ink, size.width / 2f - 1.dp.toPx(), style = Stroke(2.dp.toPx()))
                drawCircle(ink, 6.5.dp.toPx())
            }
        ActionGlyph.Stop -> {
            val red = CapTheme.colors.playhead
            Canvas(Modifier.size(24.dp)) {
                val side = 14.dp.toPx()
                drawRoundRect(
                    red,
                    Offset((size.width - side) / 2f, (size.height - side) / 2f),
                    Size(side, side),
                    CornerRadius(3.5.dp.toPx()),
                )
            }
        }
    }
}
