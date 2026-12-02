package so.cap.mobile.features.settings

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.Settings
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
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.TextFieldState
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
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleResumeEffect
import kotlinx.coroutines.joinAll
import kotlinx.coroutines.launch
import kotlinx.serialization.Serializable
import so.cap.kit.CapUser
import so.cap.kit.Organization
import so.cap.mobile.BuildConfig
import so.cap.mobile.R
import so.cap.mobile.app.AppVersion
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.Avatar
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.capCardBackground
import so.cap.mobile.designsystem.monospacedDigit
import so.cap.mobile.designsystem.openInAppBrowser
import so.cap.mobile.designsystem.openInBrowser

@Serializable
enum class SettingsDestination {
    Profile,
    Organization,
    Notifications,
    Captions,
    DeleteAccount,
}

@Composable
fun SettingsScreen(
    session: SessionModel,
    version: AppVersion,
    signingOut: Boolean,
    onSignOut: () -> Unit,
    onOpen: (SettingsDestination) -> Unit,
) {
    var confirming by rememberSaveable { mutableStateOf(false) }
    val context = LocalContext.current
    val environment = LocalCapEnvironment.current
    LifecycleResumeEffect(session) {
        if (session.plan?.upgraded == false) session.refreshPlan()
        onPauseOrDispose {}
    }
    SettingsPage(
        title = stringResource(R.string.tab_settings),
        onRefresh = { joinAll(session.refreshBootstrap(), session.refreshPlan()) },
    ) {
        SettingsSection {
            ProfileRow(session.bootstrap?.user) { onOpen(SettingsDestination.Profile) }
            PlanRow(session)
            if (BuildConfig.WEB_UPGRADE && session.plan?.upgraded == false) {
                SettingsRow(
                    icon = R.drawable.ic_open_in_new,
                    label = stringResource(R.string.settings_upgrade),
                    detail = stringResource(R.string.settings_upgrade_detail),
                    onClick = { openInBrowser(context, environment.upgradeUrl) },
                    onClickLabel = stringResource(R.string.settings_upgrade_action),
                )
            }
        }
        OrganizationSection(session) { onOpen(SettingsDestination.Organization) }
        SettingsSection(title = stringResource(R.string.settings_app)) {
            SettingsRow(
                icon = R.drawable.ic_notifications,
                label = stringResource(R.string.settings_notifications),
                onClick = { onOpen(SettingsDestination.Notifications) },
            ) {
                SettingsChevron()
            }
            SettingsRow(
                icon = R.drawable.ic_closed_caption,
                label = stringResource(R.string.settings_captions),
                onClick = { onOpen(SettingsDestination.Captions) },
            ) {
                SettingsChevron()
            }
            SettingsRow(
                icon = R.drawable.ic_dashboard,
                label = stringResource(R.string.settings_dashboard),
                onClick = { openInBrowser(context, environment.dashboardUrl) },
                onClickLabel = stringResource(R.string.settings_dashboard_action),
            )
            SettingsRow(
                icon = R.drawable.ic_back_hand,
                label = stringResource(R.string.settings_permissions),
                onClick = { openAppSettings(context) },
            )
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
        SettingsSection(title = stringResource(R.string.settings_help_legal)) {
            SettingsRow(
                icon = R.drawable.ic_help,
                label = stringResource(R.string.settings_help),
                onClick = { openInAppBrowser(context, environment.supportUrl) },
            )
            SettingsRow(
                icon = R.drawable.ic_policy,
                label = stringResource(R.string.settings_privacy),
                onClick = { openInAppBrowser(context, environment.privacyUrl) },
            )
            SettingsRow(
                icon = R.drawable.ic_description,
                label = stringResource(R.string.settings_terms),
                onClick = { openInAppBrowser(context, environment.termsUrl) },
            )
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
        SettingsSection {
            SettingsRow(
                icon = R.drawable.ic_person_remove,
                label = stringResource(R.string.settings_delete_account),
                color = MaterialTheme.colorScheme.error,
                onClick = { onOpen(SettingsDestination.DeleteAccount) },
            ) {
                SettingsChevron()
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
private fun ProfileRow(user: CapUser?, onClick: () -> Unit) {
    Row(
        modifier =
            Modifier.fillMaxWidth()
                .clickable(role = Role.Button, onClick = onClick)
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
        SettingsChevron()
    }
}

private fun openAppSettings(context: Context) {
    try {
        context.startActivity(
            Intent(
                Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                Uri.fromParts("package", context.packageName, null),
            )
        )
    } catch (_: ActivityNotFoundException) {}
}

@Composable
private fun PlanRow(session: SessionModel) {
    val plan = session.plan
    SettingsRow(
        icon = R.drawable.ic_star,
        label = stringResource(R.string.settings_plan),
        modifier = Modifier.semantics(mergeDescendants = true) {},
        detail =
            if (plan?.upgraded == false) stringResource(R.string.settings_plan_free_detail)
            else null,
    ) {
        when {
            plan != null ->
                Text(
                    text =
                        stringResource(
                            if (plan.upgraded) R.string.settings_plan_pro
                            else R.string.settings_plan_free
                        ),
                    color =
                        if (plan.upgraded) MaterialTheme.colorScheme.primary
                        else MaterialTheme.colorScheme.onSurfaceVariant,
                    style = CapType.subheadline.copy(fontWeight = FontWeight.SemiBold),
                )
            session.planError != null ->
                TextButton(onClick = { session.refreshPlan() }) {
                    Text(stringResource(R.string.settings_retry))
                }
            else -> SettingsSpinner()
        }
    }
}

@Composable
private fun OrganizationSection(session: SessionModel, onOpenSettings: () -> Unit) {
    val organizations = session.bootstrap?.organizations.orEmpty()
    val active = session.bootstrap?.activeOrganization
    SettingsSection(title = stringResource(R.string.settings_organization)) {
        if (organizations.size > 1) {
            OrganizationPicker(session, organizations, active)
        } else if (active != null) {
            SettingsRow(
                icon = R.drawable.ic_domain,
                label = stringResource(R.string.settings_organization),
                modifier = Modifier.semantics(mergeDescendants = true) {},
            ) {
                SettingsValue(active.name)
            }
        }
        SettingsRow(
            icon = R.drawable.ic_tune,
            label = stringResource(R.string.settings_organization_settings),
            onClick = onOpenSettings,
            enabled = !session.isSwitchingOrganization,
        ) {
            SettingsChevron()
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
    onRefresh: (suspend () -> Unit)? = null,
    actions: @Composable RowScope.() -> Unit = {},
    content: @Composable ColumnScope.() -> Unit,
) {
    val scope = rememberCoroutineScope()
    var isRefreshing by remember { mutableStateOf(false) }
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
            PullToRefreshBox(
                isRefreshing = isRefreshing,
                onRefresh = {
                    val refresh = onRefresh ?: return@PullToRefreshBox
                    scope.launch {
                        isRefreshing = true
                        try {
                            refresh()
                        } finally {
                            isRefreshing = false
                        }
                    }
                },
                modifier = Modifier.fillMaxSize(),
                enabled = onRefresh != null,
            ) {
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
internal fun SettingsChevron() {
    Icon(
        painter = painterResource(R.drawable.ic_chevron_right),
        contentDescription = null,
        tint = MaterialTheme.colorScheme.onSurfaceVariant,
    )
}

@Composable
internal fun SettingsField(
    state: TextFieldState,
    label: String,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    keyboardOptions: KeyboardOptions = KeyboardOptions.Default,
) {
    val color =
        if (enabled) MaterialTheme.colorScheme.onSurface
        else MaterialTheme.colorScheme.onSurfaceVariant
    BasicTextField(
        state = state,
        modifier = modifier.fillMaxWidth().semantics { contentDescription = label },
        enabled = enabled,
        textStyle = CapType.body.copy(color = color),
        keyboardOptions = keyboardOptions,
        lineLimits = TextFieldLineLimits.SingleLine,
        cursorBrush = SolidColor(MaterialTheme.colorScheme.primary),
        decorator = { field ->
            Box(
                modifier =
                    Modifier.defaultMinSize(minHeight = 52.dp)
                        .padding(horizontal = 16.dp, vertical = 12.dp),
                contentAlignment = Alignment.CenterStart,
            ) {
                if (state.text.isEmpty()) {
                    Text(
                        text = label,
                        color = MaterialTheme.colorScheme.outline,
                        style = CapType.body,
                    )
                }
                field()
            }
        },
    )
}

@Composable
internal fun SettingsSaveAction(saving: Boolean, enabled: Boolean, onSave: () -> Unit) {
    if (saving) {
        Box(modifier = Modifier.padding(horizontal = 16.dp)) { SettingsSpinner() }
    } else {
        TextButton(onClick = onSave, enabled = enabled) {
            Text(stringResource(R.string.settings_save))
        }
    }
}

@Composable
internal fun SettingsSpinner() {
    CircularProgressIndicator(
        modifier = Modifier.size(20.dp).clearAndSetSemantics {},
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        strokeWidth = 2.dp,
    )
}
