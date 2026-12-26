package so.cap.mobile.features.settings

import android.icu.text.ListFormatter
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.text.TextAutoSize
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.LifecycleResumeEffect
import kotlinx.coroutines.joinAll
import kotlinx.coroutines.launch
import so.cap.kit.CapApiError
import so.cap.mobile.R
import so.cap.mobile.app.AppVersion
import so.cap.mobile.app.Appearance
import so.cap.mobile.app.ContentMark
import so.cap.mobile.app.RecordingDefaults
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.SettingsPreferences
import so.cap.mobile.app.SpeechModelStatus
import so.cap.mobile.app.SpeechModels
import so.cap.mobile.app.StorageUse
import so.cap.mobile.designsystem.Avatar
import so.cap.mobile.designsystem.CapChevron
import so.cap.mobile.designsystem.CapConfirm
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.openInAppBrowser
import so.cap.mobile.features.permissions.RuntimeAppPermission
import so.cap.mobile.features.permissions.granted
import so.cap.mobile.features.record.rememberOnline

@Composable
fun SettingsScreen(
    sources: SettingsSources,
    signingOut: Boolean,
    onSignOut: () -> Unit,
    onOpen: (SettingsDestination) -> Unit,
    onClose: () -> Unit,
    selected: SettingsDestination? = null,
) {
    val session = sources.session
    val storage = sources.storage
    if (signingOut) {
        BackHandler {}
        SettingsBusy(stringResource(R.string.settings_signing_out))
        return
    }
    var confirmSignOut by remember(session) { mutableStateOf(false) }
    val use by storage.latest.collectAsState()
    LifecycleResumeEffect(session) {
        if (session.plan?.upgraded == false || session.planError != null) session.refreshPlan()
        if (session.bootstrapError != null) session.refreshBootstrap()
        onPauseOrDispose {}
    }
    val scope = rememberCoroutineScope()
    LifecycleResumeEffect(storage) {
        val measuring = scope.launch { storage.measure() }
        onPauseOrDispose { measuring.cancel() }
    }
    LoadWhenOnline(session.planError != null) { session.refreshPlan() }
    LoadWhenOnline(session.bootstrapError != null) { session.refreshBootstrap() }
    LaunchedEffect(Unit) { PhoneFrameRates.load() }
    SettingsPage(
        title = stringResource(R.string.settings_title),
        onBack = onClose,
        backLabel = stringResource(R.string.settings_close),
        onRefresh = { joinAll(session.reloadBootstrap(), session.refreshPlan()) },
        offline = session.bootstrap != null && isOffline(session.bootstrapError, session.planError),
    ) {
        ContentMark("settings")
        SettingsGroup {
            Identity(session, selected) { onOpen(SettingsDestination.Profile) }
        }
        AccountGroup(session, selected, onOpen)
        PhoneGroup(sources.preferences, sources.speech, use, selected, onOpen)
        CapGroup(session, sources.version, selected, onOpen)
        SettingsGroup {
            SettingsAction(stringResource(R.string.settings_sign_out)) { confirmSignOut = true }
        }
    }
    if (confirmSignOut) {
        SignOutSheet(
            use = use,
            onStay = { confirmSignOut = false },
            onSignOut = onSignOut,
        )
    }
}

@Composable
private fun PageRow(
    title: Int,
    destination: SettingsDestination,
    selected: SettingsDestination?,
    onOpen: (SettingsDestination) -> Unit,
    value: String? = null,
) {
    SettingsRow(
        title = stringResource(title),
        value = value,
        selected = destination == selected,
        arrow = selected == null || destination == SettingsDestination.Analytics,
    ) {
        onOpen(destination)
    }
}

@Composable
private fun AccountGroup(
    session: SessionModel,
    selected: SettingsDestination?,
    onOpen: (SettingsDestination) -> Unit,
) {
    val organization =
        session.switchingTo
            ?: session.bootstrap?.organizations?.firstOrNull { it.id == session.organizationId }
    SettingsGroup {
        PageRow(
            R.string.organisation_title,
            SettingsDestination.Organization,
            selected,
            onOpen,
            organization?.name,
        )
        PageRow(
            R.string.settings_plan,
            SettingsDestination.Plan,
            selected,
            onOpen,
            planName(session),
        )
    }
}

@Composable
private fun PhoneGroup(
    settings: SettingsPreferences,
    speech: SpeechModels,
    use: StorageUse?,
    selected: SettingsDestination?,
    onOpen: (SettingsDestination) -> Unit,
) {
    val context = LocalContext.current
    val defaults: RecordingDefaults? by settings.recordingDefaults.collectAsState(initial = null)
    val appearance by settings.appearance.collectAsState(initial = null)
    val captions by speech.status.collectAsState(initial = null)
    val online by rememberOnline()
    var alerts by remember { mutableStateOf(RuntimeAppPermission.Notifications.granted(context)) }
    LifecycleResumeEffect(Unit) {
        alerts = RuntimeAppPermission.Notifications.granted(context)
        onPauseOrDispose {}
    }
    SettingsGroup(title = stringResource(R.string.settings_group_phone)) {
        PageRow(
            R.string.settings_recording,
            SettingsDestination.RecordingDefaults,
            selected,
            onOpen,
            defaults?.let { stringResource(R.string.recording_resolution, it.quality) },
        )
        PageRow(
            R.string.settings_notifications,
            SettingsDestination.Notifications,
            selected,
            onOpen,
            stringResource(if (alerts) R.string.settings_on else R.string.settings_off),
        )
        PageRow(
            R.string.settings_captions,
            SettingsDestination.Captions,
            selected,
            onOpen,
            captions?.summary(online),
        )
        PageRow(
            R.string.settings_storage,
            SettingsDestination.Storage,
            selected,
            onOpen,
            use?.let { fileSize(it.totalBytes) },
        )
        SettingsChoice(
            title = stringResource(R.string.settings_appearance),
            options = Appearance.entries,
            selected = appearance ?: Appearance.System,
            label = { stringResource(it.label) },
            onSelect = settings::setAppearance,
        )
    }
}

@Composable
private fun CapGroup(
    session: SessionModel,
    version: AppVersion,
    selected: SettingsDestination?,
    onOpen: (SettingsDestination) -> Unit,
) {
    val context = LocalContext.current
    val environment = LocalCapEnvironment.current
    SettingsGroup(title = stringResource(R.string.settings_group_cap)) {
        PageRow(
            R.string.settings_analytics,
            SettingsDestination.Analytics,
            selected,
            onOpen,
        )
        SettingsRow(title = stringResource(R.string.settings_help), leavesApp = true) {
            openInAppBrowser(context, environment.supportUrl)
        }
        SettingsRow(title = stringResource(R.string.settings_feedback), leavesApp = true) {
            sendFeedback(context, version, session.toasts)
        }
        PageRow(
            R.string.settings_about,
            SettingsDestination.About,
            selected,
            onOpen,
            version.name,
        )
    }
}

private val Appearance.label: Int
    get() =
        when (this) {
            Appearance.System -> R.string.settings_appearance_system
            Appearance.Light -> R.string.settings_appearance_light
            Appearance.Dark -> R.string.settings_appearance_dark
        }

@Composable
private fun SpeechModelStatus.summary(online: Boolean): String =
    when (this) {
        SpeechModelStatus.Ready -> stringResource(R.string.settings_captions_model_ready)
        SpeechModelStatus.Waiting -> waitingForNetwork(online)
        is SpeechModelStatus.Downloading ->
            stringResource(R.string.captions_summary_downloading, percent())
        is SpeechModelStatus.Failed -> stringResource(R.string.settings_captions_model_failed)
        SpeechModelStatus.Absent -> stringResource(R.string.captions_summary_absent)
        SpeechModelStatus.Unsupported -> stringResource(R.string.captions_summary_unsupported)
    }

@Composable
internal fun planName(session: SessionModel): String? =
    when (session.plan?.upgraded) {
        true -> stringResource(R.string.plan_pro)
        false -> stringResource(R.string.plan_free)
        null ->
            when (session.planError) {
                null,
                CapApiError.Offline -> null
                else -> stringResource(R.string.plan_unknown)
            }
    }

@Composable
private fun Identity(
    session: SessionModel,
    page: SettingsDestination?,
    onClick: () -> Unit,
) {
    val selected = page == SettingsDestination.Profile
    val user = session.bootstrap?.user
    val offline = isOffline(session.bootstrapError)
    val name = user?.displayName.orEmpty()
    val missing =
        when {
            user != null || session.bootstrapError == null -> null
            offline -> stringResource(R.string.settings_offline)
            else -> stringResource(R.string.settings_account_unavailable)
        }
    val detail =
        user?.email
            ?: if (missing != null && offline) stringResource(R.string.settings_offline_detail)
            else null
    Row(
        Modifier.fillMaxWidth()
            .settingsSelection(selected)
            .semantics { this.selected = selected }
            .clickable(
                role = Role.Button,
                onClickLabel = stringResource(R.string.profile_title),
                onClick = onClick,
            )
            .heightIn(min = 96.dp)
            .padding(horizontal = SettingsInset, vertical = 14.dp),
        horizontalArrangement = Arrangement.spacedBy(16.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (missing == null) Avatar(name, user?.imageUrl, size = 64.dp)
        Column(Modifier.weight(1f)) {
            Text(
                missing ?: name,
                style = if (missing == null) CapType.panelHeading else CapType.control,
                color = CapTheme.colors.onCanvas,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
            if (missing != null && detail != null)
                Text(
                    detail,
                    style = CapType.secondary,
                    color = CapTheme.colors.onCanvasSecondary,
                )
            else if (detail != null)
                Text(
                    detail,
                    style = CapType.bodyText,
                    color = CapTheme.colors.onCanvasSecondary,
                    autoSize =
                        TextAutoSize.StepBased(
                            minFontSize = 12.sp,
                            maxFontSize = CapType.bodyText.fontSize,
                            stepSize = 0.5.sp,
                        ),
                    maxLines = 1,
                    overflow = TextOverflow.MiddleEllipsis,
                )
        }
        if (page == null) CapChevron()
    }
}

@Composable
private fun SignOutSheet(use: StorageUse?, onStay: () -> Unit, onSignOut: () -> Unit) {
    val lost = use?.let { phoneOnly(it) }
    CapConfirm(
        title = stringResource(R.string.settings_sign_out_title),
        body =
            if (lost == null) stringResource(R.string.settings_sign_out_detail)
            else stringResource(R.string.settings_sign_out_loss, lost),
        act = stringResource(R.string.settings_sign_out),
        onAct = onSignOut,
        onDismiss = onStay,
    )
}

@Composable
internal fun phoneOnly(use: StorageUse): String? {
    val screenshots = use.screenshots.count { !it.uploaded }
    val lost =
        listOf(
                R.plurals.settings_projects to use.projects.size,
                R.plurals.settings_screenshots to screenshots,
                R.plurals.settings_unsent to use.unsentCount,
            )
            .filter { (_, count) -> count > 0 }
            .map { (name, count) -> pluralStringResource(name, count, count) }
    return if (lost.isEmpty()) null else ListFormatter.getInstance().format(lost)
}
