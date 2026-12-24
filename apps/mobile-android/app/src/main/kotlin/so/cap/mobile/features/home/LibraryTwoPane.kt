package so.cap.mobile.features.home

import androidx.activity.compose.BackHandler
import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.VerticalDivider
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.unit.dp
import androidx.navigation3.runtime.NavEntry
import androidx.navigation3.runtime.NavKey
import androidx.navigation3.runtime.rememberSaveableStateHolderNavEntryDecorator
import androidx.navigation3.ui.NavDisplay
import androidx.window.core.layout.WindowSizeClass
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.launch
import so.cap.mobile.Route
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapNavMotion
import so.cap.mobile.designsystem.CapSharedLayout
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.rememberCapPageDecorator
import so.cap.mobile.designsystem.rememberCapSharedDecorator
import so.cap.mobile.designsystem.rememberKeptPageDecorator

class CapSelection(
    val selected: String?,
    val select: (String) -> Unit,
    val trackDeletion: (String, Deferred<Boolean>) -> Unit,
)

val LocalCapSelection = staticCompositionLocalOf<CapSelection?> { null }

@Composable
fun isLargeWindow(): Boolean {
    val size = LocalWindowInfo.current.containerDpSize
    return size.width >= WindowSizeClass.WIDTH_DP_MEDIUM_LOWER_BOUND.dp &&
        size.height >= WindowSizeClass.HEIGHT_DP_MEDIUM_LOWER_BOUND.dp
}

class CapsPath(path: List<NavKey>) {
    val library: List<NavKey>
    val cap: Route.Cap?
    val trailing: List<NavKey>
    val handlesBack: Boolean
        get() =
            if (cap != null) trailing.isEmpty()
            else library.size > 1 && library.lastOrNull() == Route.Caps

    init {
        val index = path.indexOfLast { it is Route.Cap }
        library = if (index < 0) path.toList() else path.subList(0, index).toList()
        cap = path.getOrNull(index) as? Route.Cap
        trailing = if (index < 0) emptyList() else path.subList(index + 1, path.size).toList()
    }
}

fun MutableList<NavKey>.openFromLibrary(from: NavKey, route: NavKey, twoPane: Boolean) {
    val library = CapsPath(this).library
    val top = if (twoPane) library.lastOrNull() else lastOrNull()
    if (top == from) add(library.size, route)
}

fun MutableList<NavKey>.closeLibrary() {
    val library = lastIndexOf(Route.Caps)
    if (library >= 0) subList(library, size).clear()
}

fun MutableList<NavKey>.openCap(route: Route.Cap, twoPane: Boolean) {
    if (twoPane) subList(CapsPath(this).library.size, size).clear()
    add(route)
}

fun MutableList<NavKey>.selectCap(id: String) {
    val path = CapsPath(this)
    if (path.cap?.id == id) {
        subList(path.library.size + 1, size).clear()
        return
    }
    subList(path.library.size, size).clear()
    add(Route.Cap(id))
}

internal suspend fun MutableList<NavKey>.finishSidebarDeletion(
    id: String,
    deletion: Deferred<Boolean>,
) {
    if (!deletion.await()) return
    val path = CapsPath(this)
    if (path.cap?.id != id || Route.Caps !in path.library) return
    val index = path.library.size
    if ((path.trailing.firstOrNull() as? Route.CapAnalytics)?.id == id) removeAt(index + 1)
    removeAt(index)
}

@Composable
fun LibraryDisplay(
    backStack: MutableList<NavKey>,
    twoPane: Boolean,
    modifier: Modifier,
    onBack: () -> Unit,
    entryProvider: (NavKey) -> NavEntry<NavKey>,
) {
    val entryDecorators =
        listOf(
            rememberSaveableStateHolderNavEntryDecorator<NavKey>(),
            rememberKeptPageDecorator(),
            rememberCapPageDecorator(),
            rememberCapSharedDecorator(),
        )
    val scope = rememberCoroutineScope()
    val path = CapsPath(backStack)
    if (!twoPane || path.trailing.any { it is Route.Edit }) {
        CapSharedLayout(modifier) {
            NavDisplay(
                backStack = backStack,
                modifier = Modifier.fillMaxSize(),
                entryDecorators = entryDecorators,
                onBack = onBack,
                transitionSpec = CapNavMotion.push,
                popTransitionSpec = CapNavMotion.pop,
                predictivePopTransitionSpec = CapNavMotion.predictivePop,
                entryProvider = entryProvider,
            )
        }
        return
    }
    val cap = path.cap
    // The Cap comes in from the side it will stay on, once its first frame is ready: until then the
    // library keeps the whole window. A Cap that was already open is just there.
    val away = remember { Animatable(if (cap == null) 1f else 0f) }
    var isBeside by remember { mutableStateOf(cap != null) }
    LaunchedEffect(cap == null) {
        if (cap == null) {
            isBeside = false
            away.snapTo(1f)
        } else {
            repeat(2) { withFrameNanos {} }
            isBeside = true
            away.animateTo(0f, CapMotion.smooth())
        }
    }
    val selection =
        CapSelection(
            selected = cap?.id,
            select = backStack::selectCap,
            trackDeletion = { id, deletion ->
                scope.launch { backStack.finishSidebarDeletion(id, deletion) }
            },
        )
    CompositionLocalProvider(LocalCapSelection provides selection) {
        BoxWithConstraints(modifier.background(MaterialTheme.colorScheme.background)) {
            val sides = WindowInsets.safeDrawing
            val whole = maxWidth
            val sidebar = (whole * SIDEBAR_FRACTION).coerceIn(300.dp, 412.dp)
            NavDisplay(
                backStack = path.library.filterNot { it is Route.Main },
                modifier =
                    if (cap == null || !isBeside) Modifier.width(whole).fillMaxHeight()
                    else
                        Modifier.width(sidebar)
                            .fillMaxHeight()
                            .clipToBounds()
                            .consumeWindowInsets(sides.only(WindowInsetsSides.End)),
                entryDecorators = entryDecorators,
                onBack = { backStack.removeAt(path.library.lastIndex) },
                transitionSpec = CapNavMotion.push,
                popTransitionSpec = CapNavMotion.pop,
                predictivePopTransitionSpec = CapNavMotion.predictivePop,
                entryProvider = entryProvider,
            )
            BackHandler(enabled = path.handlesBack, onBack = onBack)
            if (cap != null) {
                Row(
                    Modifier.align(Alignment.CenterEnd)
                        .width(whole - sidebar)
                        .fillMaxHeight()
                        .graphicsLayer {
                            translationX = size.width * away.value
                            // Its shade falls on the library only while it moves.
                            clip = away.value == 0f
                        }
                        .windowInsetsPadding(sides.only(WindowInsetsSides.Vertical))
                ) {
                    VerticalDivider(color = CapTheme.colors.hairline)
                    NavDisplay(
                        backStack = (listOf(cap) + path.trailing).filterNot { it is Route.Main },
                        modifier =
                            Modifier.weight(1f)
                                .fillMaxHeight()
                                .consumeWindowInsets(sides.only(WindowInsetsSides.Start)),
                        entryDecorators = entryDecorators,
                        onBack = { backStack.removeLastOrNull() },
                        transitionSpec =
                            if (path.trailing.isEmpty()) CapNavMotion.swap else CapNavMotion.push,
                        popTransitionSpec = CapNavMotion.pop,
                        predictivePopTransitionSpec = CapNavMotion.predictivePop,
                        entryProvider = entryProvider,
                    )
                }
            }
        }
    }
}

private const val SIDEBAR_FRACTION = 0.4f
