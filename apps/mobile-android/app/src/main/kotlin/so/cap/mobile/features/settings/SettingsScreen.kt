package so.cap.mobile.features.settings

import android.content.ActivityNotFoundException
import android.content.Intent
import android.net.Uri
import android.provider.Settings as AndroidSettings
import androidx.annotation.DrawableRes
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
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
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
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
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.LifecycleResumeEffect
import kotlinx.coroutines.launch
import so.cap.mobile.BuildConfig
import so.cap.mobile.R
import so.cap.mobile.app.AppVersion
import so.cap.mobile.app.Appearance
import so.cap.mobile.app.RecordingDefaults
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.SettingsPreferences
import so.cap.mobile.designsystem.Avatar
import so.cap.mobile.designsystem.CapHairline
import so.cap.mobile.designsystem.CapHairlineRow
import so.cap.mobile.designsystem.CapSwitch
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.capCardBackground
import so.cap.mobile.designsystem.openInAppBrowser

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
    val defaults by settings.recordingDefaults.collectAsState(initial = RecordingDefaults())
    val appearance by settings.appearance.collectAsState(initial = Appearance.System)
    val shareAnalytics by settings.shareUsageAnalytics.collectAsState(initial = false)
    var confirmSignOut by remember { mutableStateOf(false) }
    val context = LocalContext.current
    LifecycleResumeEffect(session) {
        if (session.plan?.upgraded == false || session.planError != null) session.refreshPlan()
        onPauseOrDispose {}
    }

    if (confirmSignOut) {
        AlertDialog(
            onDismissRequest = { confirmSignOut = false },
            title = { Text(stringResource(R.string.settings_sign_out_title)) },
            confirmButton = {
                TextButton(
                    onClick = {
                        confirmSignOut = false
                        onSignOut()
                    },
                    enabled = !signingOut,
                ) {
                    if (signingOut) SettingsSpinner()
                    else Text(stringResource(R.string.settings_sign_out))
                }
            },
            dismissButton = {
                TextButton(onClick = { confirmSignOut = false }, enabled = !signingOut) {
                    Text(stringResource(R.string.settings_cancel))
                }
            },
        )
    }

    Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        Box(Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing)) {
            Column(
                Modifier.fillMaxSize()
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = 24.dp)
                    .padding(top = 92.dp, bottom = 32.dp)
            ) {
                Text(
                    text = stringResource(R.string.settings_title),
                    modifier = Modifier.semantics { heading() },
                    color = MaterialTheme.colorScheme.onBackground,
                    style = CapType.screenTitle,
                )
                Spacer(Modifier.height(28.dp))
                SettingsProfileRow(session) { onOpen(SettingsDestination.Profile) }
                SettingsOrganisationRow(session) { onOpen(SettingsDestination.Organization) }

                SettingsDesignSection(stringResource(R.string.settings_recording_defaults)) {
                    SettingsValueRow(
                        label = stringResource(R.string.settings_quality),
                        value = "${defaults.quality}p",
                        onClick = { onOpen(SettingsDestination.RecordingDefaults) },
                    )
                    SettingsValueRow(
                        label = stringResource(R.string.settings_frames_a_second),
                        value = defaults.framesPerSecond.toString(),
                        onClick = { onOpen(SettingsDestination.RecordingDefaults) },
                    )
                    SettingsValueRow(
                        label = stringResource(R.string.settings_countdown),
                        value =
                            stringResource(
                                R.string.settings_countdown_seconds,
                                defaults.countdownSeconds,
                            ),
                        onClick = { onOpen(SettingsDestination.RecordingDefaults) },
                    )
                    SettingsSwitchRow(
                        label = stringResource(R.string.settings_camera_on),
                        checked = defaults.cameraOn,
                        onCheckedChange = settings::setRecordingCameraOn,
                    )
                    SettingsSwitchRow(
                        label = stringResource(R.string.settings_microphone_on),
                        checked = defaults.microphoneOn,
                        onCheckedChange = settings::setRecordingMicrophoneOn,
                        bottomHairline = true,
                    )
                }

                extraSections()

                SettingsDesignSection(stringResource(R.string.settings_appearance)) {
                    AppearanceRow(
                        selected = appearance,
                        onSelected = settings::setAppearance,
                    )
                    Text(
                        text = stringResource(R.string.settings_appearance_footer),
                        modifier = Modifier.padding(top = 10.dp, bottom = 2.dp),
                        color = CapTheme.colors.textSecondary,
                        style = CapType.small,
                    )
                }

                SettingsDesignSection(stringResource(R.string.settings_privacy_section)) {
                    SettingsDetailSwitchRow(
                        label = stringResource(R.string.settings_share_usage_analytics),
                        detail = stringResource(R.string.settings_share_usage_analytics_detail),
                        checked = shareAnalytics,
                        onCheckedChange = settings::setShareUsageAnalytics,
                    )
                }

                Spacer(Modifier.height(16.dp))
                CapHairline()
                Row(
                    Modifier.fillMaxWidth().defaultMinSize(minHeight = 60.dp).clickable(
                        enabled = !signingOut
                    ) {
                        confirmSignOut = true
                    },
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        text = stringResource(R.string.settings_sign_out),
                        color = MaterialTheme.colorScheme.onSurface,
                        style = CapType.rowTitle,
                    )
                }

                SettingsDesignSection(stringResource(R.string.settings_more)) {
                    KeptSettingsRows(
                        session = session,
                        onOpen = onOpen,
                        onOpenFolders = onOpenFolders,
                        onImportLoom = onImportLoom,
                    )
                }

                Spacer(Modifier.height(20.dp))
                Text(
                    text = stringResource(R.string.settings_version_footer, version.name),
                    color = CapTheme.colors.textSecondary,
                    style = CapType.small,
                )
            }
            IconButton(
                onClick = onClose,
                modifier = Modifier.align(Alignment.TopStart).padding(start = 12.dp, top = 12.dp),
            ) {
                Icon(
                    painter = painterResource(R.drawable.ic_cap_close),
                    contentDescription = stringResource(R.string.settings_close),
                )
            }
        }
    }
}

@Composable
private fun SettingsProfileRow(session: SessionModel, onClick: () -> Unit) {
    val user = session.bootstrap?.user
    val name = user?.displayName ?: stringResource(R.string.settings_account_fallback)
    Column {
        Row(
            Modifier.fillMaxWidth().defaultMinSize(minHeight = 88.dp).clickable(onClick = onClick),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Avatar(name = name, imageUrl = user?.imageUrl, size = 56.dp)
            Spacer(Modifier.width(16.dp))
            Column(Modifier.weight(1f)) {
                Text(
                    text = name,
                    color = MaterialTheme.colorScheme.onSurface,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    style = CapType.panelTitle,
                )
                Text(
                    text = user?.email ?: "",
                    color = CapTheme.colors.textSecondary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    style = CapType.metadata,
                )
            }
        }
        CapHairline()
    }
}

@Composable
private fun SettingsOrganisationRow(session: SessionModel, onClick: () -> Unit) {
    val active = session.bootstrap?.organizations?.firstOrNull { it.id == session.organizationId }
    Row(
        Modifier.fillMaxWidth().defaultMinSize(minHeight = 64.dp).clickable(onClick = onClick),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text = stringResource(R.string.organisation_title),
            color = MaterialTheme.colorScheme.onSurface,
            style = CapType.body.copy(fontWeight = FontWeight.Medium),
        )
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(
                text = active?.name ?: stringResource(R.string.organization_fallback),
                color = MaterialTheme.colorScheme.onSurface,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                style = CapType.rowTitle,
            )
            Spacer(Modifier.width(6.dp))
            Icon(
                painter = painterResource(R.drawable.ic_cap_chevron_right),
                contentDescription = null,
                modifier = Modifier.size(18.dp),
                tint = CapTheme.colors.textSecondary,
            )
        }
    }
}

@Composable
internal fun SettingsDesignSection(title: String, content: @Composable ColumnScope.() -> Unit) {
    Column(Modifier.padding(top = 28.dp)) {
        Text(
            text = title,
            modifier = Modifier.padding(bottom = 8.dp).semantics { heading() },
            color = CapTheme.colors.textSecondary,
            style = CapType.small.copy(fontWeight = FontWeight.Medium),
        )
        content()
    }
}

@Composable
private fun SettingsValueRow(label: String, value: String, onClick: () -> Unit) {
    CapHairlineRow(topHairline = true) {
        Row(
            Modifier.fillMaxWidth().clickable(onClick = onClick),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text = label,
                color = MaterialTheme.colorScheme.onSurface,
                style = CapType.body.copy(fontWeight = FontWeight.Medium),
            )
            Text(
                text = value,
                color = MaterialTheme.colorScheme.onSurface,
                style = CapType.pickerNumber.copy(fontSize = 24.sp, lineHeight = 28.sp),
            )
        }
    }
}

@Composable
private fun SettingsSwitchRow(
    label: String,
    checked: Boolean,
    onCheckedChange: (Boolean) -> Unit,
    bottomHairline: Boolean = false,
) {
    CapHairlineRow(topHairline = true, bottomHairline = bottomHairline) {
        Text(
            text = label,
            modifier = Modifier.weight(1f),
            color = MaterialTheme.colorScheme.onSurface,
            style = CapType.body.copy(fontWeight = FontWeight.Medium),
        )
        CapSwitch(checked = checked, onCheckedChange = onCheckedChange, contentDescription = label)
    }
}

@Composable
private fun SettingsDetailSwitchRow(
    label: String,
    detail: String,
    checked: Boolean,
    onCheckedChange: (Boolean) -> Unit,
) {
    CapHairlineRow(minHeight = 76.dp, topHairline = true, bottomHairline = true) {
        Column(Modifier.weight(1f)) {
            Text(
                text = label,
                color = MaterialTheme.colorScheme.onSurface,
                style = CapType.body.copy(fontWeight = FontWeight.Medium),
            )
            Text(text = detail, color = CapTheme.colors.textSecondary, style = CapType.metadata)
        }
        CapSwitch(checked = checked, onCheckedChange = onCheckedChange, contentDescription = label)
    }
}

@Composable
private fun AppearanceRow(selected: Appearance, onSelected: (Appearance) -> Unit) {
    val choices =
        listOf(
            Appearance.System to stringResource(R.string.settings_appearance_system),
            Appearance.Light to stringResource(R.string.settings_appearance_light),
            Appearance.Dark to stringResource(R.string.settings_appearance_dark),
        )
    CapHairlineRow(topHairline = true, bottomHairline = true) {
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(30.dp)) {
            choices.forEach { (choice, label) ->
                val isSelected = choice == selected
                Text(
                    text = label,
                    modifier =
                        Modifier.defaultMinSize(minHeight = 44.dp)
                            .selectable(
                                selected = isSelected,
                                onClick = { onSelected(choice) },
                                role = Role.RadioButton,
                            )
                            .padding(vertical = 10.dp),
                    color =
                        if (isSelected) MaterialTheme.colorScheme.onSurface
                        else CapTheme.colors.textSecondary,
                    style =
                        CapType.body.copy(
                            fontWeight = if (isSelected) FontWeight.SemiBold else FontWeight.Normal
                        ),
                )
            }
        }
    }
}

@Composable
private fun KeptSettingsRows(
    session: SessionModel,
    onOpen: (SettingsDestination) -> Unit,
    onOpenFolders: () -> Unit,
    onImportLoom: () -> Unit,
    extraSections: @Composable ColumnScope.() -> Unit = {},
) {
    val context = LocalContext.current
    val environment = LocalCapEnvironment.current
    val upgraded = session.plan?.upgraded
    QuietRow(
        label = stringResource(R.string.settings_plan),
        value =
            if (upgraded == null) ""
            else if (upgraded) stringResource(R.string.settings_plan_pro)
            else stringResource(R.string.settings_plan_free),
        trailing = {
            when {
                upgraded != null -> Unit
                session.planError != null ->
                    TextButton(onClick = { session.refreshPlan() }) {
                        Text(stringResource(R.string.settings_retry))
                    }
                else -> SettingsSpinner()
            }
        },
    )
    if (BuildConfig.WEB_UPGRADE && upgraded == false) {
        QuietRow(
            label = stringResource(R.string.settings_upgrade),
            onClick = { openInAppBrowser(context, environment.upgradeUrl) },
        )
    }
    QuietRow(
        label = stringResource(R.string.settings_folders),
        onClickLabel = stringResource(R.string.settings_folders_action),
        onClick = onOpenFolders,
    )
    QuietRow(
        label = stringResource(R.string.settings_import_loom),
        onClickLabel = stringResource(R.string.settings_import_loom_action),
        onClick = onImportLoom,
    )
    QuietRow(
        label = stringResource(R.string.settings_notifications),
        onClick = { onOpen(SettingsDestination.Notifications) },
    )
    QuietRow(
        label = stringResource(R.string.settings_analytics),
        onClick = { onOpen(SettingsDestination.Analytics) },
    )
    QuietRow(
        label = stringResource(R.string.settings_dashboard),
        onClick = { openInAppBrowser(context, environment.dashboardUrl) },
    )
    QuietRow(
        label = stringResource(R.string.settings_permissions),
        onClick = {
            val intent =
                Intent(
                    AndroidSettings.ACTION_APPLICATION_DETAILS_SETTINGS,
                    Uri.fromParts("package", context.packageName, null),
                )
            try {
                context.startActivity(intent)
            } catch (_: ActivityNotFoundException) {}
        },
    )
    QuietRow(
        label = stringResource(R.string.settings_help),
        onClick = { openInAppBrowser(context, environment.supportUrl) },
    )
    QuietRow(
        label = stringResource(R.string.settings_privacy),
        onClick = { openInAppBrowser(context, environment.privacyUrl) },
    )
    QuietRow(
        label = stringResource(R.string.settings_terms),
        onClick = { openInAppBrowser(context, environment.termsUrl) },
    )
    QuietRow(
        label = stringResource(R.string.settings_delete_account),
        color = MaterialTheme.colorScheme.error,
        onClick = { onOpen(SettingsDestination.DeleteAccount) },
    )
}

@Composable
private fun QuietRow(
    label: String,
    modifier: Modifier = Modifier,
    value: String? = null,
    color: Color = MaterialTheme.colorScheme.onSurface,
    onClickLabel: String? = null,
    onClick: (() -> Unit)? = null,
    trailing: @Composable RowScope.() -> Unit = {},
) {
    CapHairlineRow(minHeight = 52.dp, topHairline = true) {
        Row(
            modifier =
                Modifier.fillMaxWidth()
                    .then(
                        if (onClick != null) {
                            Modifier.clickable(onClickLabel = onClickLabel, onClick = onClick)
                        } else Modifier
                    )
                    .then(modifier),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text = label,
                color = color,
                style = CapType.body.copy(fontWeight = FontWeight.Medium),
            )
            Row(verticalAlignment = Alignment.CenterVertically) {
                if (value != null) {
                    Text(text = value, color = CapTheme.colors.textSecondary, style = CapType.body)
                    Spacer(Modifier.width(8.dp))
                }
                trailing()
                if (onClick != null) {
                    Icon(
                        painter = painterResource(R.drawable.ic_cap_chevron_right),
                        contentDescription = null,
                        modifier = Modifier.size(18.dp),
                        tint = CapTheme.colors.textSecondary,
                    )
                }
            }
        }
    }
}

@Composable
internal fun DesignedSettingsPage(
    title: String,
    description: String,
    onBack: () -> Unit,
    content: @Composable ColumnScope.() -> Unit,
) {
    Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        Box(Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing)) {
            Column(
                Modifier.fillMaxSize()
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = 24.dp)
                    .padding(top = 92.dp, bottom = 32.dp)
            ) {
                Text(
                    text = title,
                    modifier = Modifier.semantics { heading() },
                    color = MaterialTheme.colorScheme.onBackground,
                    style = CapType.screenTitle,
                )
                Spacer(Modifier.height(10.dp))
                Text(
                    text = description,
                    color = CapTheme.colors.textSecondary,
                    style = CapType.body,
                )
                Spacer(Modifier.height(28.dp))
                content()
            }
            IconButton(
                onClick = onBack,
                modifier = Modifier.align(Alignment.TopStart).padding(start = 12.dp, top = 12.dp),
            ) {
                Icon(
                    painter = painterResource(R.drawable.ic_chevron_left),
                    contentDescription = stringResource(R.string.navigate_back),
                )
            }
        }
    }
}

@Composable
internal fun SettingsDetailSwitchLine(
    label: String,
    checked: Boolean,
    onCheckedChange: (Boolean) -> Unit,
    bottomHairline: Boolean = true,
) {
    CapHairlineRow(minHeight = 64.dp, topHairline = true, bottomHairline = bottomHairline) {
        Text(
            text = label,
            modifier = Modifier.weight(1f),
            color = MaterialTheme.colorScheme.onSurface,
            style = CapType.body.copy(fontWeight = FontWeight.Medium),
        )
        CapSwitch(checked = checked, onCheckedChange = onCheckedChange, contentDescription = label)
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
