package so.cap.mobile

import android.app.NotificationManager
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.windowInsetsPadding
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
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.IntOffset
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleStartEffect
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.withResumed
import androidx.navigation3.runtime.NavKey
import androidx.navigation3.runtime.entryProvider
import androidx.navigation3.runtime.rememberNavBackStack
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
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapNavMotion
import so.cap.mobile.designsystem.CapScreen
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.ToastHost
import so.cap.mobile.features.analytics.AnalyticsScope
import so.cap.mobile.features.analytics.AnalyticsScreen
import so.cap.mobile.features.cap.CapDetailModels
import so.cap.mobile.features.cap.CapDetailScreen
import so.cap.mobile.features.edit.EditorOutcome
import so.cap.mobile.features.edit.EditorScreen
import so.cap.mobile.features.home.AddAction
import so.cap.mobile.features.home.FolderScreen
import so.cap.mobile.features.home.HomeScreen
import so.cap.mobile.features.home.LibraryDisplay
import so.cap.mobile.features.home.LoomImportSheet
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
import so.cap.mobile.features.record.RecordScreen
import so.cap.mobile.features.record.RecorderLaunchRequests
import so.cap.mobile.features.screenshot.ScreenshotRoute
import so.cap.mobile.features.settings.CaptionSettingsScreen
import so.cap.mobile.features.settings.CaptionSettingsSummary
import so.cap.mobile.features.settings.DeleteAccountScreen
import so.cap.mobile.features.settings.NotificationSettingsScreen
import so.cap.mobile.features.settings.OrganizationScreen
import so.cap.mobile.features.settings.OrganizationSettingsScreen
import so.cap.mobile.features.settings.ProfileScreen
import so.cap.mobile.features.settings.RecordingDefaultsScreen
import so.cap.mobile.features.settings.SettingsDestination
import so.cap.mobile.features.settings.SettingsScreen
import so.cap.mobile.features.studio.StudioRoute
import so.cap.mobile.services.ScreenRecordingService
import so.cap.mobile.services.ScreenshotService
import so.cap.mobile.services.ScreenshotState
import so.cap.mobile.services.StudioAssembly
import so.cap.mobile.services.StudioRecordingService
import so.cap.mobile.services.StudioRecordingState
import so.cap.mobile.services.offerTile

@Serializable
sealed interface Route : NavKey {
    @Serializable data object Main : Route

    @Serializable data class Record(val folderId: String?) : Route

    @Serializable data object Caps : Route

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
    mediaClient: OkHttpClient,
    speechModels: SpeechModels,
) {
    val recorderLaunches = remember { RecorderLaunchRequests() }
    val backStack = rememberNavBackStack(Route.Main)
    val top = backStack.lastOrNull()
    val editing = top.isEditor()
    val notices = LocalContext.current.getSystemService(NotificationManager::class.java)
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    val studioRecording by StudioRecordingService.current.collectAsState()
    LaunchedEffect(studioRecording, editing) {
        val saved =
            StudioRecordingService.current.onceOpened(lifecycle) as? StudioRecordingState.Saved
                ?: return@LaunchedEffect
        val destination = Route.Studio(saved.projectId)
        if (backStack.lastOrNull().isEditor() && backStack.lastOrNull() != destination) {
            return@LaunchedEffect
        }
        StudioRecordingService.opened(saved.projectId)
        notices.cancel(StudioRecordingService.SAVED_NOTIFICATION_ID)
        if (backStack.lastOrNull() != destination) backStack.add(destination)
    }
    val screenshot by ScreenshotService.current.collectAsState()
    LaunchedEffect(screenshot, editing) {
        val captured =
            ScreenshotService.current.onceOpened(lifecycle) as? ScreenshotState.Captured
                ?: return@LaunchedEffect
        val destination = Route.Screenshot(captured.id)
        if (backStack.lastOrNull().isEditor() && backStack.lastOrNull() != destination) {
            return@LaunchedEffect
        }
        ScreenshotService.opened(captured.id)
        if (backStack.lastOrNull() != destination) backStack.add(destination)
    }
    val scope = rememberCoroutineScope()
    LifecycleStartEffect(studioProjects) {
        scope.launch {
            withContext(Dispatchers.IO) { StudioAssembly.finishUnfinished(studioProjects) }
                ?.let { StudioRecordingService.finished(it.id) }
        }
        onStopOrDispose {}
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
    val capturing by remember(surfaces) { derivedStateOf { surface.active != null } }
    val captureBlocksShare by
        remember(surfaces) {
            derivedStateOf { surface.blocksShare(screenRecording, studioRecording) }
        }
    val darkBars =
        CapTheme.isDark ||
            editing ||
            (afterItem == null && capturing && (top == Route.Main || top is Route.Record))
    SystemBarIcons(
        darkStatusBar = darkBars || (top is Route.Cap && !twoPane && afterItem == null),
        darkNavigationBar = darkBars,
    )
    val deferShare = editing || waitingForInput || afterItem != null || captureBlocksShare
    LaunchedEffect(shareLink, deferShare) {
        val link = shareLink ?: return@LaunchedEffect
        linkSheetOpen = false
        if (!deferShare && backStack.openShareLink(link)) onShareLinkOpened()
    }

    LaunchedEffect(recorderLaunch) {
        val launch = recorderLaunch ?: return@LaunchedEffect
        onRecorderLaunchOpened()
        if (linkSheetOpen || waitingForInput || afterItem != null || !backStack.openRecorder()) {
            session.toasts.show(
                "Close this screen before recording.",
                CapIcons.Warning,
                Toast.Style.Info,
            )
        } else {
            recorderLaunches.offer(launch)
        }
    }

    val context = LocalContext.current
    val notificationPermissions = rememberRuntimePermissionRequester(firstRun)
    val askForNotifications = {
        if (!RuntimeAppPermission.Notifications.granted(context)) {
            notificationPermissions.ask(RuntimeAppPermission.Notifications) {}
        }
    }
    val leaveHome = {
        if (recordings.recent.any { it.status !is RecentStatus.Failed }) askForNotifications()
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
    val addIn: (String?) -> (AddAction) -> Unit = { folderId ->
        { action ->
            when (action) {
                AddAction.Record -> {
                    backStack.openRecorder(folderId)
                }
                AddAction.OpenLink -> linkSheetOpen = true
                AddAction.UploadPhotos -> {
                    uploadFolderId = folderId
                    photos.launch(
                        PickVisualMediaRequest(
                            ActivityResultContracts.PickVisualMedia.ImageAndVideo
                        )
                    )
                }
                AddAction.UploadFiles -> {
                    uploadFolderId = folderId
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

    Box(Modifier.fillMaxSize()) {
        LibraryDisplay(
            backStack = backStack,
            twoPane = twoPane,
            modifier =
                Modifier.fillMaxSize()
                    .windowInsetsPadding(
                        WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal)
                    ),
            onBack = { if (backStack.size > 1) backStack.removeAt(backStack.lastIndex) },
            entryProvider =
                entryProvider {
                    val recorder: @Composable (Route) -> Unit = { route ->
                        val current = backStack.lastOrNull() == route
                        RecordScreen(
                            session = session,
                            coordinator = recordings,
                            folderId = (route as? Route.Record)?.folderId,
                            settings = settings,
                            firstRun = firstRun,
                            launches = recorderLaunches.takeIf { current },
                            capture = capture,
                            studioProjects = studioProjects,
                            screenshotProjects = screenshotProjects,
                            surfaces = surfaces,
                            current = current,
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
                            onOpenStudio = { id -> backStack.add(Route.Studio(id)) },
                            onOpenScreenshot = { id -> backStack.add(Route.Screenshot(id)) },
                            onOpenCap = { id -> backStack.add(Route.Cap(id)) },
                            failedRecordings = recordings.failedRecordings,
                            onOpenFailedRecording = recordings::openAfter,
                        )
                    }
                    entry<Route.Main> { recorder(it) }
                    entry<Route.Record> { recorder(it) }
                    entry<Route.Caps> {
                        HomeScreen(
                            session = session,
                            uploads = uploads,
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
                            onClose = { backStack.closeLibrary() },
                        )
                    }
                    entry<Route.Folder> { route ->
                        FolderScreen(
                            session = session,
                            uploads = uploads,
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
                            onAdd = addIn(route.id),
                        )
                    }
                    entry<Route.Cap> { route ->
                        WhileShown(route, shown)
                        val model = capModels.model(route, session)
                        CapDetailScreen(
                            model = model,
                            player = capModels.player(route),
                            session = session,
                            onBack = { backStack.popCurrent(route) },
                            onEdit = { state ->
                                if (backStack.lastOrNull() == route) {
                                    backStack.add(
                                        Route.Edit(
                                            route.id,
                                            model.detail?.cap?.title.orEmpty(),
                                            state.duration,
                                            state.hasEdits,
                                        )
                                    )
                                }
                            },
                            onAnalytics = { cap ->
                                backStack.add(Route.CapAnalytics(cap.id, cap.title))
                            },
                        )
                    }
                    entry<Route.Studio>(metadata = CapNavMotion.rise) { route ->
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
                    entry<Route.Screenshot>(metadata = CapNavMotion.rise) { route ->
                        ScreenshotRoute(
                            id = route.id,
                            projects = screenshotProjects,
                            uploads = uploads,
                            toasts = session.toasts,
                            onClose = { backStack.remove(route) },
                        )
                    }
                    entry<Route.Edit>(metadata = CapNavMotion.rise) { route ->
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
                            onFinished = { outcome ->
                                backStack.remove(route)
                                val cap =
                                    backStack.filterIsInstance<Route.Cap>().lastOrNull {
                                        it.id == route.id
                                    }
                                when (outcome) {
                                    EditorOutcome.Cancelled -> {}
                                    EditorOutcome.Saved -> {
                                        session.toasts.show(
                                            "Saving your edit. Your Cap updates in a moment.",
                                            CapIcons.Cut,
                                        )
                                        cap?.let(capModels::newVersion)
                                    }
                                    EditorOutcome.Restored -> {
                                        session.toasts.show(
                                            "Restoring the original. Your Cap updates in a moment.",
                                            CapIcons.History,
                                        )
                                        cap?.let(capModels::newVersion)
                                    }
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
                        SettingsScreen(
                            session = session,
                            settings = settings,
                            version = version,
                            signingOut = signingOut,
                            onSignOut = onSignOut,
                            onClose = { backStack.popCurrent(Route.Settings) },
                            onOpenFolders = {
                                session.beginFolder()
                                backStack.removeAll { it != Route.Main }
                                backStack.add(Route.Caps)
                            },
                            onImportLoom = {
                                loomSheetOpen = true
                                backStack.removeLastOrNull()
                            },
                            onOpen = { destination ->
                                if (backStack.lastOrNull() == Route.Settings) {
                                    backStack.add(Route.SettingsPage(destination))
                                }
                            },
                            extraSections = {
                                CaptionSettingsSummary(speechModels) {
                                    backStack.add(Route.SettingsPage(SettingsDestination.Captions))
                                }
                            },
                        )
                    }
                    entry<Route.SettingsPage> { route ->
                        val back = { backStack.popCurrent(route) }
                        when (route.destination) {
                            SettingsDestination.Profile -> ProfileScreen(session) { back() }
                            SettingsDestination.Organization ->
                                OrganizationScreen(
                                    session = session,
                                    onBack = back,
                                    onOpenSettings = {
                                        backStack.add(
                                            Route.SettingsPage(
                                                SettingsDestination.OrganizationSettings
                                            )
                                        )
                                    },
                                )
                            SettingsDestination.OrganizationSettings ->
                                OrganizationSettingsScreen(session) { back() }
                            SettingsDestination.RecordingDefaults ->
                                RecordingDefaultsScreen(settings) { back() }
                            SettingsDestination.Notifications ->
                                NotificationSettingsScreen(session.notificationSettings) {
                                    back()
                                }
                            SettingsDestination.Analytics ->
                                AnalyticsScreen(
                                    model = session.analytics,
                                    session = session,
                                    onBack = back,
                                    onOpenCap = { id -> backStack.add(Route.Cap(id)) },
                                )
                            SettingsDestination.DeleteAccount ->
                                DeleteAccountScreen(session, onSignOut) { back() }
                            SettingsDestination.Captions ->
                                CaptionSettingsScreen(speechModels) { back() }
                        }
                    }
                },
        )
        val dismissAfter = {
            recordings.dismissAfter()
            if (afterItem != null && afterItem.status !is RecentStatus.Failed) {
                if (RuntimeAppPermission.Notifications.granted(context))
                    offerTile(context, firstRun)
                askForNotifications()
            }
        }
        AnimatedVisibility(
            visible = afterItem != null && !editing,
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
                },
                onDiscardFailedRecording = recordings::discardFailed,
            )
        }
        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.TopCenter) {
            ToastHost(session.toasts)
        }
        RuntimePermissionPrimeSheet(notificationPermissions)
    }
}

// Android hands over the link or notice that brought Cap back after onStart and before onResume,
// and what it asks for comes before a capture that opens by itself.
private suspend fun <T> StateFlow<T>.onceOpened(lifecycle: Lifecycle): T {
    lifecycle.withResumed {}
    return value
}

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

internal fun MutableList<NavKey>.openShareLink(target: ShareTarget): Boolean {
    if (lastOrNull().isEditor()) return false
    val route = target.toCapRoute()
    if (lastOrNull() is Route.Cap) this[lastIndex] = route
    else openCap(route, twoPane = canSplitLibrary())
    return true
}

internal fun MutableList<NavKey>.openRecorder(folderId: String? = null): Boolean {
    if (lastOrNull().isEditor()) return false
    val recorder = indexOfLast { it is Route.Record }
    when {
        recorder >= 0 -> subList(recorder + 1, size).clear()
        Route.Caps in this -> add(Route.Record(folderId))
        else -> subList(1, size).clear()
    }
    return true
}

internal fun MutableList<NavKey>.openLibrary() {
    val library = indexOf(Route.Caps)
    if (library < 0) add(Route.Caps) else subList(library + 1, size).clear()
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
