package so.cap.mobile.features.analytics

import androidx.compose.animation.core.Animatable
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.remember
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.drawText
import so.cap.mobile.designsystem.CapMotion

internal class Statement(val total: Int?, val caption: String, val detail: String)

// The number and its sentence turning into the next: what was said is gone before the new words
// and digits show, so the two are never read together. What didn't change stays as it is.
@Stable
internal class NumberRoll(val from: Statement?, val to: Statement) {
    val progress = Animatable(if (from == null) 1f else 0f)

    // The first number has none to wait for.
    fun coming(): Float =
        if (from != null && from.total == null) (progress.value / HANDOVER).part()
        else arriving(progress.value)

    fun going(): Float = if (from == null) 0f else leaving(progress.value)
}

@Composable
internal fun rememberNumberRoll(total: Int?, caption: String, detail: String): NumberRoll {
    val shown = remember { arrayOfNulls<Statement>(1) }
    val roll =
        remember(total, caption, detail) {
            NumberRoll(shown[0], Statement(total, caption, detail))
        }
    SideEffect { shown[0] = roll.to }
    LaunchedEffect(roll) { roll.progress.animateTo(1f, CapMotion.snappy()) }
    return roll
}

internal fun DrawScope.drawNumber(digits: List<TextLayoutResult>, height: Float) {
    var x = 0f
    for (digit in digits) {
        drawText(digit, topLeft = Offset(x, (height - digit.size.height) / 2))
        x += digit.size.width
    }
}

// The digits move up for more and down for less. In a number of the same length a digit that
// doesn't change stays where it is.
internal fun DrawScope.drawRoll(
    from: String,
    to: String,
    isMore: Boolean,
    roll: NumberRoll,
    digit: (Char) -> TextLayoutResult,
    height: Float,
) {
    val going = roll.going()
    val coming = roll.coming()
    val travel = height * ROLL * if (isMore) 1f else -1f
    fun draw(text: String, other: String, alpha: Float, shift: Float) {
        var x = 0f
        text.forEachIndexed { index, character ->
            val layout = digit(character)
            val stays =
                character.isDigit() && text.length == other.length && character == other[index]
            val part = if (stays) 1f else alpha
            if (part > 0f && !(stays && text === from)) {
                drawText(
                    layout,
                    topLeft =
                        Offset(
                            x,
                            (height - layout.size.height) / 2 + if (stays) 0f else shift,
                        ),
                    alpha = part,
                )
            }
            x += layout.size.width
        }
    }
    draw(from, to, going, -travel * (1f - going))
    draw(to, from, coming, travel * (1f - coming))
}

// As far as the digits can go without touching the words under them.
private const val ROLL = 0.1f
