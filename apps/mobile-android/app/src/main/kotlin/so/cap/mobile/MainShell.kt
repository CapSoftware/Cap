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
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.navigation3.runtime.NavKey
import androidx.navigation3.runtime.entryProvider
import androidx.navigation3.runtime.rememberNavBackStack
import androidx.navigation3.ui.NavDisplay
import kotlinx.serialization.Serializable
import so.cap.kit.CapEditState
import so.cap.kit.CapId
import so.cap.kit.ShareTarget
import so.cap.mobile.app.AppVersion
import so.cap.mobile.app.FirstRunPreferences
import so.cap.mobile.app.LibraryScope
import so.cap.mobile.app.RecentStatus
import so.cap.mobile.app.RecordingCoordinator
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.SettingsPreferences
import so.cap.mobile.app.UploadCenter
import so.cap.mobile.app.UploadSource
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapTopBar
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
import so.cap.mobile.features.home.LoomImportSheet
import so.cap.mobile.features.home.OpenLinkSheet
import so.cap.mobile.features.permissions.RuntimeAppPermission
import so.cap.mobile.features.permissions.RuntimePermissionPrimeSheet
import so.cap.mobile.features.permissions.granted
import so.cap.mobile.features.permissions.rememberRuntimePermissionRequester
import so.cap.mobile.features.record.AfterScreen
import so.cap.mobile.features.record.RecordScreen
import so.cap.mobile.features.settings.DeleteAccountScreen
import so.cap.mobile.features.settings.NotificationSettingsScreen
import so.cap.mobile.features.settings.OrganizationScreen
import so.cap.mobile.features.settings.OrganizationSettingsScreen
import so.cap.mobile.features.settings.ProfileScreen
import so.cap.mobile.features.settings.RecordingDefaultsScreen
import so.cap.mobile.features.settings.SettingsDestination
import so.cap.mobile.features.settings.SettingsScreen
import so.cap.mobile.services.ScreenRecordingService
import so.cap.mobile.services.ScreenRecordingState

@Serializable
sealed interface Route : NavKey {
    @Serializable data object Main : Route

    @Serializable data class Record(val folderId: String?) : Route

    @Serializable data object Caps : Route

    @Serializable
    data class Cap(val id: String, val startTime: Double? = null, val commentId: String? = null) :
        Route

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
    version: AppVersion,
    settings: SettingsPreferences,
    firstRun: FirstRunPreferences,
    signingOut: Boolean,
    onSignOut: () -> Unit,
) {
    val backStack = rememberNavBackStack(Route.Main)
    val top = backStack.lastOrNull()
    val editing = top.isEditor()

    LaunchedEffect(uploads, session) { uploads.attach(session) }

    LaunchedEffect(recordings, session) { recordings.session = session }

    LaunchedEffect(capModels, backStack) {
        snapshotFlow { backStack.filterIsInstance<Route.Cap>() }.collect(capModels::keep)
    }
    LaunchedEffect(capModels, backStack) {
        snapshotFlow { backStack.filterIsInstance<Route.Edit>().map { it.id } }
            .collect(capModels::keepEditors)
    }

    val afterItem = recordings.afterItem()
    var linkSheetOpen by rememberSaveable { mutableStateOf(false) }
    var loomSheetOpen by rememberSaveable { mutableStateOf(false) }
    val waitingForInput = loomSheetOpen || session.folderDraft != null
    val screen by ScreenRecordingService.current.collectAsState()
    val capturing =
        recordings.activeModel?.isRecording == true ||
            screen is ScreenRecordingState.Counting ||
            screen is ScreenRecordingState.Recording
    val darkBars =
        CapTheme.isDark ||
            editing ||
            (afterItem == null && capturing && (top == Route.Main || top is Route.Record))
    SystemBarIcons(
        darkStatusBar = darkBars || (top is Route.Cap && afterItem == null),
        darkNavigationBar = darkBars,
    )
    val deferShare = editing || waitingForInput || afterItem != null || capturing
    LaunchedEffect(shareLink, deferShare) {
        val link = shareLink ?: return@LaunchedEffect
        linkSheetOpen = false
        if (!deferShare && backStack.openShareLink(link)) onShareLinkOpened()
    }

    val context = androidx.compose.ui.platform.LocalContext.current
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
                backStack.add(Route.Cap(id.rawValue))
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
        NavDisplay(
            backStack = backStack,
            modifier = Modifier.fillMaxSize(),
            onBack = { if (backStack.size > 1) backStack.removeAt(backStack.lastIndex) },
            entryProvider =
                entryProvider {
                    val recorder: @Composable (Route) -> Unit = { route ->
                        RecordScreen(
                            session = session,
                            coordinator = recordings,
                            folderId = (route as? Route.Record)?.folderId,
                            settings = settings,
                            firstRun = firstRun,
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
                                if (backStack.lastOrNull() == Route.Caps) {
                                    backStack.add(
                                        Route.Folder(folder.id, folder.name, scope.spaceId)
                                    )
                                }
                            },
                            onOpenCap = { id ->
                                if (backStack.lastOrNull() == Route.Caps) {
                                    backStack.add(Route.Cap(id.rawValue))
                                }
                            },
                            onAdd = add,
                            onClose = { backStack.removeLastOrNull() },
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
                            onBack = { backStack.removeLastOrNull() },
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
                        }
                    }
                },
        )
        val dismissAfter = {
            recordings.dismissAfter()
            if (afterItem != null && afterItem.status !is RecentStatus.Failed) askForNotifications()
        }
        AnimatedVisibility(
            visible = afterItem != null && !editing,
            enter = slideInVertically { it },
            exit = slideOutVertically { it },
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

internal fun ShareTarget.toCapRoute() = Route.Cap(id.rawValue, startTime, commentId)

private fun MutableList<NavKey>.popCurrent(route: Route) {
    if (size > 1 && lastOrNull() == route) removeAt(lastIndex)
}

private fun NavKey?.isEditor() = this is Route.Edit

internal fun MutableList<NavKey>.openShareLink(target: ShareTarget): Boolean {
    if (lastOrNull().isEditor()) return false
    val route = target.toCapRoute()
    if (lastOrNull() is Route.Cap) this[lastIndex] = route else add(route)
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
    Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        Column(Modifier.windowInsetsPadding(WindowInsets.safeDrawing)) {
            CapTopBar(
                title = title,
                navigation = {
                    CapIconButton(
                        R.drawable.ic_arrow_back,
                        stringResource(R.string.navigate_back),
                        onBack,
                    )
                },
            )
            if (body != null) Text(text = body, modifier = Modifier.padding(CapTheme.spacing))
        }
    }
}
