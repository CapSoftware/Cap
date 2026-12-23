package so.cap.mobile.features.settings

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.toMutableStateList
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.coerceIn
import androidx.compose.ui.unit.dp
import so.cap.mobile.app.AppVersion
import so.cap.mobile.app.CapturePreferences
import so.cap.mobile.app.FirstRunPreferences
import so.cap.mobile.app.PhoneStorage
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.SettingsPreferences
import so.cap.mobile.app.SpeechModels
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.analytics.AnalyticsScreen
import so.cap.mobile.features.home.isLargeWindow

class SettingsSources(
    val session: SessionModel,
    val preferences: SettingsPreferences,
    val capture: CapturePreferences,
    val firstRun: FirstRunPreferences,
    val speech: SpeechModels,
    val storage: PhoneStorage,
    val version: AppVersion,
)

class SettingsLinks(
    val openCap: (String) -> Unit,
    val openProject: (String) -> Unit,
    val openScreenshot: (String) -> Unit,
    val signOut: () -> Unit,
)

@Composable
fun SettingsHome(
    sources: SettingsSources,
    links: SettingsLinks,
    signingOut: Boolean,
    onOpen: (SettingsDestination) -> Unit,
    onClose: () -> Unit,
) {
    if (!isLargeWindow() || signingOut) {
        SettingsScreen(sources, signingOut, links.signOut, onOpen, onClose)
        return
    }
    val path =
        rememberSaveable(
            saver =
                listSaver(
                    save = { path -> path.map { it.name } },
                    restore = { names ->
                        names.map(SettingsDestination::valueOf).toMutableStateList()
                    },
                )
        ) {
            mutableStateListOf(SettingsDestination.Profile)
        }
    val open: (SettingsDestination) -> Unit = { destination ->
        if (destination == SettingsDestination.Analytics) onOpen(destination)
        else {
            path.clear()
            path.add(destination)
        }
    }
    val back = { if (path.size > 1) path.removeAt(path.lastIndex) }
    BackHandler(path.size > 1) { back() }
    BoxWithConstraints(Modifier.fillMaxSize().background(CapTheme.colors.canvas)) {
        val list = (maxWidth * LIST_FRACTION).coerceIn(320.dp, 420.dp)
        Row(Modifier.fillMaxSize()) {
            Box(Modifier.width(list).fillMaxHeight()) {
                SettingsScreen(sources, false, links.signOut, open, onClose, path.first())
            }
            Box(
                Modifier.width(CapTheme.hairline)
                    .fillMaxHeight()
                    .background(CapTheme.colors.hairline)
            )
            Box(Modifier.weight(1f).fillMaxHeight()) {
                val shown = path.last()
                key(shown) {
                    SettingsDetail(
                        destination = shown,
                        sources = sources,
                        links = links,
                        onOpen = { path.add(it) },
                        onBack = if (path.size > 1) ({ back() }) else null,
                    )
                }
            }
        }
    }
}

@Composable
fun SettingsDetail(
    destination: SettingsDestination,
    sources: SettingsSources,
    links: SettingsLinks,
    onOpen: (SettingsDestination) -> Unit,
    onBack: (() -> Unit)?,
) {
    val session = sources.session
    when (destination) {
        SettingsDestination.Profile ->
            ProfileScreen(session, { onOpen(SettingsDestination.DeleteAccount) }, onBack)
        SettingsDestination.Organization -> OrganizationScreen(session, onBack)
        SettingsDestination.Plan -> PlanScreen(session, onBack)
        SettingsDestination.RecordingDefaults ->
            RecordingDefaultsScreen(
                sources.preferences,
                sources.capture,
                sources.storage,
                session,
                onBack,
            )
        SettingsDestination.Notifications ->
            NotificationSettingsScreen(session.notificationSettings, sources.firstRun, onBack)
        SettingsDestination.Captions -> CaptionSettingsScreen(sources.speech, onBack)
        SettingsDestination.Storage ->
            StorageScreen(
                sources.storage,
                sources.speech,
                session.toasts,
                links.openProject,
                links.openScreenshot,
                { onOpen(SettingsDestination.Captions) },
                onBack,
            )
        SettingsDestination.Analytics ->
            AnalyticsScreen(
                model = session.analytics,
                session = session,
                onBack = { onBack?.invoke() },
                onOpenCap = links.openCap,
            )
        SettingsDestination.About ->
            AboutScreen(sources.version, { onOpen(SettingsDestination.Licences) }, onBack)
        SettingsDestination.Licences -> LicencesScreen(onBack)
        SettingsDestination.DeleteAccount ->
            DeleteAccountScreen(session, sources.storage, links.signOut, onBack)
    }
}

private const val LIST_FRACTION = 0.36f
