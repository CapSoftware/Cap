package so.cap.mobile.features.home

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.width
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.VerticalDivider
import androidx.compose.material3.adaptive.currentWindowAdaptiveInfoV2
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.navigation3.runtime.NavEntry
import androidx.navigation3.runtime.NavKey
import androidx.navigation3.runtime.rememberSaveableStateHolderNavEntryDecorator
import androidx.navigation3.ui.NavDisplay
import androidx.window.core.layout.WindowSizeClass
import so.cap.mobile.R
import so.cap.mobile.Route
import so.cap.mobile.designsystem.EmptyState

class CapSelection(val selected: String?, val select: (String) -> Unit)

val LocalCapSelection = staticCompositionLocalOf<CapSelection?> { null }

@Composable
fun isLargeWindow(): Boolean {
    val size = currentWindowAdaptiveInfoV2().windowSizeClass
    return size.isWidthAtLeastBreakpoint(WindowSizeClass.WIDTH_DP_MEDIUM_LOWER_BOUND) &&
        size.isHeightAtLeastBreakpoint(WindowSizeClass.HEIGHT_DP_MEDIUM_LOWER_BOUND)
}

class CapsPath(path: List<NavKey>) {
    val library: List<NavKey>
    val cap: Route.Cap?
    val trailing: List<NavKey>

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
    val library = indexOf(Route.Caps)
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

@Composable
fun LibraryDisplay(
    backStack: MutableList<NavKey>,
    twoPane: Boolean,
    modifier: Modifier,
    onBack: () -> Unit,
    entryProvider: (NavKey) -> NavEntry<NavKey>,
) {
    val entryDecorators = listOf(rememberSaveableStateHolderNavEntryDecorator<NavKey>())
    val path = CapsPath(backStack)
    if (!twoPane || path.trailing.any { it is Route.Edit }) {
        NavDisplay(
            backStack = backStack,
            modifier = modifier,
            entryDecorators = entryDecorators,
            onBack = onBack,
            entryProvider = entryProvider,
        )
        return
    }
    val cap = path.cap
    CompositionLocalProvider(
        LocalCapSelection provides CapSelection(cap?.id) { backStack.selectCap(it) }
    ) {
        BoxWithConstraints(modifier) {
            val sidebar = (maxWidth * SIDEBAR_FRACTION).coerceIn(300.dp, 380.dp)
            Row(Modifier.fillMaxSize()) {
                NavDisplay(
                    backStack = path.library.filterNot { it is Route.Main },
                    modifier = Modifier.width(sidebar).fillMaxHeight(),
                    entryDecorators = entryDecorators,
                    onBack = { backStack.removeAt(path.library.lastIndex) },
                    entryProvider = entryProvider,
                )
                VerticalDivider()
                if (cap == null) {
                    PickACap(Modifier.weight(1f))
                } else {
                    BackHandler(enabled = path.trailing.isEmpty()) { backStack.remove(cap) }
                    NavDisplay(
                        backStack = (listOf(cap) + path.trailing).filterNot { it is Route.Main },
                        modifier = Modifier.weight(1f).fillMaxHeight(),
                        entryDecorators = entryDecorators,
                        onBack = { backStack.removeLastOrNull() },
                        entryProvider = entryProvider,
                    )
                }
            }
        }
    }
}

@Composable
private fun PickACap(modifier: Modifier) {
    Surface(modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        Box(contentAlignment = Alignment.Center) {
            EmptyState(
                icon = R.drawable.ic_video_library,
                title = stringResource(R.string.library_pick_title),
                description = stringResource(R.string.library_pick_message),
            )
        }
    }
}

private const val SIDEBAR_FRACTION = 0.36f
