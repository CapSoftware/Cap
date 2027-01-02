package so.cap.mobile.designsystem

import androidx.compose.animation.AnimatedVisibilityScope
import androidx.compose.animation.ExperimentalSharedTransitionApi
import androidx.compose.animation.SharedTransitionLayout
import androidx.compose.animation.SharedTransitionScope
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.geometry.toRect
import androidx.compose.ui.graphics.Outline
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.LayoutDirection
import androidx.navigation3.runtime.NavEntryDecorator
import androidx.navigation3.ui.LocalNavAnimatedContentScope
import kotlin.math.max
import kotlin.math.min
import kotlinx.coroutines.flow.dropWhile
import kotlinx.coroutines.flow.first

@OptIn(ExperimentalSharedTransitionApi::class)
val LocalCapSharedScope = staticCompositionLocalOf<SharedTransitionScope?> { null }

internal val LocalCapSharedVisibility = compositionLocalOf<AnimatedVisibilityScope?> { null }

@OptIn(ExperimentalSharedTransitionApi::class)
@Composable
fun CapSharedLayout(modifier: Modifier = Modifier, content: @Composable BoxScope.() -> Unit) {
    SharedTransitionLayout(modifier) {
        CompositionLocalProvider(LocalCapSharedScope provides this) {
            Box(Modifier.fillMaxSize(), content = content)
        }
    }
}

@Composable
internal fun <T : Any> rememberCapSharedDecorator(): NavEntryDecorator<T> = remember {
    NavEntryDecorator { entry ->
        CompositionLocalProvider(
            LocalCapSharedVisibility provides LocalNavAnimatedContentScope.current
        ) {
            entry.Content()
        }
    }
}

@OptIn(ExperimentalSharedTransitionApi::class)
@Composable
fun Modifier.capShared(
    key: Any,
    shape: Shape = RoundedCornerShape(CapTheme.thumbnailRadius),
): Modifier {
    val shared = LocalCapSharedScope.current ?: return this
    val visibility = LocalCapSharedVisibility.current ?: return this
    return with(shared) {
        this@capShared.sharedElement(
            sharedContentState = rememberSharedContentState(key),
            animatedVisibilityScope = visibility,
            boundsTransform = { _, _ -> CapMotion.smooth(Rect(1f, 1f, 1f, 1f)) },
            clipInOverlayDuringTransition = OverlayClip(shape),
        )
    }
}

/**
 * A circle on one page that becomes a card on the next, [aspect] wide for its height and with
 * corners as round as [corner], a share of its short side. Each page keeps drawing its own at full
 * size, so nothing is squeezed on the way.
 */
@OptIn(ExperimentalSharedTransitionApi::class)
@Composable
internal fun Modifier.capGrown(key: Any, aspect: Float = 1f, corner: Float = 0.5f): Modifier {
    val shared = LocalCapSharedScope.current ?: return this
    val visibility = LocalCapSharedVisibility.current ?: return this
    val shape = remember(aspect, corner) { CircleToCard(aspect, corner) }
    return with(shared) {
        this@capGrown.sharedBounds(
            sharedContentState = rememberSharedContentState(key),
            animatedVisibilityScope = visibility,
            enter = fadeIn(CapMotion.fade()),
            exit = fadeOut(CapMotion.fade()),
            boundsTransform = { _, _ -> CapMotion.smooth(Rect(1f, 1f, 1f, 1f)) },
            resizeMode = SharedTransitionScope.ResizeMode.scaleToBounds(ContentScale.Crop),
            clipInOverlayDuringTransition = OverlayClip(shape),
        )
    }
}

/** Round while it is square, and the card's own corners once it has the card's proportions. */
private class CircleToCard(aspect: Float, private val corner: Float) : Shape {
    private val long = max(aspect, 1 / aspect)

    override fun createOutline(
        size: Size,
        layoutDirection: LayoutDirection,
        density: Density,
    ): Outline {
        val short = min(size.width, size.height).coerceAtLeast(1f)
        val now = max(size.width, size.height) / short
        val share = if (long < 1.05f) 1f else ((now - 1) / (long - 1)).coerceIn(0f, 1f)
        val radius = short * (0.5f + (corner - 0.5f) * share)
        return Outline.Rounded(RoundRect(size.toRect(), CornerRadius(radius)))
    }
}

/** True until what is on its way between two pages has arrived. */
@OptIn(ExperimentalSharedTransitionApi::class)
@Composable
internal fun isArriving(): Boolean {
    val shared = LocalCapSharedScope.current ?: return false
    var arrived by remember { mutableStateOf(false) }
    LaunchedEffect(shared) {
        snapshotFlow { shared.isTransitionActive }.dropWhile { !it }.first { !it }
        arrived = true
    }
    return !arrived
}
