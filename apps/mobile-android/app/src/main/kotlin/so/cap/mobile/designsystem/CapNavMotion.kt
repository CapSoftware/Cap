package so.cap.mobile.designsystem

import androidx.compose.animation.AnimatedContentTransitionScope
import androidx.compose.animation.ContentTransform
import androidx.compose.animation.core.FiniteAnimationSpec
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.retain.retainRetainedValuesStoreRegistry
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.takeOrElse
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.navigation3.runtime.NavEntryDecorator
import androidx.navigation3.ui.NavDisplay
import androidx.navigationevent.NavigationEvent

object CapNavMotion {
    val push: AnimatedContentTransitionScope<*>.() -> ContentTransform = {
        slideInHorizontally(page()) { it } togetherWith
            slideOutHorizontally(page()) { -it / PARALLAX } +
                fadeOut(CapMotion.smooth(), targetAlpha = COVERED_ALPHA)
    }

    val pop: AnimatedContentTransitionScope<*>.() -> ContentTransform = {
        slideInHorizontally(page()) { -it / PARALLAX } +
            fadeIn(CapMotion.smooth(), initialAlpha = COVERED_ALPHA) togetherWith
            slideOutHorizontally(page()) { it }
    }

    // The gesture seeks through these, so they are linear: the page stays under the finger.
    val predictivePop: AnimatedContentTransitionScope<*>.(Int) -> ContentTransform = { edge ->
        val away = if (edge == NavigationEvent.EDGE_RIGHT) -1 else 1
        slideInHorizontally(followFinger()) { -away * it / PARALLAX } +
            fadeIn(followFinger(), initialAlpha = COVERED_ALPHA) togetherWith
            slideOutHorizontally(followFinger()) { away * it }
    }

    val swap: AnimatedContentTransitionScope<*>.() -> ContentTransform = {
        fadeIn(CapMotion.fade()) togetherWith fadeOut(CapMotion.fade())
    }

    // For work that opens over the app and is finished or discarded, such as an editor.
    val rise: Map<String, Any> =
        NavDisplay.transitionSpec {
            slideInVertically(page()) { it } togetherWith
                scaleOut(CapMotion.smooth(), targetScale = COVERED_SCALE) +
                    fadeOut(CapMotion.smooth(), targetAlpha = COVERED_ALPHA)
        } +
            NavDisplay.popTransitionSpec {
                scaleIn(CapMotion.smooth(), initialScale = COVERED_SCALE) +
                    fadeIn(CapMotion.smooth(), initialAlpha = COVERED_ALPHA) togetherWith
                    slideOutVertically(page()) { it }
            } +
            NavDisplay.predictivePopTransitionSpec {
                scaleIn(followFinger(), initialScale = COVERED_SCALE) +
                    fadeIn(followFinger(), initialAlpha = COVERED_ALPHA) togetherWith
                    slideOutVertically(followFinger()) { it }
            }

    // For a recording that was just made: its picture grows out of the dial into the editor.
    val grow: Map<String, Any> =
        rise + NavDisplay.transitionSpec { appear() togetherWith fadeOut(tween(AWAY_MILLIS)) }

    // For a Cap, whose picture flies between its thumbnail and the player. A page that slid would
    // carry the picture off its path, and two half-faded pages would print text over text, so one
    // page is gone before the other appears and the picture holds the gap.
    val open: Map<String, Any> =
        NavDisplay.transitionSpec {
            appear() togetherWith disappear() + scaleOut(CapMotion.smooth(), OPENED_SCALE)
        } +
            NavDisplay.popTransitionSpec {
                appear() + scaleIn(CapMotion.smooth(), OPENED_SCALE) togetherWith disappear()
            } +
            NavDisplay.predictivePopTransitionSpec {
                appear() + scaleIn(followFinger(), OPENED_SCALE) togetherWith disappear()
            }

    private fun disappear() = fadeOut(tween(AWAY_MILLIS, easing = LinearEasing))

    private fun appear() =
        fadeIn(tween(FOLLOW_MILLIS - AWAY_MILLIS, AWAY_MILLIS, easing = LinearEasing))

    private fun page() = CapMotion.smooth(IntOffset(1, 1))

    private fun <T> followFinger(): FiniteAnimationSpec<T> =
        tween(FOLLOW_MILLIS, easing = LinearEasing)

    private const val PARALLAX = 4
    private const val COVERED_ALPHA = 0.55f
    private const val COVERED_SCALE = 0.94f
    private const val OPENED_SCALE = 0.97f
    private const val FOLLOW_MILLIS = 300
    private const val AWAY_MILLIS = 100
}

// What a page holds with `retain` stays while another page covers it, and goes when it is closed.
@Composable
internal fun <T : Any> rememberKeptPageDecorator(): NavEntryDecorator<T> {
    val pages = retainRetainedValuesStoreRegistry()
    return remember(pages) {
        NavEntryDecorator(onPop = pages::clearChild) { entry ->
            pages.LocalRetainedValuesStoreProvider(entry.contentKey) { entry.Content() }
        }
    }
}

// Pages share one canvas colour, so without an edge the page on top has no visible boundary while
// it moves. The shade sits just outside the page and is off screen once it settles.
@Composable
internal fun <T : Any> rememberCapPageDecorator(): NavEntryDecorator<T> = remember {
    NavEntryDecorator { entry ->
        val edge = remember { mutableStateOf(PageEdge()) }
        var content by remember { mutableStateOf(IntSize.Zero) }
        val canvas = CapTheme.colors.canvas
        val shade = CapColorTokens.Midnight.copy(alpha = if (CapTheme.isDark) 0.5f else 0.1f)
        Box(
            Modifier.fillMaxSize()
                .drawBehind {
                    val reach = 20.dp.toPx()
                    drawRect(
                        Brush.horizontalGradient(
                            listOf(Color.Transparent, shade),
                            startX = -reach,
                            endX = 0f,
                        ),
                        topLeft = Offset(-reach, 0f),
                        size = Size(reach, size.height),
                    )
                    drawRect(
                        Brush.horizontalGradient(
                            listOf(shade, Color.Transparent),
                            startX = size.width,
                            endX = size.width + reach,
                        ),
                        topLeft = Offset(size.width, 0f),
                        size = Size(reach, size.height),
                    )
                }
                .drawBehind {
                    val start = edge.value.start.takeOrElse { canvas }
                    val end = edge.value.end(content).takeOrElse { canvas }
                    val half = Size(size.width / 2, size.height)
                    val leftToRight = layoutDirection == LayoutDirection.Ltr
                    drawRect(if (leftToRight) start else end, size = half)
                    drawRect(if (leftToRight) end else start, Offset(half.width, 0f), half)
                }
                .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal))
                .onSizeChanged { content = it }
        ) {
            CompositionLocalProvider(LocalPageEdge provides edge) { entry.Content() }
        }
    }
}

private class PageEdge(
    val start: Color = Color.Unspecified,
    val end: (IntSize) -> Color = { start },
)

private val LocalPageEdge = staticCompositionLocalOf<MutableState<PageEdge>?> { null }

/**
 * The colour a page continues in beside a camera or navigation bar on the long side, where its
 * content doesn't go. Without it that strip is canvas. [end] gets the size of the page's content,
 * for a page that puts another surface at its end when there is room.
 */
@Composable
fun CapPageEdge(start: Color, end: (IntSize) -> Color = { start }) {
    val edge = LocalPageEdge.current ?: return
    val page = remember(start, end) { PageEdge(start, end) }
    SideEffect { edge.value = page }
}
