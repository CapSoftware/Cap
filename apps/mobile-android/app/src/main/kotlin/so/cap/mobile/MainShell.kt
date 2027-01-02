package so.cap.mobile

import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import androidx.lifecycle.compose.LifecycleStartEffect
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.withResumed
import androidx.navigation3.runtime.NavKey
import androidx.navigation3.runtime.entryProvider
import androidx.navigation3.runtime.rememberNavBackStack
import androidx.navigation3.ui.LocalNavAnimatedContentScope
import androidx.navigation3.ui.NavDisplay
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import okhttp3.OkHttpClient
import so.cap.kit.CapEditState
import so.cap.kit.CapId
import so.cap.kit.DeepLink
import so.cap.kit.ShareTarget
import so.cap.mobile.app.AppVersion
import so.cap.mobile.app.CapturePreferences
import so.cap.mobile.app.FirstRunPreferences
import so.cap.mobile.app.LibraryScope
import so.cap.mobile.app.OnThisPhone
import so.cap.mobile.app.PhoneItem
import so.cap.mobile.app.PhoneStorage
import so.cap.mobile.app.RecentStatus
import so.cap.mobile.app.RecorderSurfaceCenter
import so.cap.mobile.app.RecordingCoordinator
import so.cap.mobile.app.ScreenshotProjects
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.SettingsPreferences
import so.cap.mobile.app.SpeechModels
import so.cap.mobile.app.StudioProjects
import so.cap.mobile.app.Toast
import so.cap.mobile.app.UploadCenter
import so.cap.mobile.app.UploadSource
import so.cap.mobile.designsystem.CapColorTokens
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapNavMotion
import so.cap.mobile.designsystem.CapPageEdge
import so.cap.mobile.designsystem.CapScreen
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.ToastHost
import so.cap.mobile.features.analytics.AnalyticsScope
import so.cap.mobile.features.analytics.AnalyticsScreen
import so.cap.mobile.features.cap.CapDetailModel
import so.cap.mobile.features.cap.CapDetailModels
import so.cap.mobile.features.cap.CapDetailScreen
import so.cap.mobile.features.cap.ViewerGeometry
import so.cap.mobile.features.edit.EditorMotion
import so.cap.mobile.features.edit.EditorOutcome
import so.cap.mobile.features.edit.EditorPicture
import so.cap.mobile.features.edit.EditorPoster
import so.cap.mobile.features.edit.EditorScreen
import so.cap.mobile.features.home.AddAction
import so.cap.mobile.features.home.FolderScreen
import so.cap.mobile.features.home.HomeScreen
import so.cap.mobile.features.home.LibraryDisplay
import so.cap.mobile.features.home.LibraryPhone
import so.cap.mobile.features.home.LoomImportSheet
import so.cap.mobile.features.home.OnThisPhoneScreen
import so.cap.mobile.features.home.OpenLinkSheet
import so.cap.mobile.features.home.closeLibrary
import so.cap.mobile.features.home.isLargeWindow
import so.cap.mobile.features.home.openCap
import so.cap.mobile.features.home.openFromLibrary
import so.cap.mobile.features.permissions.RuntimeAppPermission
import so.cap.mobile.features.permissions.RuntimePermissionPrimeSheet
import so.cap.mobile.features.permissions.granted
import so.cap.mobile.features.permissions.rememberRuntimePermissionRequester
import so.cap.mobile.features.record.AfterScreen
import so.cap.mobile.features.record.RecordAgain
import so.cap.mobile.features.record.RecordFolder
import so.cap.mobile.features.record.RecordScreen
import so.cap.mobile.features.record.RecorderLaunchRequests
import so.cap.mobile.features.screenshot.ScreenshotAhead
import so.cap.mobile.features.screenshot.ScreenshotRoute
import so.cap.mobile.features.settings.SettingsDestination
import so.cap.mobile.features.settings.SettingsDetail
import so.cap.mobile.features.settings.SettingsHome
import so.cap.mobile.features.settings.SettingsLinks
import so.cap.mobile.features.settings.SettingsSources
import so.cap.mobile.features.studio.OpeningPicture
import so.cap.mobile.features.studio.StudioRoute
import so.cap.mobile.services.LiveRecordings
import so.cap.mobile.services.ScreenRecordingService
import so.cap.mobile.services.ScreenshotService
import so.cap.mobile.services.ScreenshotState
import so.cap.mobile.services.StudioAssembly
import so.cap.mobile.services.StudioRecordingService
import so.cap.mobile.services.StudioRecordingState
import so.cap.mobile.services.message

@Serializable
sealed interface Route : NavKey {
    @Serializable data object Main : Route

    @Serializable
    data class Record(val folderId: String? = null, val folderName: String? = null) : Route

    @Serializable data object Caps : Route

    @Serializable data object Phone : Route

    @Serializable
    data class Cap(val id: String, val startTime: Double? = null, val commentId: String? = null) :
        Route

    @Serializable data class Studio(val id: String) : Route

    @Serializable data class Screenshot(val id: String) : Route

    @Serializable data class Folder(val id: String, val name: String, val spaceId: String?) : Route

    @Serializable
    data class Edit(
        val id: String,
        val title: String,
        val duration: Double,
        val hasEdits: Boolean,
    ) : Route

    @Serializable data class CapAnalytics(val id: String, val title: String) : Route

    @Serializable data object Settings : Route

    @Serializable data class SettingsPage(val destination: SettingsDestination) : Route
}

@Composable
fun MainShell(
    session: SessionModel,
    capModels: CapDetailModels,
    uploads: UploadCenter,
    recordings: RecordingCoordinator,
    shareLink: ShareTarget?,
    onShareLinkOpened: () -> Unit,
    recorderLaunch: DeepLink.OpenRecorder?,
    onRecorderLaunchOpened: () -> Unit,
    capture: CapturePreferences,
    surfaces: RecorderSurfaceCenter,
    version: AppVersion,
    settings: SettingsPreferences,
    firstRun: FirstRunPreferences,
    signingOut: Boolean,
    onSignOut: () -> Unit,
    studioProjects: StudioProjects,
    screenshotProjects: ScreenshotProjects,
    screenshotAhead: ScreenshotAhead,
    mediaClient: OkHttpClient,
    speechModels: SpeechModels,
    storage: PhoneStorage,
) {
    val recorderLaunches = remember { RecorderLaunchRequests() }
    val captured = remember {
        (ScreenshotService.current.value as? ScreenshotState.Captured)?.let {
            Route.Screenshot(it.id)
        }
    }
    val pages = rememberNavBackStack(*listOfNotNull(Route.Main, captured).toTypedArray())
    val firstFrame = LocalFirstFrame.current
    // When Android ends Cap in the background it gives back the pages that were open, without the
    // one asked for now, and the page on top is laid out only to be thrown away.
    val backStack =
        remember(pages) {
            pages.apply { if (firstFrame.held && captured != null) openEditor(captured) }
        }
    val top = backStack.lastOrNull()
    val editing = top.isEditor()
    val context = LocalContext.current
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    val studioRecording by StudioRecordingService.current.collectAsState()
    LaunchedEffect(studioRecording) {
        val saved =
            StudioRecordingService.current.onceOpened(lifecycle) as? StudioRecordingState.Saved
                ?: return@LaunchedEffect
        StudioRecordingService.opened(context, saved.projectId)
        backStack.openEditor(Route.Studio(saved.projectId))
        saved.ending?.let {
            LiveRecordings.seen()
            session.toasts.show(it, CapIcons.Record, Toast.Style.Info)
        }
    }
    val screenshot by ScreenshotService.current.collectAsState()
    LaunchedEffect(screenshot) {
        val captured =
            ScreenshotService.current.onceOpened(lifecycle) as? ScreenshotState.Captured
                ?: return@LaunchedEffect
        if (!firstFrame.held) screenshotAhead.ready(captured.id)
        ScreenshotService.opened(captured.id)
        backStack.openEditor(Route.Screenshot(captured.id))
    }
    val scope = rememberCoroutineScope()
    val resources = LocalResources.current
    val phone =
        remember(studioProjects, screenshotProjects, session) {
            OnThisPhone(studioProjects, screenshotProjects, session.scope)
        }
    fun openScreenshot(id: String) {
        val from = backStack.lastOrNull()
        scope.launch {
            screenshotAhead.start(id)
            screenshotAhead.ready(id)
            if (backStack.lastOrNull() == from) backStack.openEditor(Route.Screenshot(id))
        }
    }
    LifecycleStartEffect(studioProjects) {
        scope.launch {
            withContext(Dispatchers.IO) {
                    StudioAssembly.finishUnfinished(studioProjects)?.also {
                        OpeningPicture.keep(studioProjects, it)
                    }
                }
                ?.let {
                    val recording = it.recording
                    val ending = recording.cut?.message(resources, recording.duration)
                    StudioRecordingService.finished(it.id, ending)
                }
            phone.refresh()
        }
        onStopOrDispose {}
    }

    val openKept: (PhoneItem) -> Unit = {
        if (it.screenshot != null) openScreenshot(it.id)
        else backStack.openEditor(Route.Studio(it.id))
    }

    LifecycleEventEffect(Lifecycle.Event.ON_STOP) {
        session.deletions.finish()
        phone.finish()
    }

    LaunchedEffect(uploads, session) { uploads.attach(session) }

    LaunchedEffect(recordings, session) { recordings.session = session }

    // A page that has been popped is still on screen until its exit ends, so it keeps its model.
    val shown = remember { mutableStateListOf<Route>() }
    LaunchedEffect(capModels, backStack) {
        snapshotFlow { (backStack + shown).filterIsInstance<Route.Cap>() }.collect(capModels::keep)
    }
    LaunchedEffect(capModels, backStack) {
        snapshotFlow { (backStack + shown).filterIsInstance<Route.Edit>().map { it.id } }
            .collect(capModels::keepEditors)
    }

    val afterItem = recordings.afterItem()
    val recorderInFront = top == Route.Main || top is Route.Record
    val inLibrary = backStack.canSplitLibrary()
    val twoPane = isLargeWindow() && inLibrary
    var libraryOrganization by rememberSaveable { mutableStateOf(session.organizationId) }
    LaunchedEffect(session.organizationId, inLibrary) {
        libraryOrganization =
            backStack.syncLibraryOrganization(libraryOrganization, session.organizationId)
    }
    var linkSheetOpen by rememberSaveable { mutableStateOf(false) }
    var loomSheetOpen by rememberSaveable { mutableStateOf(false) }
    val waitingForInput = loomSheetOpen || session.folderDraft != null
    val surface by surfaces.state.collectAsState()
    val screenRecording by ScreenRecordingService.current.collectAsState()
    var recorderDark by remember { mutableStateOf(false) }
    val captureBlocksShare by
        remember(surfaces) {
            derivedStateOf { surface.blocksShare(screenRecording, studioRecording) }
        }
    val darkBars = CapTheme.isDark || editing || (recorderDark && recorderInFront)
    val capInFront = top is Route.Cap && !twoPane && afterItem == null
    SystemBarIcons(
        darkStatusBar = darkBars || capInFront,
        darkNavigationBar = darkBars || (capInFront && navigationBarIsAtTheSide()),
    )
    val deferShare = waitingForInput || afterItem != null || captureBlocksShare
    LaunchedEffect(shareLink, deferShare) {
        val link = shareLink ?: return@LaunchedEffect
        linkSheetOpen = false
        if (deferShare) return@LaunchedEffect
        backStack.openShareLink(link)
        onShareLinkOpened()
    }

    LaunchedEffect(recorderLaunch) {
        val launch = recorderLaunch ?: return@LaunchedEffect
        onRecorderLaunchOpened()
        if (linkSheetOpen || waitingForInput || afterItem != null) {
            session.toasts.show(
                "Close this screen before recording.",
                CapIcons.Warning,
                Toast.Style.Info,
            )
        } else {
            backStack.openRecorder()
            recorderLaunches.offer(launch)
        }
    }

    val notificationPermissions = rememberRuntimePermissionRequester(firstRun)
    val askForNotifications = {
        if (!RuntimeAppPermission.Notifications.granted(context)) {
            notificationPermissions.askOnce(RuntimeAppPermission.Notifications) {}
        }
    }
    val dismissAfter = {
        recordings.dismissAfter()
        if (afterItem != null && afterItem.status !is RecentStatus.Failed) {
            askForNotifications()
        }
    }
    val leaveHome = {
        if (recordings.recent.any { it.status !is RecentStatus.Failed }) askForNotifications()
    }
    val splits by rememberUpdatedState(twoPane)
    LaunchedEffect(session) {
        for (id in session.editSaves.again) {
            val open = backStack.lastOrNull { it is Route.Cap && it.id == id.rawValue }
            val page = open as Route.Cap? ?: Route.Cap(id.rawValue)
            if (open == null) backStack.openCap(page, splits)
            val model = capModels.model(page, session)
            model.openEditor { state ->
                capModels.beforeEditing(page) { backStack.openEdit(page.editing(model, state)) }
            }
        }
    }
    if (loomSheetOpen) {
        LoomImportSheet(
            uploads = uploads,
            onImported = { id ->
                loomSheetOpen = false
                askForNotifications()
                backStack.openCap(Route.Cap(id.rawValue), twoPane)
            },
            onCancel = { loomSheetOpen = false },
        )
    }
    var uploadFolderId by rememberSaveable { mutableStateOf<String?>(null) }
    val photos =
        rememberLauncherForActivityResult(ActivityResultContracts.PickVisualMedia()) { uri ->
            uri?.let {
                uploads.enqueue(it, UploadSource.Photos, uploadFolderId)
                askForNotifications()
            }
        }
    val files =
        rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
            uri?.let {
                uploads.enqueue(it, UploadSource.Files, uploadFolderId)
                askForNotifications()
            }
        }
    val addIn: (Route.Folder?) -> (AddAction) -> Unit = { folder ->
        { action ->
            when (action) {
                AddAction.Record -> {
                    backStack.openRecorder(folder)
                }
                AddAction.OpenLink -> linkSheetOpen = true
                AddAction.UploadPhotos -> {
                    uploadFolderId = folder?.id
                    photos.launch(
                        PickVisualMediaRequest(
                            ActivityResultContracts.PickVisualMedia.ImageAndVideo
                        )
                    )
                }
                AddAction.UploadFiles -> {
                    uploadFolderId = folder?.id
                    files.launch(arrayOf("video/*", "image/*"))
                }
                AddAction.ImportLoom -> loomSheetOpen = true
                AddAction.NewFolder -> Unit
            }
        }
    }
    val add = addIn(null)
    if (linkSheetOpen && shareLink == null) {
        OpenLinkSheet(
            onOpen = { target ->
                if (linkSheetOpen) {
                    linkSheetOpen = false
                    backStack.openShareLink(target)
                }
            },
            onCancel = { linkSheetOpen = false },
        )
    }

    val settingsSources =
        remember(session, settings, capture, firstRun, speechModels, storage, version) {
            SettingsSources(session, settings, capture, firstRun, speechModels, storage, version)
        }
    val signOut by rememberUpdatedState(onSignOut)
    val settingsLinks =
        remember(backStack) {
            SettingsLinks(
                openCap = { backStack.add(Route.Cap(it)) },
                openProject = { backStack.openEditor(Route.Studio(it)) },
                openScreenshot = ::openScreenshot,
                signOut = { signOut() },
            )
        }

    Box(Modifier.fillMaxSize()) {
        LibraryDisplay(
            backStack = backStack,
            twoPane = twoPane,
            modifier = Modifier.fillMaxSize(),
            onBack = { if (backStack.size > 1) backStack.removeAt(backStack.lastIndex) },
            entryProvider =
                entryProvider {
                    val recorder: @Composable (Route) -> Unit = { route ->
                        val current = backStack.lastOrNull() == route
                        CapPageEdge(
                            if (recorderDark) CapColorTokens.Midnight else CapTheme.colors.canvas
                        )
                        RecordScreen(
                            session = session,
                            coordinator = recordings,
                            folder =
                                (route as? Route.Record)?.let { record ->
                                    record.folderId?.let { RecordFolder(it, record.folderName) }
                                },
                            onClearFolder = {
                                val at = backStack.lastIndexOf(route)
                                if (at >= 0) backStack[at] = Route.Record()
                            },
                            settings = settings,
                            firstRun = firstRun,
                            launches = recorderLaunches.takeIf { current },
                            capture = capture,
                            studioProjects = studioProjects,
                            screenshotProjects = screenshotProjects,
                            surfaces = surfaces,
                            current = current,
                            onDark = { recorderDark = it },
                            onOpenSettings = {
                                if (backStack.lastOrNull() == route) {
                                    backStack.add(Route.Settings)
                                }
                            },
                            onOpenLibrary = {
                                if (backStack.lastOrNull() == route) {
                                    leaveHome()
                                    backStack.openLibrary()
                                }
                            },
                            onOpenStudio = { id -> backStack.openEditor(Route.Studio(id)) },
                            onOpenScreenshot = ::openScreenshot,
                            onOpenCap = { id -> backStack.add(Route.Cap(id)) },
                            failedRecordings = recordings.failedRecordings,
                            onOpenFailedRecording = recordings::openAfter,
                            onCloseResult = dismissAfter,
                        )
                    }
                    // One Home, wherever it was opened from: with one key and one content, the two
                    // share what it remembers.
                    entry<Route.Main>(clazzContentKey = { HOME }, content = recorder)
                    entry<Route.Record>(clazzContentKey = { HOME }, content = recorder)
                    entry<Route.Caps> {
                        HomeScreen(
                            session = session,
                            uploads = uploads,
                            media = mediaClient,
                            onOpenFolder = { folder, scope ->
                                backStack.openFromLibrary(
                                    Route.Caps,
                                    Route.Folder(folder.id, folder.name, scope.spaceId),
                                    twoPane,
                                )
                            },
                            onOpenCap = { id ->
                                if (backStack.lastOrNull() == Route.Caps) {
                                    backStack.add(Route.Cap(id.rawValue))
                                }
                            },
                            onAdd = add,
                            onOpenUnsent = recordings::openAfter,
                            phone =
                                LibraryPhone(
                                    here = phone,
                                    onOpenAll = {
                                        backStack.openFromLibrary(
                                            Route.Caps,
                                            Route.Phone,
                                            twoPane,
                                        )
                                    },
                                    onOpen = openKept,
                                ),
                            onClose = { backStack.closeLibrary() },
                        )
                    }
                    entry<Route.Phone> {
                        OnThisPhoneScreen(
                            phone = phone,
                            toasts = session.toasts,
                            onBack = { backStack.remove(Route.Phone) },
                            onOpen = openKept,
                        )
                    }
                    entry<Route.Folder> { route ->
                        FolderScreen(
                            session = session,
                            uploads = uploads,
                            media = mediaClient,
                            folderId = route.id,
                            name = route.name,
                            scope =
                                route.spaceId?.let(LibraryScope::Space) ?: LibraryScope.Personal,
                            onBack = { backStack.remove(route) },
                            onOpenCap = { id ->
                                if (backStack.lastOrNull() == route) {
                                    backStack.add(Route.Cap(id.rawValue))
                                }
                            },
                            onAdd = addIn(route),
                            onOpenUnsent = recordings::openAfter,
                        )
                    }
                    entry<Route.Cap>(metadata = CapNavMotion.open) { route ->
                        CapEdge()
                        WhileShown(route, shown)
                        val model = capModels.model(route, session)
                        CapDetailScreen(
                            model = model,
                            player = capModels.player(route),
                            session = session,
                            onBack = { backStack.popCurrent(route) },
                            onEdit = { state ->
                                capModels.beforeEditing(route) {
                                    if (backStack.lastOrNull() == route) {
                                        backStack.openEdit(route.editing(model, state))
                                    }
                                }
                            },
                            onAnalytics = { cap ->
                                backStack.add(Route.CapAnalytics(cap.id, cap.title))
                            },
                        )
                    }
                    entry<Route.Studio>(
                        metadata = {
                            when {
                                firstFrame.held -> AT_ONCE
                                StudioRecordingService.ahead.value?.project?.id == it.id ->
                                    CapNavMotion.grow
                                else -> CapNavMotion.rise
                            }
                        }
                    ) { route ->
                        CapPageEdge(CapTheme.colors.viewer)
                        StudioRoute(
                            projectId = route.id,
                            projects = studioProjects,
                            client = mediaClient,
                            uploads = uploads,
                            toasts = session.toasts,
                            speechModels = speechModels,
                            onClose = { backStack.remove(route) },
                        )
                    }
                    entry<Route.Screenshot>(
                        metadata = { if (firstFrame.held) AT_ONCE else CapNavMotion.rise }
                    ) { route ->
                        CapPageEdge(CapTheme.colors.viewer)
                        ScreenshotRoute(
                            id = route.id,
                            projects = screenshotProjects,
                            ahead = screenshotAhead,
                            uploads = uploads,
                            toasts = session.toasts,
                            onClose = { backStack.remove(route) },
                        )
                    }
                    entry<Route.Edit>(metadata = EditorMotion.page) { route ->
                        CapPageEdge(CapTheme.colors.viewer)
                        WhileShown(route, shown)
                        val id = checkNotNull(CapId.parse(route.id))
                        val state =
                            CapEditState(
                                CapEditState.Status.AVAILABLE,
                                route.duration,
                                route.hasEdits,
                            )
                        EditorScreen(
                            model = capModels.editor(id, route.title, state),
                            preview = capModels.editorPreview(id),
                            poster = {
                                val left = capModels.leftOn(id)
                                if (left != null) EditorPicture(left)
                                else capModels.editorCap(id)?.let { EditorPoster(it) }
                            },
                            page = LocalNavAnimatedContentScope.current,
                            pictureKey = "cap-thumb-${route.id}".takeUnless { twoPane },
                            onFinished = { outcome ->
                                backStack.remove(route)
                                val cap =
                                    backStack.filterIsInstance<Route.Cap>().lastOrNull {
                                        it.id == route.id
                                    }
                                if (outcome != EditorOutcome.Cancelled && cap != null) {
                                    capModels.edited(cap, outcome)
                                }
                            },
                        )
                    }
                    entry<Route.CapAnalytics> { route ->
                        val stack = backStack
                        val model =
                            remember(route) {
                                CapId.parse(route.id)?.let {
                                    session.analytics(AnalyticsScope.Cap(it, route.title))
                                }
                            }
                        if (model == null) {
                            BackPlaceholder(
                                title = stringResource(R.string.cap_action_analytics),
                                body = route.title,
                                onBack = { stack.removeLastOrNull() },
                            )
                        } else {
                            AnalyticsScreen(
                                model = model,
                                session = session,
                                onBack = { stack.removeLastOrNull() },
                                onOpenCap = {},
                            )
                        }
                    }
                    entry<Route.Settings> {
                        SettingsHome(
                            sources = settingsSources,
                            links = settingsLinks,
                            signingOut = signingOut,
                            onOpen = { destination ->
                                if (backStack.lastOrNull() == Route.Settings) {
                                    backStack.add(Route.SettingsPage(destination))
                                }
                            },
                            onClose = { backStack.popCurrent(Route.Settings) },
                        )
                    }
                    entry<Route.SettingsPage> { route ->
                        SettingsDetail(
                            destination = route.destination,
                            sources = settingsSources,
                            links = settingsLinks,
                            onOpen = { destination ->
                                if (backStack.lastOrNull() == route) {
                                    backStack.add(Route.SettingsPage(destination))
                                }
                            },
                            onBack = { backStack.popCurrent(route) },
                        )
                    }
                },
        )
        AnimatedVisibility(
            visible = afterItem != null && !editing && !recorderInFront,
            enter = slideInVertically(CapMotion.smooth(IntOffset(1, 1))) { it },
            exit = slideOutVertically(CapMotion.smooth(IntOffset(1, 1))) { it },
        ) {
            AfterScreen(
                coordinator = recordings,
                onClose = dismissAfter,
                onOpenCap = { id ->
                    dismissAfter()
                    backStack.add(Route.Cap(id))
                },
                onRecordAnother = {
                    dismissAfter()
                    backStack.openRecorder()
                    recorderLaunches.offer(RecordAgain)
                },
                onDiscardFailedRecording = recordings::discardFailed,
            )
        }
        ToastHost(session.toasts)
        RuntimePermissionPrimeSheet(notificationPermissions)
    }
}

// Android hands over the link or notice that brought Cap back after onStart and before onResume,
// and what it asks for comes before a capture that opens by itself.
// Android's own opening is still running, and a page that moved inside it would arrive twice.
private val AT_ONCE =
    CapNavMotion.rise +
        NavDisplay.transitionSpec { EnterTransition.None togetherWith ExitTransition.None }

private suspend fun <T> StateFlow<T>.onceOpened(lifecycle: Lifecycle): T {
    lifecycle.withResumed {}
    return value
}

// The conversation sits beside the video on a wide page, and under it on any other.
@Composable
private fun CapEdge() {
    val video = CapTheme.colors.viewer
    val conversation = CapTheme.colors.canvas
    val density = LocalDensity.current.density
    val end =
        remember(video, conversation, density) {
            { page: IntSize ->
                val width = page.width.toFloat()
                val beside = ViewerGeometry.besideWidth(width, page.height.toFloat(), density)
                if (beside > 0f) conversation else video
            }
        }
    CapPageEdge(video, end)
}

@Composable
private fun navigationBarIsAtTheSide(): Boolean {
    val bars = WindowInsets.navigationBars
    val density = LocalDensity.current
    val direction = LocalLayoutDirection.current
    return bars.getLeft(density, direction) + bars.getRight(density, direction) > 0
}

private const val HOME = "home"

internal fun ShareTarget.toCapRoute() = Route.Cap(id.rawValue, startTime, commentId)

private fun MutableList<NavKey>.popCurrent(route: Route) {
    if (size > 1 && lastOrNull() == route) removeAt(lastIndex)
}

@Composable
private fun WhileShown(route: Route, shown: MutableList<Route>) {
    DisposableEffect(route) {
        shown += route
        onDispose { shown -= route }
    }
}

private fun NavKey?.isEditor() =
    this is Route.Edit || this is Route.Studio || this is Route.Screenshot

internal fun List<NavKey>.canSplitLibrary() =
    Route.Caps in this && none { it is Route.Record || it.isEditor() }

internal fun MutableList<NavKey>.syncLibraryOrganization(
    previous: String?,
    current: String?,
): String? {
    if (current == null || (Route.Caps in this && !canSplitLibrary())) return previous
    if (previous != null && previous != current && Route.Caps in this) openLibrary()
    return current
}

internal fun MutableList<NavKey>.openShareLink(target: ShareTarget) {
    val route = target.toCapRoute()
    if (lastOrNull() is Route.Cap) this[lastIndex] = route
    else openCap(route, twoPane = canSplitLibrary())
}

// An edit stays where it is under whatever opens after it, so Back always leads to it. Only its
// own Close takes it out.
private fun List<NavKey>.lastEditor() = indexOfLast { it.isEditor() }

internal fun MutableList<NavKey>.openEditor(route: Route) {
    if (lastOrNull() == route) return
    remove(route)
    add(route)
}

private fun Route.Cap.editing(model: CapDetailModel, state: CapEditState) =
    Route.Edit(id, model.knownCap?.title.orEmpty(), state.duration, state.hasEdits)

internal fun MutableList<NavKey>.openEdit(route: Route.Edit) {
    val open = indexOfLast { it is Route.Edit && it.id == route.id }
    if (open >= 0) subList(open + 1, size).clear() else add(route)
}

internal fun MutableList<NavKey>.openRecorder(folder: Route.Folder? = null) {
    val recorder = indexOfLast { it is Route.Record }
    val editor = lastEditor()
    when {
        recorder > editor -> subList(recorder + 1, size).clear()
        editor >= 0 || Route.Caps in this -> add(Route.Record(folder?.id, folder?.name))
        else -> subList(1, size).clear()
    }
}

internal fun MutableList<NavKey>.openLibrary() {
    val library = lastIndexOf(Route.Caps)
    if (library > lastEditor()) subList(library + 1, size).clear() else add(Route.Caps)
}

@Composable
private fun BackPlaceholder(title: String, body: String?, onBack: () -> Unit) {
    CapScreen(title = title, onBack = onBack) { padding ->
        if (body != null) {
            Text(
                text = body,
                modifier = Modifier.padding(padding).padding(horizontal = CapTheme.compactMargin),
                style = CapType.bodyText,
            )
        }
    }
}
