package so.cap.mobile.features.home

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.VerticalDivider
import androidx.compose.material3.adaptive.currentWindowAdaptiveInfoV2
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.navigation3.runtime.NavEntry
import androidx.navigation3.runtime.NavKey
import androidx.navigation3.runtime.rememberSaveableStateHolderNavEntryDecorator
import androidx.navigation3.ui.NavDisplay
import androidx.window.core.layout.WindowSizeClass
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.launch
import so.cap.mobile.R
import so.cap.mobile.Route
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapNavMotion
import so.cap.mobile.designsystem.CapSharedLayout
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.rememberCapPageDecorator
import so.cap.mobile.designsystem.rememberCapSharedDecorator

class CapSelection(
    val selected: String?,
    val select: (String) -> Unit,
    val trackDeletion: (String, Deferred<Boolean>) -> Unit,
)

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
    val selection =
        CapSelection(
            selected = cap?.id,
            select = backStack::selectCap,
            trackDeletion = { id, deletion ->
                scope.launch { backStack.finishSidebarDeletion(id, deletion) }
            },
        )
    CompositionLocalProvider(LocalCapSelection provides selection) {
        BoxWithConstraints(
            modifier
                .background(MaterialTheme.colorScheme.background)
                .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Vertical))
        ) {
            val sidebar = (maxWidth * SIDEBAR_FRACTION).coerceIn(300.dp, 412.dp)
            Row(Modifier.fillMaxSize()) {
                NavDisplay(
                    backStack = path.library.filterNot { it is Route.Main },
                    modifier = Modifier.width(sidebar).fillMaxHeight(),
                    entryDecorators = entryDecorators,
                    onBack = { backStack.removeAt(path.library.lastIndex) },
                    transitionSpec = CapNavMotion.push,
                    popTransitionSpec = CapNavMotion.pop,
                    predictivePopTransitionSpec = CapNavMotion.predictivePop,
                    entryProvider = entryProvider,
                )
                VerticalDivider(color = CapTheme.colors.hairline)
                BackHandler(enabled = path.handlesBack, onBack = onBack)
                if (cap == null) {
                    PickACap(Modifier.weight(1f))
                } else {
                    NavDisplay(
                        backStack = (listOf(cap) + path.trailing).filterNot { it is Route.Main },
                        modifier = Modifier.weight(1f).fillMaxHeight(),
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

@Composable
private fun PickACap(modifier: Modifier) {
    Column(
        modifier =
            modifier
                .fillMaxSize()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = CapTheme.compactMargin, vertical = 24.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
    ) {
        Box(
            Modifier.size(64.dp).background(CapTheme.colors.panel, RoundedCornerShape(20.dp)),
            contentAlignment = Alignment.Center,
        ) {
            Icon(
                painterResource(CapIcons.Library),
                contentDescription = null,
                modifier = Modifier.size(32.dp),
                tint = CapTheme.colors.link,
            )
        }
        Text(
            stringResource(R.string.library_pick_title),
            modifier = Modifier.padding(top = 24.dp).semantics { heading() },
            style = CapType.section,
            textAlign = TextAlign.Center,
            color = CapTheme.colors.onCanvas,
        )
        Text(
            stringResource(R.string.library_pick_message),
            modifier = Modifier.padding(top = 10.dp),
            style = CapType.bodyText,
            textAlign = TextAlign.Center,
            color = CapTheme.colors.onCanvasSecondary,
        )
    }
}

private const val SIDEBAR_FRACTION = 0.4f
