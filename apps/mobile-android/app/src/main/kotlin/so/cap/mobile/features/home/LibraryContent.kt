package so.cap.mobile.features.home

import android.text.format.DateFormat
import androidx.activity.compose.BackHandler
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyGridItemScope
import androidx.compose.foundation.lazy.grid.LazyGridScope
import androidx.compose.foundation.lazy.grid.LazyGridState
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.lazy.grid.rememberLazyGridState
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Text
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.material3.pulltorefresh.rememberPullToRefreshState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.rememberGraphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.layout
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.hideFromAccessibility
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleResumeEffect
import androidx.lifecycle.compose.LifecycleStartEffect
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import java.time.ZoneId
import kotlin.time.Duration
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.delay
import kotlinx.coroutines.joinAll
import kotlinx.coroutines.launch
import okhttp3.OkHttpClient
import so.cap.kit.CapApiError
import so.cap.kit.CapId
import so.cap.kit.CapSummary
import so.cap.kit.Folder
import so.cap.kit.LibraryPeriod
import so.cap.kit.LibraryTimeline
import so.cap.kit.ShareLinkParser
import so.cap.mobile.R
import so.cap.mobile.app.ContentMark
import so.cap.mobile.app.LibraryLayout
import so.cap.mobile.app.LibraryModel
import so.cap.mobile.app.LibraryScope
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.Toast
import so.cap.mobile.app.UploadCenter
import so.cap.mobile.app.UploadJob
import so.cap.mobile.app.UploadPhase
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapSpinner
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.openInBrowser
import so.cap.mobile.designsystem.rememberCapHaptics
import so.cap.mobile.designsystem.thumbnailBucket
import so.cap.mobile.designsystem.toastsStandHere
import so.cap.mobile.features.cap.RenameSheet

private val BACK_ONLINE = listOf(Duration.ZERO, 2.seconds, 8.seconds)

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun LibraryContent(
    session: SessionModel,
    uploads: UploadCenter,
    library: LibraryModel,
    media: OkHttpClient,
    onOpenFolder: (Folder) -> Unit,
    onOpenCap: (CapId) -> Unit,
    onAdd: (AddAction) -> Unit,
    modifier: Modifier = Modifier,
    folder: LibraryFolder? = null,
    onClose: (() -> Unit)? = null,
    phone: LibraryPhone? = null,
    onOpenUnsent: (String) -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val haptics = rememberCapHaptics()
    val density = LocalDensity.current
    val preferences = session.libraryPreferences
    val opened = LocalCapSelection.current
    val words = rememberTextFieldState()
    var isSearchOpen by rememberSaveable { mutableStateOf(false) }
    // The list and its state change together: read inside the list, a new value would reach the
    // items a pass before the state, which would then lose its place.
    val searching = isSearchOpen
    val query = if (searching) words.text.toString() else null
    val search: (String?) -> Unit = { text ->
        isSearchOpen = text != null
        words.setTextAndPlaceCursorAtEnd(text.orEmpty())
    }
    val selection = rememberLibrarySelection()
    val peek = rememberCapPeek()
    var renaming by remember { mutableStateOf<CapSummary?>(null) }
    var visit by remember { mutableIntStateOf(0) }
    LifecycleStartEffect(library) {
        visit += 1
        library.loadIfNeeded(resumingSearch = isSearchOpen)
        onStopOrDispose {
            library.pausePolling()
        }
    }
    val lifecycle = LocalLifecycleOwner.current
    LaunchedEffect(phone?.here, lifecycle) {
        phone?.here?.let { here ->
            lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) { here.follow() }
        }
    }
    // A Cap in a folder is also in the library. Only the folder's own pictures fly to its page.
    var opensFolder by rememberSaveable { mutableStateOf(false) }
    LifecycleResumeEffect(library) {
        opensFolder = false
        onPauseOrDispose {}
    }
    val openFolder: (Folder) -> Unit = {
        opensFolder = true
        onOpenFolder(it)
    }
    val untitled = stringResource(R.string.cap_untitled)
    val screenshot = stringResource(R.string.cap_kind_screenshot)
    val reach =
        remember(library, library.folders) {
            SearchReach(
                library,
                if (folder != null) emptyList()
                else
                    library.folders.map {
                        it to session.library(library.key.copy(folderId = it.id))
                    },
            )
        }
    LaunchedEffect(reach, searching) { if (searching) reach.readFolders() }
    val inFolders by
        remember(reach, searching) {
            derivedStateOf { if (searching) reach.inFolders else emptyList() }
        }
    val onPhone = phone?.here?.items.orEmpty()
    val index =
        remember(library, library.caps, library.folders, inFolders, onPhone, untitled, screenshot) {
            LibraryIndex(library, untitled, screenshot, inFolders, onPhone)
        }
    val rows = remember(index, query) { index.rows(query) }
    val is24Hour = DateFormat.is24HourFormat(context)
    val timeline =
        remember(library.caps, visit, is24Hour) {
            LibraryTimeline(zone = ZoneId.systemDefault(), is24Hour = is24Hour)
        }

    val browseState = rememberLazyGridState()
    val searchState = rememberLazyGridState()
    val grid = if (searching) searchState else browseState
    val browseMorph = remember { LibraryMorph(browseState).apply { layout = preferences.layout } }
    val searchMorph = remember { LibraryMorph(searchState).apply { layout = LibraryLayout.LIST } }
    val morph = if (searching) searchMorph else browseMorph
    val screen = rememberGraphicsLayer()
    // Before the new matches are laid out: the list would otherwise hold on to the Cap at its top.
    val results = remember { SearchResults(query) }
    SideEffect {
        if (results.query != query) searchState.requestScrollToItem(0)
        results.query = query
    }

    BackHandler(enabled = searching && opened?.selected == null) { search(null) }
    BackHandler(enabled = selection.isActive) { selection.clear() }

    var isRefreshing by remember { mutableStateOf(false) }
    val refresh: () -> Unit = {
        if (!isRefreshing) {
            scope.launch {
                isRefreshing = true
                try {
                    joinAll(library.refresh(forSearch = isSearchOpen), session.refreshBootstrap())
                } finally {
                    isRefreshing = false
                }
            }
        }
    }
    LaunchedEffect(library.folderInsertionStamp) {
        if (library.takeFolderInsertion()) browseState.animateScrollToItem(0)
    }

    val userId = session.credentials.userId
    val stopped = stringResource(R.string.library_upload_stopped)
    val undoLabel = stringResource(R.string.library_undo)
    val delete: (List<CapSummary>) -> Unit = { caps ->
        val ids = caps.mapTo(mutableSetOf()) { it.id }
        val sending = uploads.jobs.filter { it.isActive && it.capId in ids }
        val message = stopped.takeIf { caps.size == 1 && sending.isNotEmpty() }
        val undo = { sending.forEach { uploads.resume(it.id) } }
        if (deleteCaps(context, session, caps, message, undo)) {
            sending.forEach(uploads::stop)
            opened
                ?.selected
                ?.takeIf { id -> caps.any { it.id == id && it.isOwned(userId) } }
                ?.let { opened.trackDeletion(it, CompletableDeferred(true)) }
        }
    }
    val run: (CapAction, CapSummary) -> Unit = { action, cap ->
        when (action) {
            CapAction.CopyLink -> {
                copyCapLink(context, cap, session.toasts)
                haptics.confirm()
            }
            CapAction.Share -> shareCap(context, cap)
            CapAction.Rename -> renaming = cap
            CapAction.MakePrivate -> session.setPublic(cap, isPublic = false)
            CapAction.MakePublic -> session.setPublic(cap, isPublic = true)
            CapAction.Delete,
            CapAction.StopUpload -> delete(listOf(cap))
        }
    }
    val stop: (UploadJob) -> Unit = { job ->
        val undo = Toast.Action(undoLabel) { uploads.resume(job.id) }.takeIf { uploads.stop(job) }
        session.toasts.show(stopped, CapIcons.Upload, Toast.Style.Info, undo)
    }
    val keyboard = LocalSoftwareKeyboardController.current
    val open: (CapSummary) -> Unit = { cap ->
        if (searching) query?.let(preferences::remember)
        keyboard?.hide()
        CapId.parse(cap.id)?.let { if (opened == null) onOpenCap(it) else opened.select(cap.id) }
    }
    val touch =
        remember(grid, morph) {
            LibraryTouchHandler(grid, morph, selection, peek, haptics, scope, density)
        }
    val actions =
        remember(touch) {
            object : CapItemActions {
                var onOpen: (CapSummary) -> Unit = {}
                var onRun: (CapAction, CapSummary) -> Unit = { _, _ -> }

                override fun open(cap: CapSummary) {
                    if (selection.isActive) {
                        haptics.detent()
                        selection.toggle(cap.id)
                    } else {
                        onOpen(cap)
                    }
                }

                override fun peek(cap: CapSummary) {
                    val entry = touch.entries["cap:${cap.id}"] ?: return
                    touch.pictureOf(entry)?.let { peek.open(entry, it) }
                }

                override fun run(action: CapAction, cap: CapSummary) = onRun(action, cap)
            }
        }
    val changeLayout: (LibraryLayout) -> Unit = { next ->
        if (next != browseMorph.layout) {
            preferences.show(next)
            scope.launch { browseMorph.fly(screen) { browseMorph.layout = next } }
        }
    }

    val scopeName =
        session.spaces.firstOrNull { it.id == library.key.scope.spaceId }?.name
            ?: stringResource(R.string.home_title_personal)
    val title = folder?.name ?: scopeName
    val environment = LocalCapEnvironment.current
    val manageFolder: ((String) -> Unit)? =
        if (!session.managesFolders(library.key.scope)) null
        else ({ id -> openInBrowser(context, environment.folderUrl(library.key.scope, id)) })
    val showsAdd = folder == null || library.key.scope == LibraryScope.Personal
    val status = library.status
    val searchCovers = searchCovers(session, library, folder)

    // The dock rides on the keyboard only for its own field, not for one in a dialog above it.
    val dockEdge =
        if (searching) WindowInsets.navigationBars.union(WindowInsets.ime)
        else WindowInsets.navigationBars

    BoxWithConstraints(modifier.fillMaxSize()) {
        val margin = CapTheme.compactMargin
        val large = density.fontScale > 1.3f
        val layout = morph.layout
        val columns =
            when {
                layout == LibraryLayout.LIST -> if (maxWidth >= 640.dp) 2 else 1
                large && maxWidth < 600.dp -> 1
                else -> pictureColumns(maxWidth - margin * 2)
            }
        // Items glide when the list changes. When the window does, they are simply in their new
        // place.
        var settledWidth by remember { mutableStateOf(maxWidth) }
        LaunchedEffect(maxWidth) {
            withFrameNanos {}
            settledWidth = maxWidth
        }
        val glides = settledWidth == maxWidth
        val pairs = pictureColumns(maxWidth - margin * 2) == 2 && !large
        val byTime = library.sort.isByTime
        val groups =
            remember(rows, timeline, byTime, pairs, columns >= 3, library.hasMore, searching) {
                libraryGroups(
                    rows.caps,
                    timeline,
                    byTime && !searching,
                    pairs && !searching,
                    finished = !library.hasMore,
                    joinsRecent = columns >= 3,
                    place = rows::place,
                )
            }
        val entries = remember(groups) { groups.flatMap { it.entries } }
        if (entries.isNotEmpty()) ContentMark("library")
        val firstKeys = remember(entries) { entries.take(FOLDER_FLIGHTS).map { it.key } }
        val listPicture = if (maxWidth < 380.dp || large) 112.dp else LIST_PICTURE
        val pixels =
            remember(maxWidth, density) {
                val full = maxWidth - margin * 2
                val tiles = pictureColumns(full)
                val tile = (full - GAP * (tiles - 1)) / tiles
                with(density) {
                    PicturePixels(
                        tile = thumbnailBucket(maxOf(tile, LIST_PICTURE).toPx()),
                        wide = thumbnailBucket(full.toPx()),
                    )
                }
            }
        SideEffect {
            morph.margin = with(density) { margin.toPx() }
            morph.listPictureWidth = with(density) { listPicture.toPx() }
            touch.entries = entries.associateBy { it.key }
            touch.order = entries.map { it.cap.id }
            touch.onLayout = if (searching) null else changeLayout
            touch.onAction = { action, entry ->
                peek.close()
                run(action, entry.cap)
            }
            actions.onOpen = open
            actions.onRun = run
        }
        LaunchedEffect(entries) {
            if (selection.isActive) selection.keepOnly(entries.mapTo(mutableSetOf()) { it.cap.id })
        }
        LoadsAhead(library, grid, enabled = !searching)

        val jobs = uploads.jobs
        val ownFrames = remember { mutableStateMapOf<String, ImageBitmap>() }
        val outgoing = uploads.outgoing
        LaunchedEffect(library, outgoing.isOffline) {
            if (outgoing.isOffline) return@LaunchedEffect
            // The first request on a network that has just come back is often lost.
            for (wait in BACK_ONLINE) {
                if (library.refreshError != CapApiError.Offline) break
                delay(wait)
                library.refresh().join()
            }
        }
        val unsent = outgoing.items.filter { it.userId == userId }
        val sent = jobs.map { it.capId ?: it.id } + unsent.map { it.capId ?: it.id }
        // An import has a picture only once its file has been copied here.
        LaunchedEffect(sent, jobs.count { it.keptBytes != null }) {
            sent
                .filter { it !in ownFrames }
                .forEach { id -> outgoing.picture(id)?.let { ownFrames[id] = it.asImageBitmap() } }
        }
        val shownIds = remember(entries) { entries.mapTo(mutableSetOf()) { it.cap.id } }
        val isPersonal = library.key.scope == LibraryScope.Personal
        val leavingHere = jobs.filter {
            val isHere =
                it.folderId == library.key.folderId ||
                    (library.key.folderId == null && it.phase is UploadPhase.Failed)
            !searching &&
                isPersonal &&
                isHere &&
                it.phase !is UploadPhase.Done &&
                (it.capId == null || it.capId !in shownIds)
        }

        // The server may have made its Cap already, without this list having heard of it.
        val unlisted = unsent.filter {
            (it.capId == null || it.capId !in shownIds) &&
                it.folderId == library.key.folderId &&
                isPersonal &&
                !searching
        }
        val waitingForNetwork = stringResource(R.string.library_waiting_for_network)
        val resources = LocalResources.current
        val failure: (String) -> String = {
            resources.getString(R.string.library_upload_failed, it)
        }
        val state: (LibraryEntry) -> CapItemState = { entry ->
            val cap = entry.cap
            val leaving = outgoing.of(cap.id)
            val job = jobs.firstOrNull { it.capId == cap.id && it.isActive }
            CapItemState(
                owned = cap.isOwned(userId),
                progress = CapProgress.of(cap, job, leaving),
                isUploading = job != null,
                isChoosing = selection.isActive,
                isChosen = cap.id in selection.ids,
                isOpen = opened?.selected == cap.id,
                isLifted = peek.entry?.cap?.id == cap.id,
                opensFromHere = !opensFolder,
                ownFrame = ownFrames[cap.id],
                status =
                    leaving?.failure?.let { failure(it) }
                        ?: waitingForNetwork.takeIf { leaving?.isWaiting == true },
            )
        }

        Column(
            Modifier.fillMaxSize()
                .windowInsetsPadding(
                    WindowInsets.safeDrawing.only(
                        WindowInsetsSides.Top + WindowInsetsSides.Horizontal
                    )
                )
                .semantics { if (peek.isOpen) hideFromAccessibility() }
        ) {
            LibraryBar(
                title = title,
                onBack = if (searching) ({ search(null) }) else folder?.onBack ?: onClose,
                backLabel =
                    stringResource(
                        when {
                            searching -> R.string.library_close_search
                            folder != null -> R.string.navigate_back
                            else -> R.string.recorder_close
                        }
                    ),
                grid = grid,
                selection = selection,
                onSelectAll =
                    if (entries.isEmpty() || selection.ids.size == entries.size) null
                    else ({ selection.selectAll(touch.order) }),
            ) {
                val manage = folder?.let { inside -> manageFolder?.let { { it(inside.id) } } }
                if (!searching && (library.caps.isNotEmpty() || manage != null)) {
                    LibraryViewMenu(
                        hasCaps = library.caps.isNotEmpty(),
                        layout = browseMorph.layout,
                        sort = library.sort,
                        sorts = library.availableSorts,
                        onLayout = changeLayout,
                        onSort = { next ->
                            scope.launch {
                                library.selectSort(next)?.join()
                                browseState.scrollToItem(0)
                            }
                        },
                        onSelect = selection::begin,
                        onManage = manage,
                    )
                }
            }
            val pull = rememberPullToRefreshState()
            val dockInsets = dockEdge.asPaddingValues()
            PullToRefreshBox(
                isRefreshing = isRefreshing,
                onRefresh = refresh,
                state = pull,
                modifier = Modifier.weight(1f).fillMaxWidth(),
                indicator = {
                    RefreshDial(pull, isRefreshing, Modifier.align(Alignment.TopCenter))
                },
            ) {
                LazyVerticalGrid(
                    columns = GridCells.Fixed(columns),
                    modifier =
                        Modifier.fillMaxSize()
                            .testTag("library")
                            .onGloballyPositioned { touch.origin = it.positionInRoot() }
                            .pointerInput(touch) { detectLibraryTouch(touch) }
                            .drawsMorph(morph, screen),
                    state = grid,
                    contentPadding =
                        PaddingValues(
                            start = margin,
                            end = margin,
                            bottom = DOCK_HEIGHT + 32.dp + dockInsets.calculateBottomPadding(),
                        ),
                    horizontalArrangement = Arrangement.spacedBy(GAP),
                ) {
                    if (searching) {
                        searchItems(
                            query = query.orEmpty(),
                            rows = rows,
                            entries = entries,
                            reach = reach,
                            covers = searchCovers,
                            recent = preferences.searches,
                            scopeName = title,
                            onRecent = { search(it) },
                            onForget = { preferences.forgetSearches() },
                            onOpenFolder = {
                                query?.let(preferences::remember)
                                openFolder(it)
                            },
                            onOpenLink = { link ->
                                search(null)
                                ShareLinkParser.targetFromUserInput(link)?.let { onOpenCap(it.id) }
                            },
                            onClear = { search("") },
                            isFolder = folder != null,
                            phoneItem = { item ->
                                if (phone != null) {
                                    PhoneListItem(
                                        phone.here,
                                        item,
                                        item.stamp(timeline),
                                        rows.marks(item),
                                        onOpen = {
                                            query?.let(preferences::remember)
                                            keyboard?.hide()
                                            phone.onOpen(item)
                                        },
                                    )
                                }
                            },
                        ) { entry ->
                            CapListItem(
                                entry,
                                state(entry),
                                pixels.tile,
                                actions,
                                pictureWidth = listPicture,
                                marks = rows.marks(entry.cap),
                            )
                        }
                        return@LazyVerticalGrid
                    }
                    wide("title") {
                        LibraryTitle(
                            title = title,
                            detail = libraryDetail(session, library, folder),
                            places =
                                if (folder != null) null
                                else
                                    LibraryPlaces(
                                        spaces = session.spaces,
                                        organizations = session.bootstrap?.organizations.orEmpty(),
                                        organizationId = session.organizationId,
                                        selected = session.libraryScope,
                                        isSwitching = session.isSwitchingOrganization,
                                    ),
                            onSelect = { session.select(it) },
                            onSwitchOrganization = { session.switchOrganization(it) },
                        )
                    }
                    if (library.folders.isNotEmpty() || onPhone.isNotEmpty()) {
                        wide("folders") {
                            FolderStrip(
                                folders = library.folders,
                                contents = {
                                    session.library(library.key.copy(folderId = it.id))
                                },
                                known = { session.foldered.known(session.credentials.userId, it) },
                                isOffline = outgoing.isOffline,
                                onOpen = openFolder,
                                onManage = manageFolder?.let { manage -> { manage(it.id) } },
                                phone = phone,
                                margin = margin,
                                modifier =
                                    Modifier.bleeds(margin).padding(top = 8.dp, bottom = 8.dp),
                            )
                        }
                    }
                    if (status is LibraryModel.Status.Failed) {
                        wide("failed") {
                            LibraryMessage(
                                stringResource(R.string.home_load_failed),
                                status.error.description,
                                Modifier.padding(top = 72.dp),
                                action = stringResource(R.string.home_try_again) to refresh,
                            )
                        }
                        return@LazyVerticalGrid
                    }
                    if (library.isEmpty && status != LibraryModel.Status.Loaded) {
                        wide("loading") {
                            LibrarySkeleton(Modifier.height(720.dp), columns)
                        }
                        return@LazyVerticalGrid
                    }
                    if (library.refreshError != null) {
                        wide("offline") {
                            RefreshNotice(library, if (isRefreshing) null else refresh)
                        }
                    }
                    leavingHere.asReversed().forEach { job ->
                        wide("upload:${job.id}") {
                            UploadTile(
                                job,
                                ownFrame = ownFrames[job.capId ?: job.id],
                                isOffline = outgoing.isOffline,
                                onRetry = { uploads.retry(job.id) },
                                onStop = { stop(job) },
                                onChooseFile =
                                    if (showsAdd) ({ onAdd(AddAction.UploadFiles) }) else null,
                                onGiveUp = { uploads.giveUp(job) },
                                modifier =
                                    Modifier.animateItem().padding(top = 8.dp, bottom = 12.dp),
                            )
                        }
                    }
                    unlisted.asReversed().forEach { cap ->
                        wide("unsent:${cap.id}") {
                            UnsentTile(
                                cap,
                                ownFrames[cap.capId ?: cap.id],
                                onOpen = {
                                    val made = cap.capId?.let(CapId::parse)
                                    if (made != null) onOpenCap(made) else onOpenUnsent(cap.id)
                                },
                                Modifier.animateItem().padding(top = 8.dp, bottom = 12.dp),
                            )
                        }
                    }
                    if (
                        library.isEmpty &&
                            !library.hasMore &&
                            leavingHere.isEmpty() &&
                            unlisted.isEmpty()
                    ) {
                        wide("empty") {
                            LibraryEmptyState(
                                library.key,
                                onRecord = if (showsAdd) ({ onAdd(AddAction.Record) }) else null,
                                modifier = Modifier.padding(top = 24.dp),
                            )
                        }
                    }
                    groups.forEach { group ->
                        if (group.period != null) {
                            stickyHeader(
                                key = "period:${group.period}",
                                contentType = "period",
                            ) {
                                PeriodHeader(group, morph)
                            }
                        }
                        items(
                            group.entries,
                            key = { it.key },
                            span = {
                                GridItemSpan(
                                    if (it.isWide && columns == 2 && layout == LibraryLayout.GRID)
                                        maxLineSpan
                                    else 1
                                )
                            },
                            contentType = { "cap" },
                        ) { entry ->
                            val picture = folder?.let { inside ->
                                folderPictureKey(inside.id, entry.cap.id).takeIf {
                                    entry.key in firstKeys
                                }
                            }
                            val moves =
                                if (glides && morph.isAtRest) Modifier.animateItem() else Modifier
                            val size = if (entry.isWide) pixels.wide else pixels.tile
                            if (layout == LibraryLayout.GRID) {
                                CapTile(
                                    entry,
                                    state(entry),
                                    size,
                                    actions,
                                    morph,
                                    moves.padding(bottom = 16.dp),
                                    picture,
                                )
                            } else {
                                CapListItem(
                                    entry,
                                    state(entry),
                                    size,
                                    actions,
                                    moves,
                                    morph,
                                    listPicture,
                                    picture,
                                )
                            }
                        }
                    }
                    if (library.hasMore) {
                        wide("more") { MoreFooter(library) }
                    }
                }
            }
        }

        Box(
            Modifier.align(Alignment.BottomCenter)
                .fillMaxWidth()
                .dockGround(isSolid = searching, isNarrow = maxWidth > DOCK_WIDTH + 96.dp)
                .windowInsetsPadding(
                    dockEdge.union(WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal))
                )
                .semantics { if (peek.isOpen) hideFromAccessibility() }
                .padding(start = 16.dp, top = 20.dp, end = 16.dp, bottom = 12.dp),
            contentAlignment = Alignment.Center,
        ) {
            val chosen = { entries.map { it.cap }.filter { it.id in selection.ids } }
            LibraryDock(
                words = if (searching) words else null,
                hint =
                    stringResource(
                        if (folder != null) R.string.library_search_folder
                        else R.string.library_search_all
                    ),
                modifier = Modifier.toastsStandHere(),
                onSearch = search,
                selection = selection,
                onCopy = {
                    copyCapLinks(context, chosen(), session.toasts)
                    haptics.confirm()
                    selection.clear()
                },
                onShare = { shareCaps(context, chosen()) },
                onDelete = {
                    delete(chosen())
                    selection.clear()
                },
                add =
                    if (showsAdd) {
                        { AddMenu(folder == null && session.canCreateFolder, onAdd) }
                    } else null,
            )
        }

        CapPeek(
            peek = peek,
            owned = { it.isOwned(userId) },
            isUploading = { cap -> jobs.any { it.capId == cap.id && it.isActive } },
            pixels = { if (it.isWide) pixels.wide else pixels.tile },
            onOpen = {
                if (opened != null) peek.close()
                open(it)
            },
            onAction = { action, cap ->
                peek.close()
                run(action, cap)
            },
            onSelect = {
                peek.close()
                selection.toggle(it.id)
            },
            onMove =
                if (folder == null && library.folders.isEmpty()) null
                else
                    ({
                        peek.close()
                        openInBrowser(context, environment.capsUrl(library.key))
                    }),
            video = { cap, fill -> PeekVideo(cap, session.api, media, fill) },
        )
    }

    renaming?.let { cap ->
        RenameSheet(
            title = cap.title,
            onSave = { session.rename(cap, it)?.await() },
            onDismiss = { renaming = null },
        )
    }
}

// The list ends softly behind the dock. While a keyboard is open the ground under the field is
// solid, so no strip of the list shows between the two. A dock with room beside it lets the list
// run on past its sides.
@Composable
private fun Modifier.dockGround(isSolid: Boolean, isNarrow: Boolean): Modifier {
    val canvas = CapTheme.colors.canvas
    val solidAt by animateDpAsState(if (isSolid) 40.dp else 78.dp, CapMotion.snappy())
    val ground by
        animateFloatAsState(
            if (isNarrow && !isSolid) 0f else 1f,
            CapMotion.fade(),
            label = "ground",
        )
    return drawBehind {
        drawRect(
            Brush.verticalGradient(
                0f to canvas.copy(alpha = 0f),
                0.56f to canvas.copy(alpha = 0.86f),
                1f to canvas,
                endY = solidAt.toPx(),
            ),
            alpha = ground,
        )
    }
}

private class SearchResults(var query: String?)

private class PicturePixels(val tile: Int, val wide: Int)

internal val GAP = 12.dp

internal fun pictureColumns(width: Dp): Int {
    // Two beside each other in less leaves no room for their names.
    if (width < 300.dp) return 1
    val least = if (width >= 800.dp) 220.dp else 176.dp
    return ((width + GAP) / (least + GAP)).toInt().coerceAtLeast(2)
}

private fun LazyGridScope.wide(
    key: String,
    content: @Composable LazyGridItemScope.() -> Unit,
) {
    item(key = key, span = { GridItemSpan(maxLineSpan) }, contentType = key.substringBefore(':')) {
        content()
    }
}

// The strip of folders runs to both edges of the screen, past the margin the grid keeps.
private fun Modifier.bleeds(margin: Dp): Modifier = layout { measurable, constraints ->
    val extra = margin.roundToPx()
    val placeable =
        measurable.measure(
            constraints.copy(
                minWidth = constraints.maxWidth + extra * 2,
                maxWidth = constraints.maxWidth + extra * 2,
            )
        )
    layout(constraints.maxWidth, placeable.height) { placeable.place(-extra, 0) }
}

@Composable
private fun LoadsAhead(library: LibraryModel, grid: LazyGridState, enabled: Boolean) {
    val on by rememberUpdatedState(enabled)
    LaunchedEffect(library, grid) {
        snapshotFlow {
            val last =
                grid.layoutInfo.visibleItemsInfo.lastOrNull {
                    (it.key as? String)?.startsWith("cap:") == true
                }
            Triple(last?.key, library.refreshing || library.isLoadingMore, library.caps.size)
        }
            .collect { (key, busy, _) ->
                if (!on || busy || library.refreshError != null) return@collect
                val id = (key as? String)?.removePrefix("cap:")
                library.caps.firstOrNull { it.id == id }?.let(library::loadMoreIfNeeded)
            }
    }
}

@Composable
private fun PeriodHeader(group: LibraryGroup, morph: LibraryMorph) {
    val name =
        group.name
            ?: stringResource(
                when (group.period) {
                    LibraryPeriod.Recent -> R.string.library_recent
                    LibraryPeriod.Yesterday -> R.string.library_yesterday
                    LibraryPeriod.ThisWeek -> R.string.library_this_week
                    else -> R.string.library_today
                }
            )
    Text(
        name,
        Modifier.fillMaxWidth()
            .fadesWith(morph)
            .background(CapTheme.colors.canvas)
            .padding(top = 10.dp, bottom = 8.dp)
            .semantics { heading() },
        color = CapTheme.colors.onCanvasSecondary,
        style = CapType.secondary.copy(fontWeight = CapType.control.fontWeight),
    )
}

@Composable
private fun libraryDetail(
    session: SessionModel,
    library: LibraryModel,
    folder: LibraryFolder?,
): String? {
    if (library.sorting != null) return stringResource(R.string.library_sorting)
    if (library.isEmpty) return null
    val count = pluralStringResource(R.plurals.folder_cap_count, library.total, library.total)
    val organizations = session.bootstrap?.organizations.orEmpty()
    val organization = organizations.firstOrNull { it.id == session.organizationId }?.name
    return if (folder == null && organizations.size > 1 && organization != null) {
        "$organization · $count"
    } else {
        count
    }
}

// What a search does not reach is said before it fails.
@Composable
private fun searchCovers(
    session: SessionModel,
    library: LibraryModel,
    folder: LibraryFolder?,
): String? {
    if (library.refreshError != null) return stringResource(R.string.library_search_covers_offline)
    if (folder != null) return stringResource(R.string.library_search_covers_folder)
    val folders = library.folders.size
    return listOfNotNull(
            if (folders == 0) null
            else pluralStringResource(R.plurals.library_search_covers, folders, folders),
            if (library.key.scope != LibraryScope.Personal || session.spaces.isEmpty()) null
            else stringResource(R.string.library_search_covers_spaces),
        )
        .joinToString(" ")
        .ifEmpty { null }
}

@Composable
private fun RefreshNotice(library: LibraryModel, onRetry: (() -> Unit)?) {
    Row(
        Modifier.fillMaxWidth().padding(bottom = 4.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            if (library.showingOfflineCache) stringResource(R.string.library_offline)
            else library.refreshError?.description.orEmpty(),
            Modifier.weight(1f),
            color = CapTheme.colors.onCanvasSecondary,
            style = CapType.secondary,
        )
        if (onRetry == null) {
            CapSpinner()
        } else {
            LibraryTextButton(stringResource(R.string.home_try_again), onRetry)
        }
    }
}

@Composable
private fun MoreFooter(library: LibraryModel) {
    Box(Modifier.fillMaxWidth().height(72.dp), Alignment.Center) {
        if (library.loadMoreError != null) {
            LibraryTextButton(
                stringResource(R.string.home_load_more_failed),
                { library.retryLoadMore() },
            )
        } else if (library.isLoadingMore) {
            CapSpinner()
        }
    }
}
