package so.cap.mobile

import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.referentialEqualityPolicy
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.lifecycle.compose.LifecycleStartEffect
import androidx.navigation3.runtime.NavKey
import androidx.navigation3.runtime.entryProvider
import androidx.navigation3.runtime.rememberNavBackStack
import kotlinx.coroutines.Dispatchers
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
import so.cap.mobile.app.RecorderSurfaceCenter
import so.cap.mobile.app.RecordingCoordinator
import so.cap.mobile.app.ScreenshotProjects
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.SettingsPreferences
import so.cap.mobile.app.SpeechModels
import so.cap.mobile.app.StudioProjects
import so.cap.mobile.app.UploadCenter
import so.cap.mobile.app.UploadSource
import so.cap.mobile.designsystem.CapTheme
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
import so.cap.mobile.services.ScreenshotService
import so.cap.mobile.services.ScreenshotState
import so.cap.mobile.services.StudioAssembly
import so.cap.mobile.services.StudioRecordingService
import so.cap.mobile.services.StudioRecordingState

@Serializable
sealed interface Route : NavKey {
    @Serializable data object Main : Route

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
    var recorderFolderId by rememberSaveable { mutableStateOf<String?>(null) }
    var recorderLaunchRequest by remember {
        mutableStateOf<DeepLink.OpenRecorder?>(null, policy = referentialEqualityPolicy())
    }
    val backStack = rememberNavBackStack(Route.Main)
    val studioRecording by StudioRecordingService.current.collectAsState()
    LaunchedEffect(studioRecording) {
        val saved = studioRecording as? StudioRecordingState.Saved ?: return@LaunchedEffect
        StudioRecordingService.opened(saved.projectId)
        if ((backStack.lastOrNull() as? Route.Studio)?.id != saved.projectId) {
            backStack.add(Route.Studio(saved.projectId))
        }
    }
    val screenshot by ScreenshotService.current.collectAsState()
    LaunchedEffect(screenshot) {
        val captured = screenshot as? ScreenshotState.Captured ?: return@LaunchedEffect
        ScreenshotService.opened(captured.id)
        if (backStack.lastOrNull() != Route.Screenshot(captured.id)) {
            backStack.add(Route.Screenshot(captured.id))
        }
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

    LaunchedEffect(capModels, backStack) {
        snapshotFlow { backStack.filterIsInstance<Route.Cap>() }.collect(capModels::keep)
    }
    LaunchedEffect(capModels, backStack) {
        snapshotFlow { backStack.filterIsInstance<Route.Edit>().map { it.id } }
            .collect(capModels::keepEditors)
    }

    LaunchedEffect(shareLink) {
        val link = shareLink ?: return@LaunchedEffect
        onShareLinkOpened()
        backStack.removeAll { it != Route.Main }
        backStack.add(Route.Cap(link.id.rawValue, link.startTime, link.commentId))
    }

    LaunchedEffect(recorderLaunch) {
        val launch = recorderLaunch ?: return@LaunchedEffect
        onRecorderLaunchOpened()
        recorderFolderId = null
        recorderLaunchRequest = launch
        backStack.removeAll { it != Route.Main }
    }

    val largeWindow = isLargeWindow()
    var linkSheetOpen by rememberSaveable { mutableStateOf(false) }
    var loomSheetOpen by rememberSaveable { mutableStateOf(false) }
    val context = androidx.compose.ui.platform.LocalContext.current
    val notificationPermissions = rememberRuntimePermissionRequester(firstRun)
    val askForNotifications = {
        if (!RuntimeAppPermission.Notifications.granted(context)) {
            notificationPermissions.ask(RuntimeAppPermission.Notifications) {}
        }
    }
    val leaveHome = {
        if (recordings.recent.isNotEmpty()) askForNotifications()
    }
    if (loomSheetOpen) {
        LoomImportSheet(
            uploads = uploads,
            onImported = { id ->
                loomSheetOpen = false
                askForNotifications()
                backStack.openCap(Route.Cap(id.rawValue), largeWindow)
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
                    recorderFolderId = folderId
                    backStack.removeAll { it != Route.Main }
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
    if (linkSheetOpen) {
        OpenLinkSheet(
            onOpen = { id ->
                linkSheetOpen = false
                backStack.openCap(Route.Cap(id.rawValue), largeWindow)
            },
            onCancel = { linkSheetOpen = false },
        )
    }

    val twoPane = largeWindow && backStack.any { it is Route.Caps }

    Box(Modifier.fillMaxSize()) {
        LibraryDisplay(
            backStack = backStack,
            twoPane = twoPane,
            modifier =
                Modifier.fillMaxSize()
                    .windowInsetsPadding(
                        WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal)
                    ),
            onBack = { backStack.removeLastOrNull() },
            entryProvider =
                entryProvider {
                    entry<Route.Main> {
                        RecordScreen(
                            session = session,
                            coordinator = recordings,
                            folderId = recorderFolderId,
                            settings = settings,
                            firstRun = firstRun,
                            launch = recorderLaunchRequest,
                            onLaunchHandled = { handled ->
                                if (recorderLaunchRequest === handled) recorderLaunchRequest = null
                            },
                            capture = capture,
                            studioProjects = studioProjects,
                            screenshotProjects = screenshotProjects,
                            surfaces = surfaces,
                            current = backStack.lastOrNull() == Route.Main,
                            onOpenSettings = {
                                if (backStack.lastOrNull() == Route.Main) {
                                    recorderFolderId = null
                                    backStack.add(Route.Settings)
                                }
                            },
                            onOpenLibrary = {
                                leaveHome()
                                if (backStack.lastOrNull() == Route.Main) {
                                    recorderFolderId = null
                                    backStack.add(Route.Caps)
                                }
                            },
                            onOpenStudio = { id -> backStack.add(Route.Studio(id)) },
                            onOpenScreenshot = { id -> backStack.add(Route.Screenshot(id)) },
                            onOpenCap = { id -> backStack.openCap(Route.Cap(id), largeWindow) },
                        )
                    }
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
                        val model = capModels.model(route, session)
                        CapDetailScreen(
                            model = model,
                            player = capModels.player(route),
                            session = session,
                            onBack = { backStack.removeLastOrNull() },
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
                    entry<Route.Studio> { route ->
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
                    entry<Route.Screenshot> { route ->
                        ScreenshotRoute(
                            id = route.id,
                            projects = screenshotProjects,
                            uploads = uploads,
                            toasts = session.toasts,
                            onClose = { backStack.remove(route) },
                        )
                    }
                    entry<Route.Edit> { route ->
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
                                            R.drawable.ic_content_cut,
                                        )
                                        cap?.let(capModels::newVersion)
                                    }
                                    EditorOutcome.Restored -> {
                                        session.toasts.show(
                                            "Restoring the original. Your Cap updates in a moment.",
                                            R.drawable.ic_history,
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
                            onClose = { backStack.removeLastOrNull() },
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
                        val back = {
                            backStack.removeLastOrNull()
                            Unit
                        }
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
        val afterItem = recordings.afterItem()
        AnimatedVisibility(
            visible = afterItem != null,
            enter = slideInVertically { it },
            exit = slideOutVertically { it },
        ) {
            AfterScreen(
                coordinator = recordings,
                onClose = {
                    recordings.dismissAfter()
                    askForNotifications()
                },
                onOpenCap = { id ->
                    recordings.dismissAfter()
                    askForNotifications()
                    backStack.add(Route.Cap(id))
                },
                onRecordAnother = {
                    backStack.removeAll { it != Route.Main }
                    recordings.dismissAfter()
                    askForNotifications()
                },
            )
        }
        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.TopCenter) {
            ToastHost(session.toasts)
        }
        RuntimePermissionPrimeSheet(notificationPermissions)
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun BackPlaceholder(title: String, body: String?, onBack: () -> Unit) {
    Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        Column {
            TopAppBar(
                title = { Text(title) },
                navigationIcon = {
                    IconButton(onClick = onBack) {
                        Icon(
                            painterResource(R.drawable.ic_arrow_back),
                            contentDescription = stringResource(R.string.navigate_back),
                        )
                    }
                },
            )
            if (body != null) Text(text = body, modifier = Modifier.padding(CapTheme.spacing))
        }
    }
}
