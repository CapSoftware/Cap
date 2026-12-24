package so.cap.mobile.features.edit

import androidx.compose.animation.AnimatedVisibilityScope
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.ui.Modifier
import androidx.navigation3.ui.NavDisplay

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
