package so.cap.mobile.features.home

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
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
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleStartEffect
import kotlinx.coroutines.joinAll
import kotlinx.coroutines.launch
import so.cap.kit.CapFormat
import so.cap.kit.CapId
import so.cap.kit.Folder
import so.cap.mobile.R
import so.cap.mobile.app.LibraryModel
import so.cap.mobile.app.LibrarySort
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.UploadCenter
import so.cap.mobile.designsystem.CapHairline
import so.cap.mobile.designsystem.CapRadioRow
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.EmptyState
import so.cap.mobile.designsystem.InkButton
import so.cap.mobile.designsystem.SkeletonBlock
import so.cap.mobile.designsystem.SkeletonText
import so.cap.mobile.designsystem.shimmering

@Composable
fun LibraryContent(
    session: SessionModel,
    uploads: UploadCenter,
    library: LibraryModel,
    onOpenFolder: (Folder) -> Unit,
    onOpenCap: (CapId) -> Unit,
    onAdd: (AddAction) -> Unit,
    modifier: Modifier = Modifier,
    showsLibraryChrome: Boolean = true,
    onClose: (() -> Unit)? = null,
) {
    LifecycleStartEffect(library) {
        library.loadIfNeeded()
        onStopOrDispose { library.pausePolling() }
    }
    val caps = library.caps
    val rows = remember(caps) { caps.mapNotNull { cap -> CapId.parse(cap.id)?.let { it to cap } } }
    val selection = LocalCapSelection.current
    val status = library.status
    val scope = rememberCoroutineScope()
    val context = LocalContext.current
    var isRefreshing by remember { mutableStateOf(false) }
    var pendingDeleteId by rememberSaveable { mutableStateOf<String?>(null) }
    val listState = rememberLazyListState()
    val uploadJob = uploads.visibleJob
    LaunchedEffect(uploadJob) {
        if (uploadJob != null && listState.firstVisibleItemIndex <= 1) listState.scrollToItem(0)
    }
    val folderInsertionStamp = library.folderInsertionStamp
    LaunchedEffect(folderInsertionStamp) {
        if (library.takeFolderInsertion()) listState.scrollToItem(0)
    }
    val folders = library.folders
    val showsFolders = library.key.folderId == null && folders.isNotEmpty()
    val loadedEmpty =
        status == LibraryModel.Status.Loaded && library.isEmpty && library.loadMoreError == null
    val showsDesignedEmpty = loadedEmpty && showsLibraryChrome && library.key.folderId == null
    caps
        .firstOrNull { it.id == pendingDeleteId }
        ?.let { cap ->
            DeleteCapDialog(
                cap = cap,
                onConfirm = {
                    pendingDeleteId = null
                    session.delete(cap)
                },
                onDismiss = { pendingDeleteId = null },
            )
        }
    Column(modifier.fillMaxSize()) {
        if (showsLibraryChrome) {
            LibraryHeader(
                session,
                library,
                onAdd,
                showsDetails = !showsDesignedEmpty,
                onClose = onClose,
            )
        }
        PullToRefreshBox(
            isRefreshing = isRefreshing,
            onRefresh = {
                scope.launch {
                    isRefreshing = true
                    try {
                        joinAll(library.refresh(), session.refreshBootstrap())
                    } finally {
                        isRefreshing = false
                    }
                }
            },
            modifier = Modifier.weight(1f).fillMaxWidth(),
        ) {
            LazyColumn(
                modifier = Modifier.fillMaxSize().testTag("library"),
                state = listState,
                contentPadding = PaddingValues(bottom = 24.dp),
            ) {
                uploads.visibleJob?.let { job ->
                    item(key = "upload", contentType = "upload") {
                        UploadBanner(
                            job = job,
                            uploads = uploads,
                            session = session,
                            modifier = Modifier.padding(horizontal = CapTheme.spacing),
                        )
                    }
                }
                when {
                    showsDesignedEmpty -> {
                        item(key = "designed-empty", contentType = "empty") {
                            LibraryEmptyState(Modifier.fillParentMaxSize())
                        }
                    }
                    loadedEmpty -> {
                        item(key = "empty", contentType = "empty") {
                            Box(Modifier.fillParentMaxSize(), Alignment.Center) {
                                EmptyState(
                                    icon = R.drawable.ic_video_library,
                                    title = stringResource(R.string.home_folder_empty_title),
                                    modifier = Modifier.padding(horizontal = CapTheme.pageMargin),
                                    description = stringResource(R.string.home_empty_space),
                                )
                            }
                        }
                    }
                    else -> {
                        if (library.showingOfflineCache) {
                            item(key = "offline", contentType = "offline") {
                                Text(
                                    text =
                                        pluralStringResource(
                                            R.plurals.library_offline_saved_caps,
                                            caps.size,
                                            caps.size,
                                        ),
                                    modifier =
                                        Modifier.fillMaxWidth()
                                            .padding(
                                                horizontal = CapTheme.pageMargin,
                                                vertical = 8.dp,
                                            ),
                                    color = CapTheme.colors.textSecondary,
                                    style = CapType.small,
                                )
                            }
                        }
                        if (showsFolders) {
                            items(
                                folders,
                                key = { "folder:${it.id}" },
                                contentType = { "folder" },
                            ) { folder ->
                                LibraryFolderRow(folder = folder, onOpen = onOpenFolder)
                            }
                        }
                        items(rows, key = { (id) -> "cap:$id" }, contentType = { "cap" }) {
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
                            LaunchedEffect(cap.id, caps, library.isLoadingMore) {
                                library.loadMoreIfNeeded(cap)
                            }
                        }
                        if (library.isLoadingMore) {
                            item(key = "footer", contentType = "loading") {
                                Box(Modifier.fillMaxWidth().padding(16.dp), Alignment.Center) {
                                    CircularProgressIndicator(
                                        Modifier.size(24.dp),
                                        strokeWidth = 2.dp,
                                    )
                                }
                            }
                        } else if (library.loadMoreError != null) {
                            item(key = "footer", contentType = "retry") {
                                TextButton(
                                    onClick = { library.retryLoadMore() },
                                    modifier = Modifier.fillMaxWidth(),
                                ) {
                                    Text(
                                        text = stringResource(R.string.home_load_more_failed),
                                        style = CapType.small,
                                    )
                                }
                            }
                        }
                    }
                }
            }
            if (library.isEmpty && status == LibraryModel.Status.Loading) {
                LibrarySkeleton()
            } else if (library.isEmpty && status is LibraryModel.Status.Failed) {
                EmptyState(
                    icon = R.drawable.ic_warning,
                    title = stringResource(R.string.home_load_failed),
                    modifier = Modifier.align(Alignment.Center),
                    description = status.error.description,
                    actions = {
                        InkButton(onClick = { library.refresh() }) {
                            Text(stringResource(R.string.home_try_again))
                        }
                    },
                )
            }
        }
    }
}

@Composable
private fun LibraryHeader(
    session: SessionModel,
    library: LibraryModel,
    onAdd: (AddAction) -> Unit,
    showsDetails: Boolean = true,
    onClose: (() -> Unit)? = null,
) {
    var sortOpen by rememberSaveable { mutableStateOf(false) }
    Column {
        Row(
            modifier =
                Modifier.fillMaxWidth().height(CapTheme.touchTarget).padding(horizontal = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (onClose != null) {
                Box(
                    Modifier.size(CapTheme.touchTarget)
                        .clickable(
                            role = Role.Button,
                            onClickLabel = stringResource(R.string.recorder_close),
                            onClick = onClose,
                        ),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_cap_chevron_down),
                        contentDescription = stringResource(R.string.recorder_close),
                        modifier = Modifier.size(22.dp),
                        tint = MaterialTheme.colorScheme.onSurface,
                    )
                }
            }
            Spacer(Modifier.weight(1f))
            AddMenu(
                showsNewFolder = library.key.folderId == null && session.canCreateFolder,
                onAction = onAdd,
            )
        }
        if (showsDetails) {
            Row(
                modifier =
                    Modifier.fillMaxWidth()
                        .padding(horizontal = CapTheme.pageMargin)
                        .height(104.dp),
                verticalAlignment = Alignment.Bottom,
            ) {
                if (library.isEmpty && library.status == LibraryModel.Status.Loading) {
                    SkeletonBlock(Modifier.width(168.dp).height(72.dp).shimmering())
                } else {
                    Text(
                        text = CapFormat.count(library.total),
                        color = MaterialTheme.colorScheme.onBackground,
                        maxLines = 1,
                        style = CapType.libraryCount,
                    )
                }
                Text(
                    text = stringResource(R.string.library_caps_label),
                    modifier =
                        Modifier.padding(start = 10.dp, bottom = 10.dp).semantics { heading() },
                    color = MaterialTheme.colorScheme.onBackground,
                    style = CapType.panelTitle,
                )
            }
        }
        Box(Modifier.padding(horizontal = CapTheme.pageMargin)) {
            ScopeBar(
                session = session,
                trailing = {
                    val sorts = library.availableSorts
                    if (sorts.size > 1 && library.caps.isNotEmpty()) {
                        SortControl(
                            sort = library.sort,
                            onClick = { sortOpen = true },
                        )
                    }
                },
            )
        }
    }
    if (sortOpen) {
        SortSheet(
            library = library,
            onDismiss = { sortOpen = false },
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
            color = MaterialTheme.colorScheme.onSurface,
            style = CapType.body.copy(fontWeight = FontWeight.SemiBold),
        )
        Icon(
            painter = painterResource(R.drawable.ic_cap_chevron_down),
            contentDescription = stringResource(R.string.library_sort_action),
            modifier = Modifier.padding(start = 4.dp).size(12.dp),
            tint = MaterialTheme.colorScheme.onSurface,
        )
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun SortSheet(library: LibraryModel, onDismiss: () -> Unit) {
    ModalBottomSheet(
        onDismissRequest = onDismiss,
        shape = RoundedCornerShape(topStart = CapTheme.sheetRadius, topEnd = CapTheme.sheetRadius),
        containerColor = MaterialTheme.colorScheme.surface,
        dragHandle = null,
    ) {
        Column(
            modifier =
                Modifier.fillMaxWidth()
                    .selectableGroup()
                    .padding(horizontal = CapTheme.pageMargin)
                    .padding(top = 22.dp, bottom = 28.dp)
        ) {
            Text(
                text = stringResource(R.string.library_sort_title),
                modifier = Modifier.padding(bottom = 8.dp).semantics { heading() },
                color = CapTheme.colors.textSecondary,
                style = CapType.small,
            )
            library.availableSorts.forEachIndexed { index, option ->
                CapRadioRow(
                    title = stringResource(option.label),
                    selected = library.sort == option,
                    onClick = {
                        if (library.selectSort(option)) onDismiss()
                    },
                    modifier = Modifier.height(54.dp),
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
                    Modifier.fillMaxWidth().height(80.dp).padding(horizontal = CapTheme.pageMargin),
                horizontalArrangement = Arrangement.spacedBy(16.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                SkeletonBlock(Modifier.size(48.dp))
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(5.dp)) {
                    SkeletonText("A placeholder Cap title", CapType.rowTitle)
                    SkeletonText("2 hours ago, 120 views", CapType.metadata)
                }
                SkeletonText("0:42", CapType.detailTitle)
            }
            CapHairline(Modifier.padding(start = CapTheme.pageMargin + 64.dp))
        }
    }
}

private const val SKELETON_ROWS = 6
