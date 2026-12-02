package so.cap.mobile.features.home

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.wrapContentHeight
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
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
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleStartEffect
import kotlinx.coroutines.joinAll
import kotlinx.coroutines.launch
import so.cap.kit.CapFormat
import so.cap.kit.CapId
import so.cap.kit.Folder
import so.cap.mobile.R
import so.cap.mobile.app.LibraryModel
import so.cap.mobile.app.LibraryScope
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.UploadCenter
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.EmptyState
import so.cap.mobile.designsystem.InkButton
import so.cap.mobile.designsystem.SectionHeader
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
) {
    LifecycleStartEffect(library) {
        library.loadIfNeeded()
        onStopOrDispose { library.pausePolling() }
    }
    val caps = library.caps
    val rows = remember(caps) { caps.mapNotNull { cap -> CapId.parse(cap.id)?.let { it to cap } } }
    val status = library.status
    val selection = LocalCapSelection.current
    val scope = rememberCoroutineScope()
    val context = LocalContext.current
    var isRefreshing by remember { mutableStateOf(false) }
    var pendingDeleteId by rememberSaveable { mutableStateOf<String?>(null) }
    val listState = rememberLazyListState()
    val uploadJob = uploads.visibleJob
    LaunchedEffect(uploadJob) {
        if (uploadJob != null && listState.firstVisibleItemIndex <= 1) listState.scrollToItem(0)
    }
    val folders = library.folders
    val showsFolders = library.key.folderId == null && folders.isNotEmpty()
    var showedFolders by remember { mutableStateOf(showsFolders) }
    SideEffect {
        // The list keeps its first visible item in place by key, so a folder strip that
        // appears above the first Cap would otherwise land above the viewport.
        if (showsFolders && !showedFolders && !listState.canScrollBackward) {
            listState.requestScrollToItem(0)
        }
        showedFolders = showsFolders
    }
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
        modifier = modifier.fillMaxSize(),
    ) {
        LazyColumn(
            modifier = Modifier.fillMaxSize().testTag("library"),
            state = listState,
            contentPadding = PaddingValues(top = 8.dp, bottom = 24.dp),
            verticalArrangement = Arrangement.spacedBy(if (selection == null) 22.dp else 8.dp),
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
            if (showsFolders) {
                item(key = "folders", contentType = "folders") {
                    FolderStrip(folders = folders, onOpen = onOpenFolder)
                }
                if (caps.isNotEmpty()) {
                    item(key = "caps-header", contentType = "header") {
                        SectionHeader(
                            title = stringResource(R.string.home_caps_section),
                            modifier = Modifier.padding(horizontal = CapTheme.spacing),
                            trailing = library.total.takeIf { it > 0 }?.let(CapFormat::count),
                        )
                    }
                }
            }
            if (
                status == LibraryModel.Status.Loaded &&
                    caps.isEmpty() &&
                    library.loadMoreError == null
            ) {
                item(key = "empty", contentType = "empty") {
                    EmptyState(
                        icon = R.drawable.ic_video_library,
                        title =
                            stringResource(
                                if (library.key.folderId == null) {
                                    R.string.home_empty_title
                                } else {
                                    R.string.home_folder_empty_title
                                }
                            ),
                        modifier =
                            Modifier.padding(top = 40.dp).padding(horizontal = CapTheme.spacing),
                        description =
                            stringResource(
                                if (library.key.scope == LibraryScope.Personal) {
                                    R.string.home_empty_personal
                                } else {
                                    R.string.home_empty_space
                                }
                            ),
                        actions =
                            if (library.key.scope == LibraryScope.Personal) {
                                {
                                    AddMenu(
                                        showsNewFolder =
                                            library.key.folderId == null && session.canCreateFolder,
                                        onAction = onAdd,
                                        prominent = true,
                                    )
                                }
                            } else {
                                null
                            },
                    )
                }
            }
            items(rows, key = { (id) -> "cap:$id" }, contentType = { "cap" }) { (id, cap) ->
                val onAction: (CapAction) -> Unit = { action ->
                    when (action) {
                        CapAction.CopyLink -> copyCapLink(context, cap, session.toasts)
                        CapAction.Share -> shareCap(context, cap)
                        CapAction.MakePrivate -> session.setPublic(cap, isPublic = false)
                        CapAction.MakePublic -> session.setPublic(cap, isPublic = true)
                        CapAction.Delete -> pendingDeleteId = cap.id
                    }
                }
                if (selection == null) {
                    CapCard(
                        cap = cap,
                        userId = session.credentials.userId,
                        onClick = { onOpenCap(id) },
                        onAction = onAction,
                        modifier = Modifier.padding(horizontal = CapTheme.spacing),
                    )
                } else {
                    CapRow(
                        cap = cap,
                        userId = session.credentials.userId,
                        isSelected = selection.selected == cap.id,
                        onClick = { selection.select(cap.id) },
                        onAction = onAction,
                        modifier = Modifier.padding(horizontal = CapTheme.spacing - 8.dp),
                    )
                }
                LaunchedEffect(cap.id, caps, library.isLoadingMore) {
                    library.loadMoreIfNeeded(cap)
                }
            }
            if (library.isLoadingMore) {
                item(key = "footer", contentType = "loading") {
                    Box(Modifier.fillMaxWidth().padding(16.dp), Alignment.Center) {
                        CircularProgressIndicator(Modifier.size(24.dp), strokeWidth = 2.dp)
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
                            style = CapType.footnote,
                        )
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

@Composable
fun LibrarySkeleton(modifier: Modifier = Modifier) {
    val label = stringResource(R.string.home_loading)
    Column(
        modifier =
            modifier
                .fillMaxSize()
                .clipToBounds()
                .wrapContentHeight(Alignment.Top, unbounded = true)
                .padding(horizontal = CapTheme.spacing, vertical = 8.dp)
                .shimmering()
                .clearAndSetSemantics { contentDescription = label },
        verticalArrangement = Arrangement.spacedBy(22.dp),
    ) {
        repeat(SKELETON_CARDS) {
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                SkeletonBlock(Modifier.fillMaxWidth().aspectRatio(16f / 9f))
                SkeletonText("A placeholder Cap title", CapType.headline)
                SkeletonText("2 hours ago · 120 views", CapType.subheadline)
            }
        }
    }
}

private const val SKELETON_CARDS = 3
