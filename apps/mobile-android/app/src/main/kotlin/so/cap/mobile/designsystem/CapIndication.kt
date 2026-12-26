package so.cap.mobile.designsystem

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.spring
import androidx.compose.foundation.IndicationNodeFactory
import androidx.compose.foundation.interaction.FocusInteraction
import androidx.compose.foundation.interaction.InteractionSource
import androidx.compose.foundation.interaction.PressInteraction
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.geometry.toRect
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Paint
import androidx.compose.ui.graphics.drawscope.ContentDrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.node.DelegatableNode
import androidx.compose.ui.node.DrawModifierNode
import androidx.compose.ui.node.invalidateDraw
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch

// A ripple fills the whole touch target, so a switch drawn inside a larger square showed a grey
// box while pressed. Moving the control's own pixels keeps the press within what is drawn.
//
// Letting the page through softens a colour, but turns black or white into grey, so a control of
// either keeps a [pressedAlpha] of its own.
class CapPressIndication(
    private val focusColor: Color,
    private val pressedAlpha: Float = CapMotion.PRESSED_ALPHA,
) : IndicationNodeFactory {
    override fun create(interactionSource: InteractionSource): DelegatableNode =
        CapPressNode(interactionSource, focusColor, pressedAlpha)

    override fun equals(other: Any?): Boolean =
        other is CapPressIndication &&
            other.focusColor == focusColor &&
            other.pressedAlpha == pressedAlpha

    override fun hashCode(): Int = 31 * focusColor.hashCode() + pressedAlpha.hashCode()
}

private class CapPressNode(
    private val interactionSource: InteractionSource,
    private val focusColor: Color,
    private val pressedAlpha: Float,
) : Modifier.Node(), DrawModifierNode {
    private val depth = Animatable(0f)
    private val layerPaint = Paint()
    private var focused = false
    private var pressing: Job? = null

    override fun onAttach() {
        coroutineScope.launch {
            val presses = mutableListOf<PressInteraction.Press>()
            val focuses = mutableListOf<FocusInteraction.Focus>()
            interactionSource.interactions.collect { interaction ->
                when (interaction) {
                    is PressInteraction.Press -> {
                        presses += interaction
                        press()
                    }
                    is PressInteraction.Release -> {
                        presses -= interaction.press
                        if (presses.isEmpty()) release()
                    }
                    is PressInteraction.Cancel -> {
                        presses -= interaction.press
                        if (presses.isEmpty()) release()
                    }
                    is FocusInteraction.Focus -> focuses += interaction
                    is FocusInteraction.Unfocus -> focuses -= interaction.focus
                }
                if (focuses.isNotEmpty() != focused) {
                    focused = focuses.isNotEmpty()
                    invalidateDraw()
                }
            }
        }
    }

    private fun press() {
        pressing = coroutineScope.launch { depth.animateTo(1f, PressIn) }
    }

    // A quick tap is released before the press has been drawn, so the press always finishes first.
    private fun release() {
        val pressed = pressing
        coroutineScope.launch {
            pressed?.join()
            if (pressing === pressed) depth.animateTo(0f, CapMotion.bouncy())
        }
    }

    override fun ContentDrawScope.draw() {
        val value = depth.value
        if (value == 0f || size.minDimension <= 0f) {
            drawContent()
        } else {
            val inset = (PRESS_TRAVEL.toPx() / size.width).coerceIn(MIN_SHRINK, MAX_SHRINK)
            layerPaint.alpha = (1f - (1f - pressedAlpha) * value).coerceIn(0f, 1f)
            val canvas = drawContext.canvas
            canvas.saveLayer(size.toRect().inflate(LAYER_OVERFLOW.toPx()), layerPaint)
            scale(1f - inset * value) { this@draw.drawContent() }
            canvas.restore()
        }
        if (focused) {
            val stroke = CapTheme.focusStroke.toPx()
            val outset = CapTheme.focusGap.toPx() + stroke / 2
            drawRoundRect(
                color = focusColor,
                topLeft = Offset(-outset, -outset),
                size = Size(size.width + 2 * outset, size.height + 2 * outset),
                cornerRadius = CornerRadius(CapTheme.controlRadius.toPx() + outset),
                style = Stroke(stroke),
            )
        }
    }

    private companion object {
        val LAYER_OVERFLOW = 16.dp
        val PRESS_TRAVEL = 5.dp
        const val MIN_SHRINK = 0.01f
        const val MAX_SHRINK = 0.09f
        val PressIn =
            spring<Float>(dampingRatio = 1f, stiffness = 3200f, visibilityThreshold = 0.02f)
    }
}
