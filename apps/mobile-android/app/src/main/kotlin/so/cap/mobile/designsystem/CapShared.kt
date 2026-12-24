package so.cap.mobile.designsystem

import androidx.compose.animation.AnimatedVisibilityScope
import androidx.compose.animation.ExperimentalSharedTransitionApi
import androidx.compose.animation.SharedTransitionLayout
import androidx.compose.animation.SharedTransitionScope
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Shape
import androidx.navigation3.runtime.NavEntryDecorator
import androidx.navigation3.ui.LocalNavAnimatedContentScope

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
