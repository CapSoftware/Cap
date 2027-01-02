package so.cap.mobile.features.settings

import android.content.ActivityNotFoundException
import android.content.Context
import android.text.format.Formatter
import android.widget.Toast
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.scrollable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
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
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import so.cap.kit.CapApiError
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapChevron
import so.cap.mobile.designsystem.CapChoiceRow
import so.cap.mobile.designsystem.CapField
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapListGroup
import so.cap.mobile.designsystem.CapListRow
import so.cap.mobile.designsystem.CapMenu
import so.cap.mobile.designsystem.CapMenuItem
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapScreen
import so.cap.mobile.designsystem.CapSpinner
import so.cap.mobile.designsystem.CapSwitchRow
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.capIconSize
import so.cap.mobile.designsystem.dividerAfterLeading
import so.cap.mobile.designsystem.rememberCapHaptics
import so.cap.mobile.features.record.rememberOnline

internal val SettingsInset = 16.dp
private const val OPEN_ROW = 0.08f

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun SettingsPage(
    title: String,
    onBack: (() -> Unit)?,
    backLabel: String = stringResource(R.string.navigate_back),
    onRefresh: (suspend () -> Unit)? = null,
    offline: Boolean = false,
    content: @Composable ColumnScope.() -> Unit,
) {
    val scroll = rememberScrollState()
    val scope = rememberCoroutineScope()
    var refreshing by remember { mutableStateOf(false) }
    CenteredPage(scroll) {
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
            ) {
                Column(
                    Modifier.fillMaxSize().imePadding().verticalScroll(scroll).padding(padding)
                ) {
                    // Beside the list, which has no way back, the list already says it.
                    LastLoaded(offline && onBack != null)
                    Column(
                        Modifier.fillMaxWidth().padding(horizontal = CapTheme.compactMargin),
                        verticalArrangement = Arrangement.spacedBy(28.dp),
                        content = content,
                    )
                }
            }
        }
    }
}

@Composable
private fun LastLoaded(shown: Boolean) {
    AnimatedVisibility(
        shown,
        enter = expandVertically(CapMotion.smooth(IntSize(1, 1))) + fadeIn(CapMotion.fade()),
        exit = shrinkVertically(CapMotion.smooth(IntSize(1, 1))) + fadeOut(CapMotion.fade()),
    ) {
        SettingsNote(
            stringResource(R.string.settings_last_loaded),
            Modifier.fillMaxWidth()
                .padding(horizontal = CapTheme.compactMargin)
                .padding(bottom = 20.dp)
                .semantics { liveRegion = LiveRegionMode.Polite },
        )
    }
}

/** Whether the phone or Cap can't be reached, so a page can only show what was last loaded. */
@Composable
internal fun isOffline(vararg errors: CapApiError?): Boolean {
    val online by rememberOnline()
    return !online || CapApiError.Offline in errors
}

// On a wide window the title and the rows stay together in the middle, and the empty sides still
// scroll the page.
@Composable
private fun CenteredPage(scroll: ScrollState, content: @Composable () -> Unit) {
    Box(
        Modifier.fillMaxSize()
            .background(CapTheme.colors.canvas)
            .scrollable(scroll, Orientation.Vertical, reverseDirection = true),
        contentAlignment = Alignment.TopCenter,
    ) {
        Box(Modifier.widthIn(max = 680.dp)) { content() }
    }
}

@Composable
internal fun SettingsGroup(
    modifier: Modifier = Modifier,
    title: String? = null,
    note: String? = null,
    content: @Composable () -> Unit,
) {
    CapListGroup(modifier, title = title, footer = note, content = content)
}

@Composable
internal fun Modifier.settingsSelection(selected: Boolean): Modifier =
    if (selected) background(CapTheme.colors.link.copy(alpha = 0.1f)) else this

@Composable
internal fun SettingsRow(
    title: String,
    modifier: Modifier = Modifier,
    detail: String? = null,
    value: String? = null,
    selected: Boolean = false,
    leavesApp: Boolean = false,
    arrow: Boolean = !leavesApp,
    onClick: (() -> Unit)? = null,
) {
    CapListRow(
        title = title,
        modifier =
            modifier
                .settingsSelection(selected)
                .then(
                    if (onClick == null) Modifier.semantics(mergeDescendants = true) {}
                    else Modifier
                ),
        detail = detail,
        value = value,
        onClick = onClick,
        chevron = onClick != null && arrow,
        trailing = if (leavesApp) ({ LeavesApp() }) else null,
    )
}

// Icons sit inside a square with room around them. Without it they end on the line that switches,
// arrows and values end on.
private fun Modifier.reachingTheEdge(blank: Dp) = layout { measurable, constraints ->
    val icon = measurable.measure(constraints)
    layout(icon.width - blank.roundToPx(), icon.height) { icon.placeRelative(0, 0) }
}

@Composable
private fun LeavesApp() {
    Icon(
        painterResource(CapIcons.External),
        contentDescription = null,
        modifier = Modifier.reachingTheEdge(3.dp).size(capIconSize(18.dp)),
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
                    destructive -> colors.onCanvas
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
    enabled: Boolean = true,
    onChange: (Boolean) -> Unit,
) {
    CapSwitchRow(title, checked, onChange, modifier, detail = detail, enabled = enabled)
}

@Composable
internal fun SettingsOption(
    title: String,
    selected: Boolean,
    detail: String? = null,
    enabled: Boolean = true,
    leading: (@Composable () -> Unit)? = null,
    leadingWidth: Dp = 24.dp,
    onClick: () -> Unit,
) {
    CapChoiceRow(
        title,
        selected,
        onClick,
        detail = detail,
        enabled = enabled,
        leading = leading,
        leadingWidth = leadingWidth,
    )
}

// The menu hangs over the rows below, so the row it belongs to says so.
@Composable
private fun Modifier.markedWhile(open: Boolean): Modifier {
    val mark by
        animateColorAsState(
            CapTheme.colors.link.copy(alpha = if (open) OPEN_ROW else 0f),
            CapMotion.fade(),
            label = "row-mark",
        )
    return drawBehind { drawRect(mark) }
}

// A menu opens beside its anchor, so the anchor is as tall as the row and the row stays readable.
@Composable
private fun RowMenu(open: Boolean, onClose: () -> Unit, items: @Composable ColumnScope.() -> Unit) {
    Box(Modifier.fillMaxHeight()) { CapMenu(open, onClose, content = items) }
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
    Box(Modifier.fillMaxWidth().markedWhile(open)) {
        CapListRow(
            title = title,
            value = label(selected),
            enabled = rowEnabled,
            onClick = { open = true },
            chevron = false,
            trailing = { CapChevron(opensMenu = true) },
        )
        Box(Modifier.matchParentSize(), contentAlignment = Alignment.CenterEnd) {
            RowMenu(open, { open = false }) {
                options.forEach { option ->
                    CapMenuItem(
                        text = label(option),
                        detail = detail(option),
                        selected = option == selected,
                        enabled = enabled(option),
                        onClick = {
                            open = false
                            if (option != selected) haptics.detent()
                            onSelect(option)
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
    leading: @Composable () -> Unit,
    leadingWidth: Dp,
    items: @Composable ColumnScope.(close: () -> Unit) -> Unit,
) {
    var open by remember { mutableStateOf(false) }
    Box(Modifier.fillMaxWidth().dividerAfterLeading(leadingWidth).markedWhile(open)) {
        CapListRow(
            title = title,
            detail = detail,
            leading = leading,
            leadingWidth = leadingWidth,
            onClick = { open = true },
            chevron = false,
            trailing = {
                Icon(
                    painterResource(CapIcons.More),
                    contentDescription = null,
                    modifier = Modifier.reachingTheEdge(4.dp).size(capIconSize(24.dp)),
                    tint = CapTheme.colors.onCanvasSecondary,
                )
            },
        )
        Box(Modifier.matchParentSize(), contentAlignment = Alignment.CenterEnd) {
            RowMenu(open, { open = false }) { items { open = false } }
        }
    }
}

/**
 * A bordered box is something to type in. Everything that only tells is a [SettingsRow]. While it
 * is [locked] it can only be read and has no border, but nobody is cut off in the middle of a word.
 */
@Composable
internal fun SettingsField(
    label: String,
    state: TextFieldState,
    keyboardOptions: KeyboardOptions,
    placeholder: String? = null,
    note: String? = null,
    problem: String? = null,
    locked: Boolean = false,
    onCommit: () -> Unit = {},
) {
    val focus = LocalFocusManager.current
    val commit by rememberUpdatedState(onCommit)
    var editing by remember { mutableStateOf(false) }
    DisposableEffect(Unit) { onDispose { if (editing) commit() } }
    Column(Modifier.fillMaxWidth()) {
        Text(
            label,
            Modifier.padding(start = SettingsInset, end = SettingsInset, bottom = 8.dp)
                .clearAndSetSemantics {},
            style = CapType.secondary.copy(fontWeight = CapType.control.fontWeight),
            color = CapTheme.colors.onCanvasSecondary,
        )
        CapField(
            state = state,
            label = label,
            modifier =
                Modifier.onFocusChanged {
                    if (it.isFocused) editing = true
                    else if (editing) {
                        editing = false
                        commit()
                    }
                },
            showsLabel = false,
            placeholder = placeholder,
            problem = problem,
            enabled = !locked || editing,
            outlined = !locked || editing,
            keyboardOptions = keyboardOptions,
            onSubmit = { focus.clearFocus() },
        )
        if (note != null)
            Text(
                note,
                Modifier.padding(start = SettingsInset, end = SettingsInset, top = 8.dp),
                style = CapType.caption,
                color = CapTheme.colors.onCanvasSecondary,
            )
    }
}

@Composable
internal fun SettingsFields(content: @Composable ColumnScope.() -> Unit) {
    Column(
        Modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(20.dp),
        content = content,
    )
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
internal fun SettingsLead(
    title: String,
    detail: String,
    style: TextStyle = CapType.panelHeading,
) {
    Column(
        Modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Text(title, style = style, color = CapTheme.colors.onCanvas)
        SettingsNote(detail)
    }
}

@Composable
internal fun SettingsLoading() {
    Box(Modifier.fillMaxWidth().height(112.dp), contentAlignment = Alignment.Center) {
        CapSpinner()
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
internal fun SettingsFailure(title: String, error: CapApiError, onRetry: () -> Unit) {
    val online by rememberOnline()
    LoadWhenOnline(failed = true, online, onRetry)
    Column(Modifier.fillMaxWidth().padding(vertical = 6.dp)) {
        when {
            !online ->
                CapListRow(
                    stringResource(R.string.settings_offline),
                    detail = stringResource(R.string.settings_offline_detail),
                )
            error == CapApiError.Offline ->
                CapListRow(
                    stringResource(R.string.settings_offline),
                    detail = stringResource(R.string.settings_offline_check),
                )
            else -> CapListRow(title, detail = error.description)
        }
        if (online) SettingsAction(stringResource(R.string.settings_retry), onClick = onRetry)
    }
}

/** What [failed] without a network loads by itself once the phone has one again. */
@Composable
internal fun LoadWhenOnline(
    failed: Boolean,
    online: Boolean = rememberOnline().value,
    load: () -> Unit,
) {
    var missed by remember { mutableStateOf(!online) }
    val again by rememberUpdatedState(load)
    LaunchedEffect(online, failed) {
        if (!online) missed = true
        else if (missed && failed) {
            missed = false
            again()
        }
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
