package so.cap.mobile.features.home

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.grid.LazyGridState
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import so.cap.kit.Organization
import so.cap.kit.Space
import so.cap.mobile.R
import so.cap.mobile.app.LibraryLayout
import so.cap.mobile.app.LibraryScope
import so.cap.mobile.app.LibrarySort
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMenu
import so.cap.mobile.designsystem.CapMenuDivider
import so.cap.mobile.designsystem.CapMenuItem
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

// In one place, the old words are gone before the new ones come.
internal fun wordsCome() = fadeIn(tween(140, delayMillis = 60))

internal fun wordsGo() = fadeOut(tween(70))

@Composable
internal fun LibraryBar(
    title: String,
    onBack: (() -> Unit)?,
    backLabel: String,
    grid: LazyGridState?,
    selection: LibrarySelection,
    onSelectAll: (() -> Unit)?,
    actions: @Composable () -> Unit,
) {
    val hairline = CapTheme.colors.hairline
    Box(
        Modifier.fillMaxWidth()
            .drawBehind {
                val shown = ((grid.scrolled() - TITLE_LEAVES.toPx()) / 12.dp.toPx())
                if (shown > 0f) {
                    val line = CapTheme.hairline.toPx()
                    drawRect(
                        hairline,
                        Offset(0f, size.height - line),
                        Size(size.width, line),
                        alpha = shown.coerceAtMost(1f),
                    )
                }
            }
            .padding(horizontal = 4.dp)
            .defaultMinSize(minHeight = 56.dp),
        contentAlignment = Alignment.CenterStart,
    ) {
        AnimatedContent(
            targetState = selection.isActive,
            transitionSpec = {
                val up = if (targetState) 1 else -1
                (slideInVertically(CapMotion.snappy()) { it / 3 * up } + wordsCome()).togetherWith(
                    slideOutVertically(CapMotion.snappy()) { -it / 3 * up } + wordsGo()
                )
            },
        ) { choosing ->
            Row(verticalAlignment = Alignment.CenterVertically) {
                if (choosing) {
                    CapIconButton(
                        CapIcons.Close,
                        stringResource(R.string.library_stop_selecting),
                        selection::clear,
                    )
                    val count = selection.ids.size
                    Text(
                        if (count == 0) stringResource(R.string.library_select_none)
                        else pluralStringResource(R.plurals.library_selected, count, count),
                        Modifier.weight(1f).padding(horizontal = 4.dp).semantics {
                            heading()
                            liveRegion = LiveRegionMode.Polite
                        },
                        color = CapTheme.colors.onCanvas,
                        style = CapType.rowTitle,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    if (onSelectAll != null) {
                        BarText(stringResource(R.string.library_select_all), onSelectAll)
                    }
                } else {
                    if (onBack == null) Spacer(Modifier.width(CapTheme.compactMargin - 4.dp))
                    else CapIconButton(CapIcons.Back, backLabel, onBack)
                    Text(
                        title,
                        Modifier.weight(1f)
                            .padding(horizontal = 4.dp)
                            .graphicsLayer {
                                val shown =
                                    ((grid.scrolled() / TITLE_LEAVES.toPx() - 0.6f) / 0.3f)
                                        .coerceIn(0f, 1f)
                                alpha = shown
                                translationY = (1f - shown) * 6.dp.toPx()
                            }
                            .clearAndSetSemantics {},
                        color = CapTheme.colors.onCanvas,
                        style = CapType.rowTitle,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    actions()
                }
            }
        }
    }
}

@Composable
private fun BarText(text: String, onClick: () -> Unit) {
    Box(
        Modifier.clickable(role = Role.Button, onClick = onClick)
            .defaultMinSize(minHeight = CapTheme.touchTarget)
            .padding(horizontal = 12.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(text, color = CapTheme.colors.link, style = CapType.control)
    }
}

private fun LazyGridState?.scrolled(): Float =
    when {
        this == null -> 0f
        firstVisibleItemIndex > 0 -> Float.MAX_VALUE
        else -> firstVisibleItemScrollOffset.toFloat()
    }

private val TITLE_LEAVES = 48.dp

@Immutable
internal data class LibraryPlaces(
    val spaces: List<Space>,
    val organizations: List<Organization>,
    val organizationId: String?,
    val selected: LibraryScope,
    val isSwitching: Boolean,
) {
    val others: List<Organization>
        get() = organizations.filter { it.id != organizationId }

    val canChange: Boolean
        get() = spaces.isNotEmpty() || others.isNotEmpty()
}

@Composable
internal fun LibraryTitle(
    title: String,
    modifier: Modifier = Modifier,
    detail: String? = null,
    places: LibraryPlaces? = null,
    onSelect: (LibraryScope) -> Unit = {},
    onSwitchOrganization: (Organization) -> Unit = {},
) {
    Column(modifier.fillMaxWidth().padding(bottom = 10.dp)) {
        if (places == null || !places.canChange) {
            Text(
                title,
                Modifier.semantics { heading() },
                color = CapTheme.colors.onCanvas,
                style = CapType.opening,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
        } else {
            PlaceSwitch(title, places, onSelect, onSwitchOrganization)
        }
        if (detail != null) {
            Text(
                detail,
                Modifier.padding(top = 2.dp),
                color = CapTheme.colors.onCanvasSecondary,
                style = CapType.secondary,
                maxLines = 2,
            )
        }
    }
}

@Composable
private fun PlaceSwitch(
    title: String,
    places: LibraryPlaces,
    onSelect: (LibraryScope) -> Unit,
    onSwitchOrganization: (Organization) -> Unit,
) {
    var open by remember { mutableStateOf(false) }
    Box {
        Row(
            Modifier.clickable(
                    enabled = !places.isSwitching,
                    onClickLabel = stringResource(R.string.library_choose_place),
                    role = Role.DropdownList,
                ) {
                    open = true
                }
                .semantics { heading() },
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                title,
                Modifier.weight(1f, fill = false),
                color = CapTheme.colors.onCanvas,
                style = CapType.opening,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Icon(
                painterResource(CapIcons.ChevronDown),
                contentDescription = null,
                modifier = Modifier.padding(start = 6.dp, top = 6.dp).size(22.dp),
                tint = CapTheme.colors.onCanvasSecondary,
            )
        }
        CapMenu(open, onDismiss = { open = false }) {
            CapMenuItem(
                stringResource(R.string.home_title_personal),
                selected = places.selected == LibraryScope.Personal,
                onClick = {
                    open = false
                    onSelect(LibraryScope.Personal)
                },
            )
            places.spaces.forEach { space ->
                CapMenuItem(
                    space.name,
                    selected = places.selected.spaceId == space.id,
                    onClick = {
                        open = false
                        onSelect(LibraryScope.Space(space.id))
                    },
                )
            }
            if (places.others.isNotEmpty()) {
                CapMenuDivider()
                places.others.forEach { organization ->
                    CapMenuItem(
                        organization.name,
                        detail = stringResource(R.string.library_switch_organization),
                        onClick = {
                            open = false
                            onSwitchOrganization(organization)
                        },
                    )
                }
            }
        }
    }
}

@Composable
internal fun LibraryViewMenu(
    hasCaps: Boolean,
    layout: LibraryLayout,
    sort: LibrarySort,
    sorts: List<LibrarySort>,
    onLayout: (LibraryLayout) -> Unit,
    onSort: (LibrarySort) -> Unit,
    onSelect: () -> Unit,
    onManage: (() -> Unit)?,
) {
    var open by remember { mutableStateOf(false) }
    var sorting by remember { mutableStateOf(false) }
    Box {
        CapIconButton(
            CapIcons.More,
            stringResource(R.string.library_view_options),
            onClick = { open = true },
        )
        CapMenu(open, onDismiss = { open = false }) {
            val change: (() -> Unit) -> Unit = {
                open = false
                it()
            }
            if (hasCaps) {
                CapMenuItem(
                    stringResource(R.string.library_view_grid),
                    icon = CapIcons.Grid,
                    selected = layout == LibraryLayout.GRID,
                    onClick = { change { onLayout(LibraryLayout.GRID) } },
                )
                CapMenuItem(
                    stringResource(R.string.library_view_list),
                    icon = CapIcons.List,
                    selected = layout == LibraryLayout.LIST,
                    onClick = { change { onLayout(LibraryLayout.LIST) } },
                )
                CapMenuDivider()
                if (sorts.size > 1) {
                    CapMenuItem(
                        stringResource(R.string.library_sort_title),
                        icon = CapIcons.Sort,
                        detail = stringResource(sort.label),
                        onClick = {
                            change { sorting = true }
                        },
                    )
                }
                CapMenuItem(
                    stringResource(R.string.library_select_caps),
                    icon = CapIcons.CheckCircle,
                    onClick = { change(onSelect) },
                )
            }
            if (onManage != null) {
                if (hasCaps) CapMenuDivider()
                ManageFolderItem { change(onManage) }
            }
        }
        CapMenu(sorting, onDismiss = { sorting = false }) {
            sorts.forEach { option ->
                CapMenuItem(
                    stringResource(option.label),
                    selected = option == sort,
                    onClick = {
                        sorting = false
                        onSort(option)
                    },
                )
            }
        }
    }
}

private val LibrarySort.label: Int
    get() =
        when (this) {
            LibrarySort.NEWEST -> R.string.library_sort_newest
            LibrarySort.OLDEST -> R.string.library_sort_oldest
            LibrarySort.MOST_VIEWED -> R.string.library_sort_most_viewed
            LibrarySort.LONGEST -> R.string.library_sort_longest
            LibrarySort.NAME -> R.string.library_sort_name
        }
