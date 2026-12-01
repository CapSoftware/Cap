package so.cap.mobile.features.settings

import androidx.annotation.DrawableRes
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import so.cap.kit.CapUser
import so.cap.kit.Organization
import so.cap.mobile.R
import so.cap.mobile.app.AppVersion
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.Avatar
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.capCardBackground
import so.cap.mobile.designsystem.monospacedDigit

@Composable
fun SettingsScreen(
    session: SessionModel,
    version: AppVersion,
    signingOut: Boolean,
    onSignOut: () -> Unit,
) {
    var confirming by rememberSaveable { mutableStateOf(false) }
    SettingsPage(title = stringResource(R.string.tab_settings)) {
        SettingsSection { ProfileRow(session.bootstrap?.user) }
        OrganizationSection(session)
        SettingsSection(title = stringResource(R.string.settings_app)) {
            SettingsRow(
                icon = R.drawable.ic_info,
                label = stringResource(R.string.settings_version),
                modifier = Modifier.semantics(mergeDescendants = true) {},
            ) {
                Text(
                    text =
                        stringResource(
                            R.string.settings_version_value,
                            version.name,
                            version.build,
                        ),
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    style = CapType.body.monospacedDigit(),
                )
            }
        }
        SettingsSection {
            SettingsRow(
                icon = R.drawable.ic_logout,
                label = stringResource(R.string.settings_sign_out),
                color = MaterialTheme.colorScheme.error,
                onClick = { confirming = true },
                enabled = !signingOut,
            ) {
                if (signingOut) SettingsSpinner()
            }
        }
    }
    if (confirming) {
        AlertDialog(
            onDismissRequest = { confirming = false },
            title = { Text(stringResource(R.string.settings_sign_out_title)) },
            confirmButton = {
                TextButton(
                    onClick = {
                        confirming = false
                        onSignOut()
                    }
                ) {
                    Text(
                        text = stringResource(R.string.settings_sign_out),
                        color = MaterialTheme.colorScheme.error,
                    )
                }
            },
            dismissButton = {
                TextButton(onClick = { confirming = false }) {
                    Text(stringResource(R.string.settings_cancel))
                }
            },
        )
    }
}

@Composable
private fun ProfileRow(user: CapUser?) {
    Row(
        modifier =
            Modifier.fillMaxWidth()
                .semantics(mergeDescendants = true) {}
                .padding(horizontal = 16.dp, vertical = 18.dp),
        horizontalArrangement = Arrangement.spacedBy(14.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Avatar(name = user?.displayName.orEmpty(), imageUrl = user?.imageUrl, size = 56.dp)
        Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
            Text(
                text = user?.displayName ?: stringResource(R.string.settings_account_fallback),
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
                style = CapType.title3.copy(fontWeight = FontWeight.SemiBold),
            )
            Text(
                text = user?.email ?: " ",
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                style = CapType.subheadline,
            )
        }
    }
}

@Composable
private fun OrganizationSection(session: SessionModel) {
    val bootstrap = session.bootstrap ?: return
    val active = bootstrap.activeOrganization
    if (bootstrap.organizations.size <= 1 && active == null) return
    SettingsSection(title = stringResource(R.string.settings_organization)) {
        if (bootstrap.organizations.size > 1) {
            OrganizationPicker(session, bootstrap.organizations, active)
        } else if (active != null) {
            SettingsRow(
                icon = R.drawable.ic_domain,
                label = stringResource(R.string.settings_organization),
                modifier = Modifier.semantics(mergeDescendants = true) {},
            ) {
                SettingsValue(active.name)
            }
        }
    }
}

@Composable
private fun OrganizationPicker(
    session: SessionModel,
    organizations: List<Organization>,
    active: Organization?,
) {
    var expanded by rememberSaveable { mutableStateOf(false) }
    Box {
        SettingsRow(
            icon = R.drawable.ic_domain,
            label = stringResource(R.string.settings_active_organization),
            onClick = { expanded = true },
            onClickLabel = stringResource(R.string.organization_switch_action),
            enabled = !session.isSwitchingOrganization,
        ) {
            if (session.isSwitchingOrganization) {
                SettingsSpinner()
            } else {
                active?.let { SettingsValue(it.name) }
                Icon(
                    painter = painterResource(R.drawable.ic_unfold_more),
                    contentDescription = null,
                    tint = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
        DropdownMenu(expanded = expanded, onDismissRequest = { expanded = false }) {
            organizations.forEach { organization ->
                DropdownMenuItem(
                    text = { Text(organization.name) },
                    onClick = {
                        expanded = false
                        session.switchOrganization(organization)
                    },
                    trailingIcon =
                        if (organization.id == active?.id) {
                            {
                                Icon(
                                    painter = painterResource(R.drawable.ic_check),
                                    contentDescription =
                                        stringResource(R.string.organization_current),
                                )
                            }
                        } else {
                            null
                        },
                )
            }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun SettingsPage(
    title: String,
    onBack: (() -> Unit)? = null,
    actions: @Composable RowScope.() -> Unit = {},
    content: @Composable ColumnScope.() -> Unit,
) {
    Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        Column {
            TopAppBar(
                title = { Text(title) },
                navigationIcon = {
                    if (onBack != null) {
                        IconButton(onClick = onBack) {
                            Icon(
                                painter = painterResource(R.drawable.ic_arrow_back),
                                contentDescription = stringResource(R.string.navigate_back),
                            )
                        }
                    }
                },
                actions = actions,
            )
            Column(
                modifier =
                    Modifier.fillMaxSize()
                        .verticalScroll(rememberScrollState())
                        .padding(horizontal = CapTheme.spacing)
                        .padding(top = 8.dp, bottom = 24.dp),
                verticalArrangement = Arrangement.spacedBy(20.dp),
                content = content,
            )
        }
    }
}

@Composable
internal fun SettingsSection(
    title: String? = null,
    footer: String? = null,
    footerColor: Color = MaterialTheme.colorScheme.onSurfaceVariant,
    content: @Composable ColumnScope.() -> Unit,
) {
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        if (title != null) {
            Text(
                text = title,
                modifier = Modifier.padding(horizontal = 16.dp).semantics { heading() },
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                style = CapType.footnote.copy(fontWeight = FontWeight.SemiBold),
            )
        }
        Column(
            modifier =
                Modifier.fillMaxWidth()
                    .clip(RoundedCornerShape(CapTheme.cardRadius))
                    .capCardBackground(),
            content = content,
        )
        if (footer != null) {
            Text(
                text = footer,
                modifier = Modifier.padding(horizontal = 16.dp),
                color = footerColor,
                style = CapType.footnote,
            )
        }
    }
}

@Composable
internal fun SettingsRow(
    @DrawableRes icon: Int,
    label: String,
    modifier: Modifier = Modifier,
    detail: String? = null,
    color: Color = MaterialTheme.colorScheme.onSurface,
    onClick: (() -> Unit)? = null,
    onClickLabel: String? = null,
    enabled: Boolean = true,
    trailing: @Composable RowScope.() -> Unit = {},
) {
    val tint = if (enabled) color else color.copy(alpha = 0.38f)
    Row(
        modifier =
            Modifier.fillMaxWidth()
                .defaultMinSize(minHeight = 52.dp)
                .then(
                    if (onClick != null) {
                        Modifier.clickable(
                            enabled = enabled,
                            onClickLabel = onClickLabel,
                            role = Role.Button,
                            onClick = onClick,
                        )
                    } else {
                        Modifier
                    }
                )
                .then(modifier)
                .padding(horizontal = 16.dp, vertical = 12.dp),
        horizontalArrangement = Arrangement.spacedBy(14.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(painter = painterResource(icon), contentDescription = null, tint = tint)
        Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(text = label, color = tint, style = CapType.body)
            if (detail != null) {
                Text(
                    text = detail,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    style = CapType.caption,
                )
            }
        }
        trailing()
    }
}

@Composable
internal fun SettingsValue(text: String) {
    Text(
        text = text,
        modifier = Modifier.padding(start = 8.dp),
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
        style = CapType.body,
    )
}

@Composable
internal fun SettingsSpinner() {
    CircularProgressIndicator(
        modifier = Modifier.size(20.dp).clearAndSetSemantics {},
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        strokeWidth = 2.dp,
    )
}
