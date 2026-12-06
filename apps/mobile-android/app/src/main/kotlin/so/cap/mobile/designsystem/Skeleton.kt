package so.cap.mobile.designsystem

import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Modifier
import androidx.compose.ui.MotionDurationScale
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.text.TextStyle

private const val SKELETON_FILL_ALPHA = 0.12f

@Composable
fun Modifier.shimmering(): Modifier {
    val durationScale = rememberCoroutineScope().coroutineContext[MotionDurationScale]
    if (durationScale?.scaleFactor == 0f) return this
    val alpha by
        rememberInfiniteTransition()
            .animateFloat(
                initialValue = 1f,
                targetValue = CapMotion.SHIMMER_DIM_ALPHA,
                animationSpec = CapMotion.shimmer,
            )
    return graphicsLayer { this.alpha = alpha }
}

@Composable
fun SkeletonBlock(
    modifier: Modifier = Modifier,
    shape: Shape = RoundedCornerShape(CapTheme.thumbnailRadius),
) {
    Box(
        modifier.background(
            MaterialTheme.colorScheme.onSurface.copy(alpha = SKELETON_FILL_ALPHA),
            shape,
        )
    )
}

@Composable
fun SkeletonText(text: String, style: TextStyle, modifier: Modifier = Modifier) {
    val fill = MaterialTheme.colorScheme.onSurface.copy(alpha = SKELETON_FILL_ALPHA)
    Text(
        text = text,
        modifier =
            modifier
                .drawBehind {
                    val inset = size.height * 0.15f
                    val barHeight = size.height - inset * 2
                    drawRoundRect(
                        color = fill,
                        topLeft = Offset(0f, inset),
                        size = Size(size.width, barHeight),
                        cornerRadius = CornerRadius(barHeight / 4),
                    )
                }
                .clearAndSetSemantics {},
        color = Color.Transparent,
        maxLines = 1,
        style = style,
    )
}
