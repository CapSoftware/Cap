package so.cap.mobile.features.settings

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.key
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import so.cap.kit.OrganizationSettings
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.Toast
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.OrganizationIcon
import so.cap.mobile.designsystem.openInAppBrowser

@Composable
fun OrganizationScreen(session: SessionModel, onBack: (() -> Unit)?) {
    val model = remember(session, session.organizationId) { OrganizationSettingsModel(session) }
    val scope = rememberCoroutineScope()
    val organizations = session.bootstrap?.organizations.orEmpty()
    LaunchedEffect(model) { model.load() }
    SettingsPage(
        title = stringResource(R.string.organisation_title),
        onBack = onBack,
        onRefresh = {
            session.reloadBootstrap().join()
            model.load()
        },
    ) {
        if (organizations.isEmpty()) {
            if (session.bootstrap == null) AccountUnavailable(session)
            else SettingsNote(stringResource(R.string.organisation_empty))
            return@SettingsPage
        }
        val current = model.settings
        val failure = model.loadError
        if (organizations.size > 1 || current == null) {
            val chosen = session.switchingTo?.id ?: session.organizationId
            SettingsGroup(
                title = stringResource(R.string.organisation_yours),
                note = stringResource(R.string.organisation_footer),
            ) {
                Column(Modifier.selectableGroup()) {
                    organizations.forEach { organization ->
                        key(organization.id) {
                            SettingsOption(
                                title = organization.name,
                                detail = organization.role.displayName,
                                selected = organization.id == chosen,
                                leading = {
                                    OrganizationIcon(
                                        organization.name,
                                        organization.iconUrl,
                                        size = 36.dp,
                                    )
                                },
                            ) {
                                session.switchOrganization(organization)
                            }
                        }
                    }
                }
            }
        }
        when {
            current != null -> key(current.id) { OrganizationForm(session, model, current) }
            failure != null ->
                SettingsGroup {
                    SettingsFailure(
                        stringResource(R.string.organisation_unavailable),
                        failure.description,
                    ) {
                        scope.launch { model.load() }
                    }
                }
            else -> SettingsLoading(rows = 3)
        }
    }
}

@Composable
private fun OrganizationForm(
    session: SessionModel,
    model: OrganizationSettingsModel,
    current: OrganizationSettings,
) {
    val context = LocalContext.current
    val environment = LocalCapEnvironment.current
    val domain =
        when {
            current.customDomain == null -> stringResource(R.string.organisation_domain_none)
            else -> current.customDomain.orEmpty()
        }
    val domainState =
        current.customDomain?.let {
            stringResource(
                if (current.domainVerified) R.string.organisation_domain_verified
                else R.string.organisation_domain_pending
            )
        }
    if (!model.canManage) {
        SettingsGroup(note = stringResource(R.string.organisation_member_note)) {
            SettingsFact(stringResource(R.string.organisation_name), current.name)
            SettingsFact(
                stringResource(R.string.organisation_email),
                current.allowedEmailDomain ?: stringResource(R.string.organisation_unrestricted),
            )
            SettingsFact(stringResource(R.string.organisation_domain), domain, domainState)
        }
        return
    }
    val undo = stringResource(R.string.settings_undo)
    val saved = stringResource(R.string.organisation_saved)
    val iconUpdated = stringResource(R.string.organisation_icon_updated)
    val iconRemoved = stringResource(R.string.organisation_icon_removed)
    val nameInvalid = stringResource(R.string.organisation_name_invalid)
    val emailInvalid = stringResource(R.string.organisation_email_invalid)
    SettingsPhoto(
        label = stringResource(R.string.organisation_change_icon),
        hasPhoto = !current.iconUrl.isNullOrBlank() || model.icon != null,
        round = false,
        local = model.icon,
        working = model.isUpdatingIcon,
        toasts = session.toasts,
        onUse = { photo ->
            model.changeIcon(
                { session.api.updateOrganizationIcon(photo.upload) },
                iconUpdated,
                photo.image,
            )
        },
        onRemove = { model.changeIcon({ session.api.removeOrganizationIcon() }, iconRemoved) },
    ) {
        OrganizationIcon(current.name, current.iconUrl, size = 96.dp)
    }
    SettingsGroup(note = stringResource(R.string.organisation_email_note)) {
        SettingsText(
            title = stringResource(R.string.organisation_name),
            state = model.name,
            keyboardOptions =
                KeyboardOptions(
                    capitalization = KeyboardCapitalization.Words,
                    imeAction = ImeAction.Done,
                ),
        ) {
            if (model.trimmedName.length in 1..255) {
                model.save(saved, undo)
            } else {
                model.revertName()
                session.toasts.show(nameInvalid, style = Toast.Style.Info)
            }
        }
        SettingsText(
            title = stringResource(R.string.organisation_email),
            state = model.domain,
            hint = stringResource(R.string.organisation_unrestricted),
            keyboardOptions =
                KeyboardOptions(
                    autoCorrectEnabled = false,
                    keyboardType = KeyboardType.Uri,
                    imeAction = ImeAction.Done,
                ),
        ) {
            if (model.domainIsValid) {
                model.save(saved, undo)
            } else {
                model.revertDomain()
                session.toasts.show(emailInvalid, style = Toast.Style.Info)
            }
        }
    }
    SettingsGroup(note = stringResource(R.string.organisation_owner_note)) {
        SettingsFact(stringResource(R.string.organisation_domain), domain, domainState)
        SettingsRow(stringResource(R.string.organisation_members_web), leavesApp = true) {
            openInAppBrowser(context, environment.dashboardUrl)
        }
    }
}
