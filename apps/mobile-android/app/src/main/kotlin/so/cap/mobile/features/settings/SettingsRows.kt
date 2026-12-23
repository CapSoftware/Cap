package so.cap.mobile.features.settings

import android.content.ActivityNotFoundException
import android.content.Context
import android.text.format.Formatter
import android.widget.Toast
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapButtonStyle
import so.cap.mobile.designsystem.CapChevron
import so.cap.mobile.designsystem.CapChoiceRow
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapListGroup
import so.cap.mobile.designsystem.CapListRow
import so.cap.mobile.designsystem.CapMenu
import so.cap.mobile.designsystem.CapMenuItem
import so.cap.mobile.designsystem.CapScreen
import so.cap.mobile.designsystem.CapSheet
import so.cap.mobile.designsystem.CapSpinner
import so.cap.mobile.designsystem.CapSwitchRow
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.rememberCapHaptics

internal val SettingsInset = 16.dp

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun SettingsPage(
    title: String,
    onBack: (() -> Unit)?,
    backLabel: String = stringResource(R.string.navigate_back),
    onRefresh: (suspend () -> Unit)? = null,
    content: @Composable ColumnScope.() -> Unit,
) {
    val scroll = rememberScrollState()
    val scope = rememberCoroutineScope()
    var refreshing by remember { mutableStateOf(false) }
    CapScreen(
        title = title,
        onBack = onBack,
        backLabel = backLabel,
        large = true,
        scrollState = scroll,
    ) { padding ->
        PullToRefreshBox(
            isRefreshing = refreshing,
            enabled = onRefresh != null,
            onRefresh = {
                if (onRefresh != null && !refreshing) {
                    refreshing = true
                    scope.launch {
                        try {
                            onRefresh()
                        } finally {
                            refreshing = false
                        }
                    }
                }
            },
            modifier = Modifier.fillMaxSize(),
            contentAlignment = Alignment.TopCenter,
        ) {
            Column(
                Modifier.fillMaxSize().imePadding().verticalScroll(scroll).padding(padding),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                Column(
                    Modifier.widthIn(max = 640.dp)
                        .fillMaxWidth()
                        .padding(horizontal = SettingsInset),
                    verticalArrangement = Arrangement.spacedBy(28.dp),
                    content = content,
                )
            }
        }
    }
}

@Composable
internal fun SettingsGroup(
    title: String? = null,
    note: String? = null,
    content: @Composable () -> Unit,
) {
    CapListGroup(title = title, footer = note, content = content)
}

@Composable
internal fun Modifier.settingsSelection(selected: Boolean): Modifier =
    if (selected) background(CapTheme.colors.link.copy(alpha = 0.1f)) else this

@Composable
internal fun RowChevron() {
    CapChevron()
}

@Composable
internal fun SettingsRow(
    title: String,
    modifier: Modifier = Modifier,
    detail: String? = null,
    value: String? = null,
    selected: Boolean = false,
    leading: (@Composable () -> Unit)? = null,
    leavesApp: Boolean = false,
    onClick: (() -> Unit)? = null,
) {
    CapListRow(
        title = title,
        modifier = modifier.settingsSelection(selected),
        detail = detail,
        value = value,
        onClick = onClick,
        chevron = onClick != null && !leavesApp,
        leading = leading,
        trailing = if (leavesApp) ({ LeavesApp() }) else null,
    )
}

@Composable
private fun LeavesApp() {
    Icon(
        painterResource(CapIcons.External),
        contentDescription = null,
        modifier = Modifier.size(18.dp),
        tint = CapTheme.colors.mutedControl,
    )
}

@Composable
internal fun SettingsAction(
    title: String,
    destructive: Boolean = false,
    enabled: Boolean = true,
    onClick: () -> Unit,
) {
    val colors = CapTheme.colors
    Row(
        Modifier.fillMaxWidth()
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
            .defaultMinSize(minHeight = 56.dp)
            .padding(horizontal = SettingsInset, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            title,
            style = CapType.control,
            color =
                when {
                    !enabled -> colors.onCanvasSecondary
                    destructive -> MaterialTheme.colorScheme.error
                    else -> colors.link
                },
        )
    }
}

@Composable
internal fun SettingsSwitch(
    title: String,
    checked: Boolean,
    modifier: Modifier = Modifier,
    detail: String? = null,
    onChange: (Boolean) -> Unit,
) {
    CapSwitchRow(title, checked, onChange, modifier, detail = detail)
}

@Composable
internal fun SettingsOption(
    title: String,
    selected: Boolean,
    detail: String? = null,
    leading: (@Composable () -> Unit)? = null,
    onClick: () -> Unit,
) {
    CapChoiceRow(title, selected, onClick, detail = detail, leading = leading)
}

@Composable
internal fun <T> SettingsChoice(
    title: String,
    options: List<T>,
    selected: T,
    label: @Composable (T) -> String,
    detail: @Composable (T) -> String? = { null },
    enabled: (T) -> Boolean = { true },
    rowEnabled: Boolean = true,
    onSelect: (T) -> Unit,
) {
    val haptics = rememberCapHaptics()
    var open by remember { mutableStateOf(false) }
    Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.CenterEnd) {
        CapListRow(
            title = title,
            value = label(selected),
            enabled = rowEnabled,
            onClick = { open = true },
            chevron = false,
            trailing = {
                Icon(
                    painterResource(CapIcons.ChevronDown),
                    contentDescription = null,
                    modifier = Modifier.size(20.dp),
                    tint = CapTheme.colors.mutedControl,
                )
            },
        )
        Box {
            CapMenu(open, { open = false }) {
                options.forEach { option ->
                    CapMenuItem(
                        text = label(option),
                        detail = detail(option),
                        selected = option == selected,
                        enabled = enabled(option),
                        onClick = {
                            open = false
                            if (option != selected) {
                                haptics.detent()
                                onSelect(option)
                            }
                        },
                    )
                }
            }
        }
    }
}

@Composable
internal fun SettingsActionsRow(
    title: String,
    detail: String,
    items: @Composable ColumnScope.(close: () -> Unit) -> Unit,
) {
    var open by remember { mutableStateOf(false) }
    Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.CenterEnd) {
        CapListRow(
            title = title,
            detail = detail,
            onClick = { open = true },
            chevron = false,
            trailing = {
                Icon(
                    painterResource(CapIcons.More),
                    contentDescription = null,
                    modifier = Modifier.size(20.dp),
                    tint = CapTheme.colors.mutedControl,
                )
            },
        )
        Box { SettingsMenu(open, { open = false }) { items { open = false } } }
    }
}

@Composable
internal fun SettingsMenu(
    open: Boolean,
    onDismiss: () -> Unit,
    content: @Composable ColumnScope.() -> Unit,
) {
    CapMenu(open, onDismiss, content = content)
}

@Composable
internal fun SettingsMenuItem(
    text: String,
    destructive: Boolean = false,
    onClick: () -> Unit,
) {
    if (!destructive) {
        CapMenuItem(text, onClick)
        return
    }
    Row(
        Modifier.fillMaxWidth()
            .clickable(role = Role.Button, onClick = onClick)
            .defaultMinSize(minHeight = CapTheme.touchTarget)
            .padding(horizontal = 16.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(text, color = MaterialTheme.colorScheme.error, style = CapType.control)
    }
}

@Composable
internal fun SettingsText(
    title: String,
    state: TextFieldState,
    keyboardOptions: KeyboardOptions,
    hint: String? = null,
    onCommit: () -> Unit,
) {
    val colors = CapTheme.colors
    val focus = LocalFocusManager.current
    val interactions = remember { MutableInteractionSource() }
    val focused by interactions.collectIsFocusedAsState()
    val commit by rememberUpdatedState(onCommit)
    var editing by remember { mutableStateOf(false) }
    LaunchedEffect(focused) {
        if (focused) editing = true
        else if (editing) {
            editing = false
            commit()
        }
    }
    DisposableEffect(Unit) { onDispose { if (editing) commit() } }
    StackedRow(title) {
        BasicTextField(
            state = state,
            modifier = Modifier.fillMaxWidth().semantics { contentDescription = title },
            textStyle = CapType.reading.copy(color = colors.onCanvas),
            keyboardOptions = keyboardOptions,
            onKeyboardAction = { focus.clearFocus() },
            lineLimits = TextFieldLineLimits.SingleLine,
            interactionSource = interactions,
            cursorBrush = SolidColor(colors.link),
            decorator = { field ->
                Box(contentAlignment = Alignment.CenterStart) {
                    if (state.text.isEmpty() && hint != null)
                        Text(
                            hint,
                            Modifier.clearAndSetSemantics {},
                            style = CapType.reading,
                            color = colors.onCanvasSecondary,
                        )
                    field()
                }
            },
        )
    }
}

@Composable
internal fun SettingsFact(title: String, value: String, state: String? = null) {
    StackedRow(title) {
        Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            SelectionContainer(Modifier.weight(1f)) {
                Text(value, style = CapType.reading, color = CapTheme.colors.onCanvas)
            }
            if (state != null)
                Text(
                    state,
                    style = CapType.bodyText,
                    color = CapTheme.colors.onCanvasSecondary,
                )
        }
    }
}

@Composable
private fun StackedRow(title: String, content: @Composable () -> Unit) {
    Column(
        Modifier.fillMaxWidth()
            .defaultMinSize(minHeight = 64.dp)
            .padding(horizontal = SettingsInset, vertical = 10.dp),
        verticalArrangement = Arrangement.spacedBy(2.dp, Alignment.CenterVertically),
    ) {
        Text(title, style = CapType.secondary, color = CapTheme.colors.onCanvasSecondary)
        content()
    }
}

@Composable
internal fun SettingsNote(text: String, modifier: Modifier = Modifier) {
    Text(
        text,
        modifier,
        color = CapTheme.colors.onCanvasSecondary,
        style = CapType.bodyText,
    )
}

@Composable
internal fun SettingsLead(title: String, detail: String) {
    Column(
        Modifier.fillMaxWidth().padding(horizontal = SettingsInset),
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Text(title, style = CapType.mediaTime, color = CapTheme.colors.onCanvas)
        SettingsNote(detail)
    }
}

@Composable
internal fun SettingsSheet(
    title: String,
    onDismiss: () -> Unit,
    content: @Composable ColumnScope.() -> Unit,
) {
    CapSheet(onDismiss, title, closeLabel = null) {
        Column(verticalArrangement = Arrangement.spacedBy(24.dp), content = content)
    }
}

@Composable
internal fun SettingsSheetActions(
    keep: String,
    onKeep: () -> Unit,
    act: String,
    onAct: () -> Unit,
) {
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        CapButton(keep, onKeep, Modifier.fillMaxWidth())
        CapButton(act, onAct, Modifier.fillMaxWidth(), style = CapButtonStyle.Destructive)
    }
}

@Composable
internal fun SettingsLoading(rows: Int = 1) {
    val block = CapTheme.colors.hairline
    Column(Modifier.fillMaxWidth()) {
        repeat(rows) {
            Box(
                Modifier.fillMaxWidth().height(56.dp).padding(horizontal = SettingsInset),
                contentAlignment = Alignment.CenterStart,
            ) {
                Box(
                    Modifier.fillMaxWidth(if (it % 2 == 0) 0.46f else 0.34f)
                        .height(12.dp)
                        .background(block, CircleShape)
                )
            }
        }
    }
}

@Composable
internal fun SettingsBusy(title: String) {
    Column(
        Modifier.fillMaxSize().background(CapTheme.colors.canvas).padding(24.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp, Alignment.CenterVertically),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        CapSpinner()
        Text(title, style = CapType.control, color = CapTheme.colors.onCanvas)
    }
}

@Composable
internal fun SettingsFailure(title: String, detail: String, onRetry: () -> Unit) {
    Column(Modifier.fillMaxWidth().padding(vertical = 6.dp)) {
        CapListRow(title, detail = detail)
        SettingsAction(stringResource(R.string.settings_retry), onClick = onRetry)
    }
}

@Composable
internal fun rememberFileSize(): (Long) -> String {
    val context = LocalContext.current
    return remember(context) { { Formatter.formatShortFileSize(context, it) } }
}

@Composable internal fun fileSize(bytes: Long): String = rememberFileSize()(bytes)

internal fun openSystemSettings(context: Context, open: (Context) -> Unit) {
    try {
        open(context)
    } catch (_: ActivityNotFoundException) {
        Toast.makeText(context, R.string.settings_android_unavailable, Toast.LENGTH_LONG).show()
    }
}
