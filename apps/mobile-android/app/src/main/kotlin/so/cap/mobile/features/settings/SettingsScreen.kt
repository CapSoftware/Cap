package so.cap.mobile.features.settings

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.LifecycleResumeEffect
import so.cap.kit.CapFormat
import so.cap.mobile.BuildConfig
import so.cap.mobile.R
import so.cap.mobile.app.AppVersion
import so.cap.mobile.app.Appearance
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.SettingsPreferences
import so.cap.mobile.designsystem.Avatar
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapTextAction
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.openInAppBrowser
import so.cap.mobile.features.permissions.openAppSettings
import so.cap.mobile.features.record.RecordModel

enum class SettingsDestination {
    Profile,
    Organization,
    OrganizationSettings,
    Notifications,
    Captions,
    RecordingDefaults,
    Analytics,
    DeleteAccount,
}

@Composable
fun SettingsScreen(
    session: SessionModel,
    settings: SettingsPreferences,
    version: AppVersion,
    signingOut: Boolean,
    onSignOut: () -> Unit,
    onOpen: (SettingsDestination) -> Unit,
    onClose: () -> Unit,
    onOpenFolders: () -> Unit,
    onImportLoom: () -> Unit,
    extraSections: @Composable ColumnScope.() -> Unit = {},
) {
    if (signingOut) {
        BackHandler {}
        SettingsBusy(stringResource(R.string.settings_signing_out))
        return
    }
    val appearance by settings.appearance.collectAsState(initial = Appearance.System)
    val shareAnalytics by settings.shareUsageAnalytics.collectAsState(initial = false)
    var confirmSignOut by remember(session) { mutableStateOf(false) }
    val context = LocalContext.current
    val environment = LocalCapEnvironment.current
    val active = session.bootstrap?.organizations?.firstOrNull { it.id == session.organizationId }
    LifecycleResumeEffect(session) {
        if (session.plan?.upgraded == false || session.planError != null) session.refreshPlan()
        onPauseOrDispose {}
    }
    SettingsPage(
        title = stringResource(R.string.settings_title),
        onBack = onClose,
        backLabel = stringResource(R.string.settings_close),
        footer = {
            SettingsNote(
                stringResource(R.string.settings_version_footer, version.name, version.build)
            )
        },
    ) {
        SettingsProfileRow(session) { onOpen(SettingsDestination.Profile) }
        SettingsLabel(stringResource(R.string.settings_workspace))
        SettingsLink(
            label = active?.name ?: stringResource(R.string.organisation_title),
            detail = active?.let { stringResource(R.string.organisation_title) },
            icon = R.drawable.ic_person,
            enabled = !session.isSwitchingOrganization,
        ) {
            onOpen(SettingsDestination.Organization)
        }
        SettingsLink(stringResource(R.string.settings_analytics), R.drawable.ic_monitoring) {
            onOpen(SettingsDestination.Analytics)
        }
        SettingsLink(
            label = stringResource(R.string.settings_folders),
            icon = R.drawable.ic_cap_folder,
            enabled = session.canCreateFolder,
            actionLabel = stringResource(R.string.settings_folders_action),
            onClick = onOpenFolders,
        )
        SettingsLink(
            label = stringResource(R.string.settings_import_loom),
            icon = R.drawable.ic_open_in_new,
            actionLabel = stringResource(R.string.settings_import_loom_action),
            enabled = !session.isSwitchingOrganization && session.organizationId != null,
            onClick = onImportLoom,
        )
        SettingsLabel(stringResource(R.string.settings_preferences))
        SettingsLink(
            stringResource(R.string.settings_recording_defaults),
            R.drawable.ic_settings_record,
        ) {
            onOpen(SettingsDestination.RecordingDefaults)
        }
        SettingsLink(stringResource(R.string.settings_notifications), R.drawable.ic_settings_bell) {
            onOpen(SettingsDestination.Notifications)
        }
        extraSections()
        SettingsLabel(stringResource(R.string.settings_appearance))
        SettingsChoices(
            options = Appearance.entries,
            selected = appearance,
            label = { choice ->
                stringResource(
                    when (choice) {
                        Appearance.System -> R.string.settings_appearance_system
                        Appearance.Light -> R.string.settings_appearance_light
                        Appearance.Dark -> R.string.settings_appearance_dark
                    }
                )
            },
            onSelect = settings::setAppearance,
        )
        SettingsToggle(
            label = stringResource(R.string.settings_share_usage_analytics),
            detail = stringResource(R.string.settings_share_usage_analytics_detail),
            icon = R.drawable.ic_monitoring,
            checked = shareAnalytics,
            onChange = settings::setShareUsageAnalytics,
        )
        PlanSection(session)
        SettingsLabel(stringResource(R.string.settings_support))
        SettingsLink(
            stringResource(R.string.settings_permissions),
            R.drawable.ic_lock,
            external = true,
        ) {
            openSystemSettings(context, ::openAppSettings)
        }
        SettingsLink(
            stringResource(R.string.settings_help),
            R.drawable.ic_open_in_new,
            external = true,
        ) {
            openInAppBrowser(context, environment.supportUrl)
        }
        SettingsLink(stringResource(R.string.settings_privacy), external = true) {
            openInAppBrowser(context, environment.privacyUrl)
        }
        SettingsLink(stringResource(R.string.settings_terms), external = true) {
            openInAppBrowser(context, environment.termsUrl)
        }
        SettingsLabel(stringResource(R.string.settings_account))
        SettingsLink(stringResource(R.string.settings_sign_out), R.drawable.ic_open_in_new) {
            confirmSignOut = true
        }
        SettingsLink(
            label = stringResource(R.string.settings_delete_account),
            icon = R.drawable.ic_delete,
            destructive = true,
        ) {
            onOpen(SettingsDestination.DeleteAccount)
        }
    }
    if (confirmSignOut) {
        SettingsSheet(
            stringResource(R.string.settings_sign_out_title),
            { confirmSignOut = false },
        ) {
            SettingsNote(stringResource(R.string.settings_sign_out_detail))
            CapPrimaryButton(
                stringResource(R.string.settings_stay),
                { confirmSignOut = false },
                Modifier.fillMaxWidth(),
            )
            DestructiveAction(stringResource(R.string.settings_sign_out)) {
                confirmSignOut = false
                onSignOut()
            }
        }
    }
}

@Composable
private fun SettingsProfileRow(session: SessionModel, onClick: () -> Unit) {
    val user = session.bootstrap?.user
    val name = user?.displayName ?: stringResource(R.string.settings_account_fallback)
    Row(
        Modifier.fillMaxWidth()
            .heightIn(min = 92.dp)
            .clickable(
                role = Role.Button,
                onClickLabel = stringResource(R.string.profile_title),
                onClick = onClick,
            )
            .padding(vertical = 12.dp),
        horizontalArrangement = Arrangement.spacedBy(14.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Avatar(name, user?.imageUrl, size = 56.dp)
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(name, style = CapType.control.copy(fontSize = 19.sp, lineHeight = 25.sp))
            user?.email?.let { SettingsNote(it) }
        }
        Icon(
            painterResource(R.drawable.ic_cap_chevron_right),
            null,
            Modifier.size(20.dp),
            tint = CapTheme.colors.onCanvasSecondary,
        )
    }
}

@Composable
private fun PlanSection(session: SessionModel) {
    val context = LocalContext.current
    val environment = LocalCapEnvironment.current
    val upgraded = session.plan?.upgraded
    val failed = session.planError != null
    SettingsLabel(stringResource(R.string.settings_plan))
    if (upgraded == null) {
        if (failed) SettingsNote(stringResource(R.string.settings_plan_unavailable))
        else SettingsLoading()
        SettingsLink(stringResource(R.string.settings_dashboard), external = true) {
            openInAppBrowser(context, environment.dashboardUrl)
        }
    } else {
        SettingsLink(
            label =
                stringResource(
                    if (upgraded) R.string.settings_plan_pro else R.string.settings_plan_free
                ),
            detail =
                if (upgraded) stringResource(R.string.settings_dashboard)
                else
                    stringResource(
                        R.string.settings_free_detail,
                        CapFormat.timestamp(RecordModel.FREE_LIMIT.inWholeSeconds.toDouble()),
                    ),
            icon = R.drawable.ic_person,
            external = true,
        ) {
            openInAppBrowser(context, environment.dashboardUrl)
        }
    }
    if (failed) {
        SettingsError(stringResource(R.string.settings_plan_error))
        CapTextAction(
            stringResource(R.string.settings_retry),
            { session.refreshPlan() },
            Modifier.fillMaxWidth(),
        )
    } else if (BuildConfig.WEB_UPGRADE && upgraded == false) {
        SettingsLink(stringResource(R.string.settings_upgrade), external = true) {
            openInAppBrowser(context, environment.upgradeUrl)
        }
    }
}
