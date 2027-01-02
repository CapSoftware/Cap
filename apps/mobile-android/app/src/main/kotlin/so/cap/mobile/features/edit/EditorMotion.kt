package so.cap.mobile.features.edit

import androidx.compose.animation.AnimatedVisibilityScope
import androidx.compose.animation.EnterExitState
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.ExperimentalSharedTransitionApi
import androidx.compose.animation.SharedTransitionScope
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.graphicsLayer
import androidx.navigation3.ui.NavDisplay
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.LocalCapSharedScope
import so.cap.mobile.features.cap.melted

/**
 * The editor and the viewer show the same video on the same navy, so one turns into the other
 * around it. What is written on a page is gone before the other page shows through, so the words of
 * one are never on top of the other's.
 */
object EditorMotion {
    val page: Map<String, Any> =
        NavDisplay.transitionSpec {
            fadeIn(tween(PAGE, easing = LinearEasing)) togetherWith
                ExitTransition.KeepUntilTransitionsFinished
        } +
            NavDisplay.popTransitionSpec {
                EnterTransition.None togetherWith fadeOut(tween(PAGE, WORDS, LinearEasing))
            } +
            NavDisplay.predictivePopTransitionSpec {
                EnterTransition.None togetherWith fadeOut(tween(PAGE, WORDS, LinearEasing))
            }
}

/**
 * There is one video, and it moves from its place on one page to its place on the other. On the way
 * out it stays on top as the frame that was being edited, and turns into the Cap's picture there.
 */
@OptIn(ExperimentalSharedTransitionApi::class)
@Composable
internal fun Modifier.editorPicture(key: String?, page: AnimatedVisibilityScope?): Modifier {
    val shared = LocalCapSharedScope.current
    if (shared == null || page == null || key == null) return this
    val gone =
        page.transition.animateFloat({ CapMotion.smooth(0.001f) }, "gone") {
            if (it == EnterExitState.PostExit) 1f else 0f
        }
    val isLeaving = page.transition.targetState == EnterExitState.PostExit
    return with(shared) {
        this@editorPicture.sharedBounds(
                sharedContentState = rememberSharedContentState(key),
                animatedVisibilityScope = page,
                enter = EnterTransition.None,
                exit = ExitTransition.None,
                boundsTransform = { _, _ -> CapMotion.smooth(Rect(1f, 1f, 1f, 1f)) },
                resizeMode = SharedTransitionScope.ResizeMode.RemeasureToBounds,
                zIndexInOverlay = if (isLeaving) 2f else 0f,
            )
            .graphicsLayer { alpha = 1f - melted(gone.value) }
    }
}

/** For everything in the editor but the picture. */
internal fun Modifier.editorWords(page: AnimatedVisibilityScope?): Modifier =
    if (page == null) this
    else
        with(page) {
            animateEnterExit(
                enter = fadeIn(tween(PAGE, PAGE, LinearEasing)),
                exit = fadeOut(tween(WORDS, easing = LinearEasing)),
            )
        }

private const val PAGE = 160
private const val WORDS = 100
