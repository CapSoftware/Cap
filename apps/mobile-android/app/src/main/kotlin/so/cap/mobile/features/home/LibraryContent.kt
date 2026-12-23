package so.cap.mobile.features.home

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleStartEffect
import kotlinx.coroutines.joinAll
import kotlinx.coroutines.launch
import so.cap.kit.CapApiError
import so.cap.kit.CapFormat
import so.cap.kit.CapId
import so.cap.kit.Folder
import so.cap.mobile.R
import so.cap.mobile.app.ContentMark
import so.cap.mobile.app.LibraryModel
import so.cap.mobile.app.LibraryScope
import so.cap.mobile.app.LibrarySort
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.UploadCenter
import so.cap.mobile.designsystem.CapHairline
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapRadioRow
import so.cap.mobile.designsystem.CapSecondaryButton
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.EmptyState
import so.cap.mobile.designsystem.InkButton
import so.cap.mobile.designsystem.SkeletonBlock
import so.cap.mobile.designsystem.SkeletonText
import so.cap.mobile.designsystem.shimmering

@Composable
internal fun LibraryContent(
    session: SessionModel,
    uploads: UploadCenter,
    library: LibraryModel,
    onOpenFolder: (Folder) -> Unit,
    onOpenCap: (CapId) -> Unit,
    onAdd: (AddAction) -> Unit,
    modifier: Modifier = Modifier,
    folder: LibraryFolder? = null,
    onClose: (() -> Unit)? = null,
) {
    var query by rememberSaveable { mutableStateOf<String?>(null) }
    val search = query
    val selection = LocalCapSelection.current
    BackHandler(enabled = search != null && selection?.selected == null) { query = null }
    LifecycleStartEffect(library) {
        library.loadIfNeeded(resumingSearch = query != null)
        onStopOrDispose { library.pausePolling() }
    }
    val caps = library.caps
    val untitled = stringResource(R.string.cap_untitled)
    val index =
        remember(library, caps, library.folders, untitled) { LibraryIndex(library, untitled) }
    val rows = remember(index, search) { index.rows(search) }
    if (rows.count > 0) ContentMark("library")
    val status = library.status
    val scope = rememberCoroutineScope()
    val context = LocalContext.current
    var isRefreshing by remember { mutableStateOf(false) }
    var pendingDeleteId by rememberSaveable { mutableStateOf<String?>(null) }
    val browseState = rememberLazyListState()
    val listState = if (search == null) browseState else rememberLazyListState()
    val scopeName =
        session.spaces.firstOrNull { it.id == library.key.scope.spaceId }?.name
            ?: stringResource(R.string.home_title_personal)
    val searchScope = folder?.name ?: scopeName
    val updateQuery: (String) -> Unit = {
        query = it
        listState.requestScrollToItem(0)
    }
    val uploadJob = uploads.visibleJob
    LaunchedEffect(uploadJob) {
        if (uploadJob != null && search == null && browseState.firstVisibleItemIndex <= 1) {
            browseState.scrollToItem(0)
        }
    }
    LaunchedEffect(library.folderInsertionStamp) {
        if (library.takeFolderInsertion()) browseState.scrollToItem(0)
    }
    val showAdd = search == null && (folder == null || library.key.scope == LibraryScope.Personal)
    val refresh: () -> Unit = {
        if (!isRefreshing) {
            scope.launch {
                isRefreshing = true
                try {
                    joinAll(library.refresh(forSearch = search != null), session.refreshBootstrap())
                } finally {
                    isRefreshing = false
                }
            }
        }
    }
    caps
        .firstOrNull { it.id == pendingDeleteId }
        ?.let { cap ->
            DeleteCapDialog(
                cap = cap,
                onConfirm = {
                    pendingDeleteId = null
                    val deletion = session.delete(cap)
                    if (deletion != null) selection?.trackDeletion(cap.id, deletion)
                },
                onDismiss = { pendingDeleteId = null },
            )
        }
    BoxWithConstraints(modifier.fillMaxSize().imePadding()) {
        val compact = maxHeight < 480.dp
        Column(Modifier.fillMaxSize()) {
            if (search != null) {
                LibrarySearchBar(
                    library = library,
                    scope = searchScope,
                    query = search,
                    count = rows.count,
                    compact = compact,
                    onQuery = updateQuery,
                    onClose = { query = null },
                )
            } else {
                LibraryToolbar(
                    title = folder?.let { if (compact) it.name else scopeName },
                    onBack = folder?.onBack ?: onClose,
                    inFolder = folder != null,
                    onSearch = { query = "" },
                ) {
                    if (compact && showAdd) {
                        AddMenu(
                            showsNewFolder = folder == null && session.canCreateFolder,
                            onAction = onAdd,
                        )
                    }
                }
                LibraryHeader(
                    session,
                    library,
                    folder,
                    compact,
                    onSorted = { browseState.requestScrollToItem(0) },
                )
            }
            PullToRefreshBox(
                isRefreshing = isRefreshing,
                onRefresh = refresh,
                modifier = Modifier.weight(1f).fillMaxWidth(),
            ) {
                LazyColumn(
                    modifier = Modifier.fillMaxSize().testTag("library"),
                    state = listState,
                    contentPadding = PaddingValues(bottom = 16.dp),
                ) {
                    if (uploadJob != null && search == null) {
                        item(key = "upload", contentType = "upload") {
                            UploadBanner(
                                job = uploadJob,
                                uploads = uploads,
                                session = session,
                                destination =
                                    when {
                                        folder == null ->
                                            stringResource(R.string.home_title_personal)
                                        library.key.scope == LibraryScope.Personal -> folder.name
                                        else -> null
                                    },
                                onChooseFile = { onAdd(AddAction.UploadFiles) },
                                modifier = Modifier.padding(horizontal = CapTheme.compactMargin),
                            )
                        }
                    }
                    if (status == LibraryModel.Status.Loaded) {
                        val noMatches = !search.isNullOrBlank() && rows.count == 0
                        if (noMatches && !library.refreshing && !library.isLoadingMore) {
                            item(key = "no-matches") {
                                LibrarySearchEmpty(library, searchScope, compact)
                            }
                        } else if (
                            library.refreshError != null ||
                                library.loadMoreError == CapApiError.Offline
                        ) {
                            item(key = "refresh-error") {
                                Text(
                                    if (
                                        library.showingOfflineCache ||
                                            library.loadMoreError == CapApiError.Offline
                                    )
                                        stringResource(R.string.library_search_offline)
                                    else library.refreshError?.description.orEmpty(),
                                    modifier =
                                        Modifier.padding(
                                            horizontal = CapTheme.compactMargin,
                                            vertical = 8.dp,
                                        ),
                                    color = CapTheme.colors.onCanvasSecondary,
                                    style = CapType.secondary,
                                )
                            }
                        }
                        if (library.refreshError != null) {
                            item(key = "retry-refresh") {
                                TextButton(onClick = refresh, enabled = !isRefreshing) {
                                    Text(stringResource(R.string.home_try_again))
                                }
                            }
                        }
                        if (
                            !noMatches &&
                                rows.count == 0 &&
                                !library.hasMore &&
                                library.refreshError == null
                        ) {
                            item(key = "empty") {
                                LibraryEmptyState(
                                    library.key,
                                    Modifier.fillParentMaxSize()
                                        .verticalScroll(rememberScrollState()),
                                )
                            }
                        }
                        if (search != null && rows.folders.isNotEmpty()) {
                            item(key = "folders") { LibrarySection(R.string.library_folders) }
                        }
                        items(
                            rows.folders,
                            key = { "folder:${it.id}" },
                            contentType = { "folder" },
                        ) { item ->
                            LibraryFolderRow(folder = item, onOpen = onOpenFolder)
                        }
                        if ((folder == null || search != null) && rows.caps.isNotEmpty()) {
                            item(key = "count") {
                                LibrarySection(
                                    R.string.library_caps_label,
                                    if (search == null && !library.hasMore) rows.caps.size
                                    else null,
                                )
                            }
                        }
                        items(rows.caps, key = { (id) -> "cap:$id" }, contentType = { "cap" }) {
                            (id, cap) ->
                            CapRow(
                                cap = cap,
                                userId = session.credentials.userId,
                                isSelected = selection?.selected == cap.id,
                                onClick = {
                                    if (selection == null) onOpenCap(id)
                                    else selection.select(cap.id)
                                },
                                onAction = { action ->
                                    when (action) {
                                        CapAction.CopyLink ->
                                            copyCapLink(context, cap, session.toasts)
                                        CapAction.Share -> shareCap(context, cap)
                                        CapAction.MakePrivate ->
                                            session.setPublic(cap, isPublic = false)
                                        CapAction.MakePublic ->
                                            session.setPublic(cap, isPublic = true)
                                        CapAction.Delete -> pendingDeleteId = cap.id
                                    }
                                },
                            )
                            if (
                                search == null &&
                                    library.refreshError == null &&
                                    !library.refreshing
                            ) {
                                LaunchedEffect(cap.id, caps, library.isLoadingMore) {
                                    library.loadMoreIfNeeded(cap)
                                }
                            }
                        }
                        if (library.isLoadingMore || (noMatches && library.refreshing)) {
                            item(key = "footer", contentType = "loading") {
                                Box(Modifier.fillMaxWidth().padding(16.dp), Alignment.Center) {
                                    CircularProgressIndicator(
                                        Modifier.size(24.dp),
                                        strokeWidth = 2.dp,
                                    )
                                }
                            }
                        } else if (
                            library.hasMore &&
                                library.refreshError == null &&
                                (search != null ||
                                    library.loadMoreError != null ||
                                    rows.caps.isEmpty())
                        ) {
                            item(key = "footer", contentType = "more") {
                                val text =
                                    stringResource(
                                        if (library.loadMoreError == null)
                                            R.string.library_search_load_more
                                        else R.string.home_load_more_failed
                                    )
                                val load: () -> Unit = {
                                    if (search != null) library.loadMoreForSearch()
                                    else library.retryLoadMore()
                                }
                                val button =
                                    Modifier.padding(
                                            horizontal = CapTheme.compactMargin,
                                            vertical = 8.dp,
                                        )
                                        .fillMaxWidth()
                                val enabled = !isRefreshing && !library.refreshing
                                if (noMatches) CapPrimaryButton(text, load, button, enabled)
                                else CapSecondaryButton(text, load, button, enabled)
                            }
                        }
                    } else if (status is LibraryModel.Status.Failed) {
                        item(key = "failed") {
                            Box(
                                Modifier.fillParentMaxSize().verticalScroll(rememberScrollState()),
                                Alignment.Center,
                            ) {
                                EmptyState(
                                    icon = CapIcons.Warning,
                                    title = stringResource(R.string.home_load_failed),
                                    description = status.error.description,
                                    actions = {
                                        InkButton(onClick = refresh) {
                                            Text(stringResource(R.string.home_try_again))
                                        }
                                    },
                                )
                            }
                        }
                    }
                }
                if (library.isEmpty && status == LibraryModel.Status.Loading) {
                    LibrarySkeleton()
                }
            }
            if (showAdd && !compact) {
                CapHairline()
                AddMenu(
                    showsNewFolder = folder == null && session.canCreateFolder,
                    onAction = onAdd,
                    modifier =
                        Modifier.padding(horizontal = CapTheme.compactMargin, vertical = 14.dp),
                    prominent = true,
                )
            } else if (!search.isNullOrEmpty() && !compact) {
                TextButton(
                    onClick = { updateQuery("") },
                    modifier = Modifier.fillMaxWidth().heightIn(min = 56.dp),
                ) {
                    Text(
                        stringResource(R.string.library_clear_search),
                        color = CapTheme.colors.link,
                        style = CapType.control,
                    )
                }
            }
        }
    }
}

@Composable
private fun LibrarySection(title: Int, total: Int? = null) {
    Row(
        modifier =
            Modifier.padding(horizontal = CapTheme.compactMargin)
                .padding(top = 16.dp, bottom = 8.dp),
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            stringResource(title),
            modifier = Modifier.semantics { heading() },
            color = CapTheme.colors.onCanvasSecondary,
            style = CapType.secondary,
        )
        if (total != null) {
            Text(
                CapFormat.count(total),
                color = CapTheme.colors.onCanvasSecondary,
                style = CapType.secondary,
            )
        }
    }
}

@Composable
private fun LibraryHeader(
    session: SessionModel,
    library: LibraryModel,
    folder: LibraryFolder?,
    compact: Boolean,
    onSorted: () -> Unit,
) {
    var sortOpen by rememberSaveable { mutableStateOf(false) }
    val sortable = library.availableSorts.size > 1 && library.caps.isNotEmpty()
    val sort: @Composable () -> Unit = {
        if (sortable) {
            SortControl(sort = library.sort, onClick = { sortOpen = true })
        }
    }
    if (folder == null) {
        ScopeBar(
            session = session,
            compact = compact,
            inPane = LocalCapSelection.current != null,
            trailing = sort,
        )
    } else {
        Column(Modifier.fillMaxWidth().padding(horizontal = CapTheme.compactMargin)) {
            if (!compact) {
                Text(
                    folder.name,
                    modifier = Modifier.padding(top = 12.dp, bottom = 8.dp).semantics { heading() },
                    style = CapType.opening,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            if (library.status == LibraryModel.Status.Loaded) {
                Row(
                    modifier = Modifier.heightIn(min = CapTheme.touchTarget),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        pluralStringResource(
                            R.plurals.folder_cap_count,
                            library.total,
                            library.total,
                        ),
                        modifier = Modifier.weight(1f),
                        style = CapType.bodyText,
                        color = CapTheme.colors.onCanvasSecondary,
                    )
                    Box(Modifier.widthIn(max = 136.dp)) { sort() }
                }
            }
        }
    }
    if (sortOpen && sortable) {
        SortSheet(
            library = library,
            onDismiss = { sortOpen = false },
            onSorted = onSorted,
        )
    }
}

@Composable
private fun SortControl(sort: LibrarySort, onClick: () -> Unit) {
    Row(
        modifier =
            Modifier.defaultMinSize(minHeight = CapTheme.touchTarget)
                .clickable(role = Role.Button, onClick = onClick)
                .padding(top = 12.dp, bottom = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text = stringResource(sort.label),
            modifier = Modifier.weight(1f, fill = false),
            color = CapTheme.colors.onCanvasSecondary,
            style = CapType.secondary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        Icon(
            painter = painterResource(CapIcons.ChevronDown),
            contentDescription = stringResource(R.string.library_sort_action),
            modifier = Modifier.padding(start = 6.dp).size(16.dp),
            tint = CapTheme.colors.onCanvasSecondary,
        )
    }
}

@Composable
private fun SortSheet(library: LibraryModel, onDismiss: () -> Unit, onSorted: () -> Unit) {
    LibrarySheet(
        title = stringResource(R.string.library_sort_title),
        closeLabel = stringResource(R.string.library_done),
        onDismiss = onDismiss,
    ) {
        Column(modifier = Modifier.selectableGroup()) {
            library.availableSorts.forEachIndexed { index, option ->
                CapRadioRow(
                    title = stringResource(option.label),
                    selected = library.sort == option,
                    onClick = {
                        if (library.selectSort(option)) {
                            onSorted()
                            onDismiss()
                        }
                    },
                    modifier = Modifier.heightIn(min = 54.dp),
                    bottomHairline = index != library.availableSorts.lastIndex,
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

@Composable
fun LibrarySkeleton(modifier: Modifier = Modifier) {
    val label = stringResource(R.string.home_loading)
    Column(
        modifier =
            modifier.fillMaxSize().clipToBounds().shimmering().clearAndSetSemantics {
                contentDescription = label
            }
    ) {
        repeat(SKELETON_ROWS) {
            Row(
                modifier =
                    Modifier.fillMaxWidth()
                        .height(90.dp)
                        .padding(horizontal = CapTheme.compactMargin),
                horizontalArrangement = Arrangement.spacedBy(16.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                SkeletonBlock(Modifier.size(width = 104.dp, height = 66.dp))
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(5.dp)) {
                    SkeletonText("A placeholder Cap title", CapType.control)
                    SkeletonText("2 hours ago, 120 views", CapType.secondary)
                }
            }
        }
    }
}

private const val SKELETON_ROWS = 6
