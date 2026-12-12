package so.cap.mobile.features.settings

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import so.cap.kit.CapApiError
import so.cap.kit.MemberRole
import so.cap.kit.OrganizationSettings
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.EmptyState
import so.cap.mobile.designsystem.ErrorText
import so.cap.mobile.designsystem.InkButton
import so.cap.mobile.designsystem.OrganizationIcon

@Composable
fun OrganizationSettingsScreen(session: SessionModel, onBack: () -> Unit) {
    val scope = rememberCoroutineScope()
    val model = remember(session) { OrganizationSettingsModel(session) }
    val forbidden = stringResource(R.string.organization_forbidden)
    val organizationUpdated = stringResource(R.string.organization_updated)
    val iconUpdated = stringResource(R.string.organization_icon_updated)
    val iconRemoved = stringResource(R.string.organization_icon_removed)

    LaunchedEffect(model, session.organizationId) { model.load() }

    val current = model.settings
    val domainIsValid = model.domainIsValid

    SettingsPage(
        title = stringResource(R.string.organization_title),
        onBack = onBack,
        onRefresh = { model.load() },
        actions = {
            if (current?.canManage == true) {
                SettingsSaveAction(
                    saving = model.isSaving,
                    enabled = model.canSave,
                    onSave = { model.save(organizationUpdated) },
                )
            }
        },
    ) {
        val failure = model.loadError
        when {
            current != null -> {
                IconBlock(current) { icon ->
                    ImagePickerControl(
                        title = stringResource(R.string.organization_icon),
                        hasImage = current.iconUrl != null,
                        isWorking = model.isUpdatingIcon,
                        toasts = session.toasts,
                        onPick = { image ->
                            model.changeIcon(
                                { session.api.updateOrganizationIcon(image) },
                                iconUpdated,
                            )
                        },
                        onRemove = {
                            model.changeIcon(
                                { session.api.removeOrganizationIcon() },
                                iconRemoved,
                            )
                        },
                        preview = icon,
                    )
                }
                SettingsSection(title = stringResource(R.string.organization_name)) {
                    SettingsField(
                        state = model.name,
                        label = stringResource(R.string.organization_name_placeholder),
                        enabled = current.canManage,
                        keyboardOptions =
                            KeyboardOptions(capitalization = KeyboardCapitalization.Words),
                    )
                }
                SettingsSection(
                    title = stringResource(R.string.organization_email_restriction),
                    footer =
                        stringResource(
                            if (domainIsValid) R.string.organization_domain_footer
                            else R.string.organization_domain_invalid
                        ),
                    footerColor =
                        if (domainIsValid) MaterialTheme.colorScheme.onSurfaceVariant
                        else MaterialTheme.colorScheme.error,
                ) {
                    SettingsField(
                        state = model.domain,
                        label = stringResource(R.string.organization_domain_placeholder),
                        enabled = current.canManage,
                        keyboardOptions =
                            KeyboardOptions(
                                capitalization = KeyboardCapitalization.None,
                                autoCorrectEnabled = false,
                                keyboardType = KeyboardType.Uri,
                            ),
                    )
                }
                SettingsSection(title = stringResource(R.string.organization_custom_domain)) {
                    CustomDomainRow(current)
                }
                SettingsSection(
                    footer =
                        stringResource(
                            if (current.canManage) R.string.organization_manage_on_web
                            else R.string.organization_managers_only
                        )
                ) {
                    Row(
                        modifier =
                            Modifier.fillMaxWidth()
                                .defaultMinSize(minHeight = 52.dp)
                                .padding(horizontal = 16.dp, vertical = 12.dp),
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text(
                            text = stringResource(R.string.organization_id),
                            modifier = Modifier.weight(1f),
                            style = CapType.body,
                        )
                        SelectionContainer {
                            Text(
                                text = current.id,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                style = CapType.footnote.copy(fontFamily = FontFamily.Monospace),
                            )
                        }
                    }
                }
                model.error?.let {
                    ErrorText(
                        if (it == CapApiError.Forbidden) forbidden else it.description,
                        modifier = Modifier.padding(horizontal = 16.dp),
                    )
                }
            }
            failure != null ->
                EmptyState(
                    icon = R.drawable.ic_warning,
                    title = stringResource(R.string.organization_unavailable),
                    modifier = Modifier.padding(top = 40.dp),
                    description = failure.description,
                    actions = {
                        InkButton(onClick = { scope.launch { model.load() } }) {
                            Text(stringResource(R.string.home_try_again))
                        }
                    },
                )
            else ->
                Box(
                    modifier = Modifier.fillMaxWidth().padding(top = 80.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    CircularProgressIndicator()
                }
        }
    }
}

@Composable
private fun IconBlock(
    settings: OrganizationSettings,
    picker: @Composable (icon: @Composable () -> Unit) -> Unit,
) {
    val icon: @Composable () -> Unit = {
        OrganizationIcon(name = settings.name, iconUrl = settings.iconUrl, size = 84.dp)
    }
    Column(
        modifier = Modifier.fillMaxWidth(),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        if (settings.canManage) picker(icon) else icon()
        Text(
            text =
                if (settings.role == MemberRole.MEMBER) {
                    stringResource(R.string.organization_role_member)
                } else {
                    stringResource(
                        R.string.organization_role_manager,
                        settings.role.displayName.lowercase(),
                    )
                },
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            style = CapType.footnote,
        )
    }
}

@Composable
private fun CustomDomainRow(settings: OrganizationSettings) {
    val customDomain = settings.customDomain
    Row(
        modifier =
            Modifier.fillMaxWidth()
                .defaultMinSize(minHeight = 52.dp)
                .semantics(mergeDescendants = true) {}
                .padding(horizontal = 16.dp, vertical = 12.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (customDomain == null) {
            Text(
                text = stringResource(R.string.organization_no_custom_domain),
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                style = CapType.body,
            )
            return@Row
        }
        Text(
            text = customDomain,
            modifier = Modifier.weight(1f),
            maxLines = 1,
            overflow = TextOverflow.MiddleEllipsis,
            style = CapType.body,
        )
        val color =
            if (settings.domainVerified) CapTheme.colors.success else CapTheme.colors.warning
        Icon(
            painter =
                painterResource(
                    if (settings.domainVerified) R.drawable.ic_verified else R.drawable.ic_schedule
                ),
            contentDescription = null,
            modifier = Modifier.size(18.dp),
            tint = color,
        )
        Text(
            text =
                stringResource(
                    if (settings.domainVerified) R.string.organization_verified
                    else R.string.organization_pending
                ),
            color = color,
            style = CapType.subheadline.copy(fontWeight = FontWeight.SemiBold),
        )
    }
}
