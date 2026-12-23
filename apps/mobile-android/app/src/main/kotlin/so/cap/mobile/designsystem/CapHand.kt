package so.cap.mobile.designsystem

import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.withTransform
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

// The hand on the minute dial and every playhead are the same object: a flag that comes to a
// point on the stem it marks time with.
fun DrawScope.drawCapHand(
    tip: Offset,
    length: Float,
    color: Color,
    headWidth: Dp = 14.dp,
    stemWidth: Dp = 2.dp,
    angle: Float = 0f,
) {
    val unit = headWidth.toPx() / HEAD_WIDTH
    val head = headPath(unit)
    val stem = stemWidth.toPx()
    withTransform({
        rotate(angle, tip)
        translate(tip.x, tip.y - length)
    }) {
        drawRoundRect(
            color = color,
            topLeft = Offset(-stem / 2, STEM_START * unit),
            size = Size(stem, (length - STEM_START * unit).coerceAtLeast(0f)),
            cornerRadius = CornerRadius(stem / 2),
        )
        drawPath(head, color)
    }
}

private fun headPath(unit: Float) =
    Path().apply {
        fun x(value: Float) = (value - HEAD_WIDTH / 2) * unit
        fun y(value: Float) = value * unit
        moveTo(x(0f), y(5f))
        quadraticTo(x(0f), y(0f), x(5f), y(0f))
        lineTo(x(23f), y(0f))
        quadraticTo(x(28f), y(0f), x(28f), y(5f))
        lineTo(x(28f), y(22f))
        lineTo(x(14f), y(35f))
        lineTo(x(0f), y(22f))
        close()
    }

private const val HEAD_WIDTH = 28f
private const val STEM_START = 30f
