package so.cap.mobile.features.settings

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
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
import androidx.lifecycle.compose.LifecycleResumeEffect
import so.cap.mobile.R
import so.cap.mobile.app.AppVersion
import so.cap.mobile.app.Appearance
import so.cap.mobile.app.RecordingDefaults
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.SettingsPreferences
import so.cap.mobile.app.SpeechModelStatus
import so.cap.mobile.app.SpeechModels
import so.cap.mobile.app.StorageUse
import so.cap.mobile.designsystem.Avatar
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.OrganizationIcon
import so.cap.mobile.designsystem.openInAppBrowser
import so.cap.mobile.features.permissions.RuntimeAppPermission
import so.cap.mobile.features.permissions.granted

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
        onPauseOrDispose {}
    }
    LaunchedEffect(storage) { storage.measure() }
    SettingsPage(
        title = stringResource(R.string.settings_title),
        onBack = onClose,
        backLabel = stringResource(R.string.settings_close),
    ) {
        SettingsGroup {
            Identity(session, selected == SettingsDestination.Profile) {
                onOpen(SettingsDestination.Profile)
            }
            OrganizationRow(session, selected == SettingsDestination.Organization) {
                onOpen(SettingsDestination.Organization)
            }
            SettingsRow(
                title = stringResource(R.string.settings_plan),
                value = planName(session),
                selected = selected == SettingsDestination.Plan,
            ) {
                onOpen(SettingsDestination.Plan)
            }
        }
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
    var alerts by remember { mutableStateOf(RuntimeAppPermission.Notifications.granted(context)) }
    LifecycleResumeEffect(Unit) {
        alerts = RuntimeAppPermission.Notifications.granted(context)
        onPauseOrDispose {}
    }
    SettingsGroup(stringResource(R.string.settings_group_phone)) {
        SettingsRow(
            title = stringResource(R.string.settings_recording),
            value =
                defaults?.let {
                    stringResource(
                        R.string.settings_recording_value,
                        it.quality,
                        it.framesPerSecond,
                    )
                },
            selected = selected == SettingsDestination.RecordingDefaults,
        ) {
            onOpen(SettingsDestination.RecordingDefaults)
        }
        SettingsRow(
            title = stringResource(R.string.settings_notifications),
            value = stringResource(if (alerts) R.string.settings_on else R.string.settings_off),
            selected = selected == SettingsDestination.Notifications,
        ) {
            onOpen(SettingsDestination.Notifications)
        }
        SettingsRow(
            title = stringResource(R.string.settings_captions),
            value = captions?.summary(),
            selected = selected == SettingsDestination.Captions,
        ) {
            onOpen(SettingsDestination.Captions)
        }
        SettingsRow(
            title = stringResource(R.string.settings_storage),
            value = use?.let { fileSize(it.totalBytes) },
            selected = selected == SettingsDestination.Storage,
        ) {
            onOpen(SettingsDestination.Storage)
        }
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
    SettingsGroup(stringResource(R.string.settings_group_cap)) {
        SettingsRow(
            title = stringResource(R.string.settings_analytics),
            selected = selected == SettingsDestination.Analytics,
        ) {
            onOpen(SettingsDestination.Analytics)
        }
        SettingsRow(title = stringResource(R.string.settings_help), leavesApp = true) {
            openInAppBrowser(context, environment.supportUrl)
        }
        SettingsRow(title = stringResource(R.string.settings_feedback), leavesApp = true) {
            sendFeedback(context, version, session.toasts)
        }
        SettingsRow(
            title = stringResource(R.string.settings_about),
            value = version.name,
            selected =
                selected == SettingsDestination.About || selected == SettingsDestination.Licences,
        ) {
            onOpen(SettingsDestination.About)
        }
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
private fun SpeechModelStatus.summary(): String =
    when (this) {
        SpeechModelStatus.Ready -> stringResource(R.string.settings_captions_model_ready)
        SpeechModelStatus.Waiting -> stringResource(R.string.captions_model_waiting)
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
        null -> if (session.planError != null) stringResource(R.string.plan_unknown) else null
    }

@Composable
private fun Identity(session: SessionModel, selected: Boolean, onClick: () -> Unit) {
    val user = session.bootstrap?.user
    val name = user?.displayName.orEmpty()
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
        Avatar(name, user?.imageUrl, size = 64.dp)
        Column(Modifier.weight(1f)) {
            Text(
                name,
                style = CapType.panelHeading,
                color = CapTheme.colors.onCanvas,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                user?.email.orEmpty(),
                style = CapType.bodyText,
                color = CapTheme.colors.onCanvasSecondary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        RowChevron()
    }
}

@Composable
private fun OrganizationRow(session: SessionModel, selected: Boolean, onClick: () -> Unit) {
    val current =
        session.switchingTo
            ?: session.bootstrap?.organizations?.firstOrNull { it.id == session.organizationId }
    SettingsRow(
        title = current?.name ?: stringResource(R.string.organisation_title),
        value = current?.role?.displayName,
        selected = selected,
        leading = current?.let { { OrganizationIcon(it.name, it.iconUrl, size = 28.dp) } },
        onClick = onClick,
    )
}

@Composable
private fun SignOutSheet(use: StorageUse?, onStay: () -> Unit, onSignOut: () -> Unit) {
    SettingsSheet(stringResource(R.string.settings_sign_out_title), onStay) {
        val lost = use?.let { phoneOnly(it) }
        SettingsNote(
            if (lost == null) stringResource(R.string.settings_sign_out_detail)
            else stringResource(R.string.settings_sign_out_loss, lost)
        )
        SettingsSheetActions(
            keep = stringResource(R.string.settings_stay),
            act = stringResource(R.string.settings_sign_out),
            onAct = onSignOut,
        )
    }
}

@Composable
internal fun phoneOnly(use: StorageUse): String? {
    val projects =
        use.projects.size
            .takeIf { it > 0 }
            ?.let { pluralStringResource(R.plurals.settings_projects, it, it) }
    val unsent =
        use.unsentCount
            .takeIf { it > 0 }
            ?.let { pluralStringResource(R.plurals.settings_unsent, it, it) }
    return when {
        projects != null && unsent != null ->
            stringResource(R.string.settings_sign_out_both, projects, unsent)
        else -> projects ?: unsent
    }
}
