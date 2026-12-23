package so.cap.mobile.features.home

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyGridScope
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import so.cap.kit.CapApiError
import so.cap.kit.Folder
import so.cap.kit.ShareLinkParser
import so.cap.mobile.R
import so.cap.mobile.app.LibraryModel
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapSpinner
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

@Suppress("LongParameterList")
internal fun LazyGridScope.searchItems(
    query: String,
    rows: LibraryRows,
    entries: List<LibraryEntry>,
    library: LibraryModel,
    recent: List<String>,
    scopeName: String,
    onRecent: (String) -> Unit,
    onForget: () -> Unit,
    onOpenFolder: (Folder) -> Unit,
    onOpenLink: (String) -> Unit,
    onClear: () -> Unit,
    cap: @Composable (LibraryEntry) -> Unit,
) {
    fun whole(key: String, content: @Composable () -> Unit) =
        item(key = key, span = { GridItemSpan(maxLineSpan) }, contentType = key) { content() }

    val blank = query.isBlank()
    if (blank && recent.isNotEmpty()) {
        whole("recent") {
            SearchHeading(stringResource(R.string.library_recent_searches)) {
                LibraryTextButton(stringResource(R.string.library_forget_searches), onForget)
            }
        }
        items(recent, key = { "recent:$it" }, span = { GridItemSpan(maxLineSpan) }) { search ->
            RecentSearch(search) { onRecent(search) }
        }
    }
    if (!blank && ShareLinkParser.targetFromUserInput(query) != null && "/" in query) {
        whole("link") {
            LibraryMessage(
                stringResource(R.string.library_search_link_title),
                stringResource(R.string.library_search_link_message),
                Modifier.padding(top = 48.dp),
                action = stringResource(R.string.link_open) to { onOpenLink(query) },
            )
        }
        return
    }
    if (rows.folders.isNotEmpty()) {
        whole("folders") { SearchHeading(stringResource(R.string.library_folders)) }
        items(
            rows.folders,
            key = { "folder:${it.id}" },
            span = { GridItemSpan(maxLineSpan) },
            contentType = { "folder" },
        ) { folder ->
            LibraryFolderRow(folder, onOpenFolder, marks = rows.marks(folder))
        }
    }
    if (entries.isNotEmpty()) {
        whole("caps") {
            SearchHeading(
                if (blank) stringResource(R.string.library_caps_label)
                else pluralStringResource(R.plurals.folder_cap_count, entries.size, entries.size)
            )
        }
        items(entries, key = { it.key }, contentType = { "cap" }) { cap(it) }
    }
    val finding = library.hasMore && library.loadMoreError == null && library.refreshError == null
    if (!blank && rows.count == 0 && !finding) {
        whole("none") { NothingFound(library, query, scopeName, onClear) }
    }
    if (!blank && library.hasMore) {
        whole("older") { OlderCaps(library, query) }
    }
}

@Composable
private fun SearchHeading(text: String, trailing: @Composable () -> Unit = {}) {
    Row(
        Modifier.fillMaxWidth().heightIn(min = 44.dp),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text,
            Modifier.semantics {
                heading()
                liveRegion = LiveRegionMode.Polite
            },
            color = CapTheme.colors.onCanvasSecondary,
            style = CapType.secondary.copy(fontWeight = CapType.control.fontWeight),
        )
        trailing()
    }
}

@Composable
private fun RecentSearch(text: String, onClick: () -> Unit) {
    Row(
        Modifier.fillMaxWidth()
            .clickable(role = Role.Button, onClick = onClick)
            .heightIn(min = CapTheme.touchTarget),
        horizontalArrangement = Arrangement.spacedBy(14.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(
            painterResource(CapIcons.History),
            contentDescription = null,
            modifier = Modifier.size(20.dp),
            tint = CapTheme.colors.onCanvasSecondary,
        )
        Text(
            text,
            Modifier.weight(1f),
            color = CapTheme.colors.onCanvas,
            style = CapType.bodyText,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
private fun NothingFound(
    library: LibraryModel,
    query: String,
    scopeName: String,
    onClear: () -> Unit,
) {
    val error = library.refreshError ?: library.loadMoreError
    LibraryMessage(
        title = stringResource(R.string.library_search_none, query.trim()),
        message =
            when {
                error == CapApiError.Offline -> stringResource(R.string.library_search_offline)
                error != null -> error.description
                library.key.folderId != null ->
                    stringResource(R.string.library_search_other_folder, scopeName)
                else -> stringResource(R.string.library_search_other_title)
            },
        modifier = Modifier.padding(top = 48.dp),
        action =
            when {
                library.loadMoreError != null ->
                    stringResource(R.string.home_try_again) to { library.loadMoreForSearch() }
                else -> stringResource(R.string.library_clear_search) to onClear
            },
    )
}

// Older Caps are fetched while the end of the matches is on screen, a few pages for each search,
// so that one rare word does not walk through years of recordings unasked.
@Composable
private fun OlderCaps(library: LibraryModel, query: String) {
    var pages by remember(query) { mutableIntStateOf(0) }
    val idle = !library.isLoadingMore && !library.refreshing && library.refreshError == null
    val stopped = pages >= PAGES_PER_SEARCH || library.loadMoreError != null
    LaunchedEffect(idle, stopped, library.caps.size, query) {
        if (idle && !stopped && library.loadMoreForSearch() != null) pages += 1
    }
    Row(
        Modifier.fillMaxWidth().heightIn(min = 64.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp, Alignment.CenterHorizontally),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (library.isLoadingMore) {
            CapSpinner()
            Text(
                stringResource(R.string.library_search_older),
                color = CapTheme.colors.onCanvasSecondary,
                style = CapType.secondary,
            )
        } else if (library.loadMoreError != null) {
            LibraryTextButton(
                stringResource(R.string.home_load_more_failed),
                { library.loadMoreForSearch() },
            )
        } else if (pages >= PAGES_PER_SEARCH) {
            LibraryTextButton(stringResource(R.string.library_search_more), { pages = 0 })
        }
    }
}

private const val PAGES_PER_SEARCH = 10
