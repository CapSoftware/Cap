package so.cap.mobile.designsystem

import androidx.compose.animation.core.Animatable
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
import androidx.compose.ui.node.DelegatableNode
import androidx.compose.ui.node.DrawModifierNode
import androidx.compose.ui.node.invalidateDraw
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch

// A ripple fills the whole touch target, so a switch drawn inside a larger square showed a grey
// box while pressed. Fading the control's own pixels keeps the press within what is drawn.
class CapPressIndication(private val focusColor: Color) : IndicationNodeFactory {
    override fun create(interactionSource: InteractionSource): DelegatableNode =
        CapPressNode(interactionSource, focusColor)

    override fun equals(other: Any?): Boolean =
        other is CapPressIndication && other.focusColor == focusColor

    override fun hashCode(): Int = focusColor.hashCode()
}

private class CapPressNode(
    private val interactionSource: InteractionSource,
    private val focusColor: Color,
) : Modifier.Node(), DrawModifierNode {
    private val alpha = Animatable(1f)
    private val layerPaint = Paint()
    private var focused = false

    override fun onAttach() {
        coroutineScope.launch {
            val presses = mutableListOf<PressInteraction.Press>()
            val focuses = mutableListOf<FocusInteraction.Focus>()
            interactionSource.interactions.collect { interaction ->
                when (interaction) {
                    is PressInteraction.Press -> presses += interaction
                    is PressInteraction.Release -> presses -= interaction.press
                    is PressInteraction.Cancel -> presses -= interaction.press
                    is FocusInteraction.Focus -> focuses += interaction
                    is FocusInteraction.Unfocus -> focuses -= interaction.focus
                }
                if (focuses.isNotEmpty() != focused) {
                    focused = focuses.isNotEmpty()
                    invalidateDraw()
                }
                launch {
                    if (presses.isEmpty()) alpha.animateTo(1f, CapMotion.colour())
                    else alpha.snapTo(CapMotion.PRESSED_ALPHA)
                }
            }
        }
    }

    override fun ContentDrawScope.draw() {
        val value = alpha.value
        if (value < 1f) {
            layerPaint.alpha = value
            val canvas = drawContext.canvas
            canvas.saveLayer(size.toRect().inflate(LAYER_OVERFLOW.toPx()), layerPaint)
            drawContent()
            canvas.restore()
        } else {
            drawContent()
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
    }
}
