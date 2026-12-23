package so.cap.mobile.features.settings

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.key
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import so.cap.kit.CapApiError
import so.cap.kit.OrganizationSettings
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.CapHairline
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.OrganizationIcon

@Composable
fun OrganizationSettingsScreen(session: SessionModel, onBack: () -> Unit) {
    val model = remember(session, session.organizationId) { OrganizationSettingsModel(session) }
    val focus = LocalFocusManager.current
    val scope = rememberCoroutineScope()
    val saved = stringResource(R.string.organization_updated)
    LaunchedEffect(model) { model.load() }
    val current = model.settings
    SettingsPage(
        title = stringResource(R.string.organisation_settings_title),
        onBack = onBack,
        onRefresh = { model.load() },
        footer = {
            if (model.canManage) {
                SettingsSaveAction(
                    model.isSaving,
                    model.canSave && !model.isUpdatingIcon,
                    model.error != null,
                ) {
                    focus.clearFocus()
                    model.save(saved)
                }
            }
        },
    ) {
        val failure = model.loadError
        when {
            current != null -> key(current.id) { OrganizationForm(session, model, current) }
            failure != null ->
                SettingsFailure(
                    stringResource(R.string.organization_unavailable),
                    failure.description,
                ) {
                    scope.launch { model.load() }
                }
            else -> SettingsLoading()
        }
    }
}

@Composable
private fun OrganizationForm(
    session: SessionModel,
    model: OrganizationSettingsModel,
    current: OrganizationSettings,
) {
    val iconUpdated = stringResource(R.string.organization_icon_updated)
    val iconRemoved = stringResource(R.string.organization_icon_removed)
    val busy = model.isSaving || model.isUpdatingIcon
    val icon: @Composable () -> Unit = {
        OrganizationIcon(name = current.name, iconUrl = current.iconUrl, size = 72.dp)
    }
    Box(Modifier.fillMaxWidth().padding(top = 16.dp), contentAlignment = Alignment.Center) {
        if (model.canManage) {
            ImagePickerControl(
                title = stringResource(R.string.organization_icon),
                label = stringResource(R.string.organisation_change_icon),
                hasImage = !current.iconUrl.isNullOrBlank(),
                isWorking = busy,
                toasts = session.toasts,
                onPick = { image ->
                    model.changeIcon({ session.api.updateOrganizationIcon(image) }, iconUpdated)
                },
                onRemove = {
                    model.changeIcon({ session.api.removeOrganizationIcon() }, iconRemoved)
                },
                preview = icon,
            )
        } else icon()
    }
    if (model.canManage) {
        SettingsField(
            model.name,
            stringResource(R.string.organization_name),
            !busy,
            KeyboardOptions(
                capitalization = KeyboardCapitalization.Words,
                imeAction = ImeAction.Next,
            ),
            invalid = model.trimmedName.isEmpty() || model.trimmedName.length > 255,
        )
        SettingsField(
            model.domain,
            stringResource(R.string.organization_email_restriction),
            !busy,
            KeyboardOptions(
                autoCorrectEnabled = false,
                keyboardType = KeyboardType.Uri,
                imeAction = ImeAction.Done,
            ),
            invalid = !model.domainIsValid,
        )
        if (model.domainIsValid) {
            SettingsNote(
                stringResource(R.string.organization_domain_footer),
                Modifier.padding(top = 8.dp),
            )
        } else {
            SettingsError(stringResource(R.string.organization_domain_invalid))
        }
    } else {
        SettingsLabel(stringResource(R.string.organization_name))
        Text(current.name, style = CapType.reading)
        SettingsLabel(stringResource(R.string.organization_email_restriction))
        SettingsNote(
            current.allowedEmailDomain ?: stringResource(R.string.organisation_unrestricted)
        )
    }
    SettingsLabel(stringResource(R.string.organization_custom_domain))
    Row(
        Modifier.fillMaxWidth().padding(vertical = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Icon(
            painterResource(
                if (current.customDomain != null && current.domainVerified) CapIcons.CheckCircle
                else CapIcons.Globe
            ),
            null,
            Modifier.size(22.dp),
        )
        Text(
            current.customDomain ?: stringResource(R.string.organization_no_custom_domain),
            Modifier.weight(1f),
            style = CapType.bodyText,
        )
        if (current.customDomain != null) {
            SettingsNote(
                stringResource(
                    if (current.domainVerified) R.string.organization_verified
                    else R.string.organization_pending
                )
            )
        }
    }
    CapHairline()
    SettingsNote(
        stringResource(
            if (model.canManage) R.string.organization_manage_on_web
            else R.string.organization_managers_only
        ),
        Modifier.padding(top = 12.dp),
    )
    SettingsLabel(stringResource(R.string.organization_id))
    SelectionContainer { SettingsNote(current.id) }
    model.error?.let {
        SettingsError(
            if (it == CapApiError.Forbidden) stringResource(R.string.organization_forbidden)
            else it.description
        )
    }
}
