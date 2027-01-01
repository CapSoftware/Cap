package so.cap.mobile.features.settings

import android.content.ActivityNotFoundException
import android.content.Context
import android.widget.Toast
import androidx.annotation.DrawableRes
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.SheetValue
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.material3.rememberBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.dialog
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.launch
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapHairline
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapPanelScaffold
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapSwitchTrack
import so.cap.mobile.designsystem.CapTextAction
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapTopBar
import so.cap.mobile.designsystem.CapType

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun SettingsPage(
    title: String,
    onBack: () -> Unit,
    backLabel: String = stringResource(R.string.navigate_back),
    onRefresh: (suspend () -> Unit)? = null,
    footer: (@Composable () -> Unit)? = null,
    content: @Composable ColumnScope.() -> Unit,
) {
    val scope = rememberCoroutineScope()
    var refreshing by remember { mutableStateOf(false) }
    Surface(Modifier.fillMaxSize(), color = CapTheme.colors.canvas) {
        BoxWithConstraints(
            Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing),
            contentAlignment = Alignment.TopCenter,
        ) {
            val inlineHeader = maxHeight < 260.dp
            val header: @Composable () -> Unit = {
                CapTopBar(
                    title = title,
                    navigation = {
                        CapIconButton(R.drawable.ic_cap_back, backLabel, onBack)
                    },
                )
            }
            Column(Modifier.widthIn(max = 600.dp).fillMaxSize()) {
                if (!inlineHeader) header()
                PullToRefreshBox(
                    isRefreshing = refreshing,
                    enabled = onRefresh != null,
                    onRefresh = {
                        val refresh = onRefresh ?: return@PullToRefreshBox
                        if (!refreshing)
                            scope.launch {
                                refreshing = true
                                try {
                                    refresh()
                                } finally {
                                    refreshing = false
                                }
                            }
                    },
                    modifier = Modifier.fillMaxWidth().weight(1f),
                ) {
                    BoxWithConstraints(Modifier.fillMaxSize()) {
                        Column(
                            Modifier.fillMaxWidth()
                                .verticalScroll(rememberScrollState())
                                .heightIn(min = maxHeight)
                                .padding(bottom = 16.dp),
                            verticalArrangement = Arrangement.SpaceBetween,
                        ) {
                            Column(Modifier.fillMaxWidth()) {
                                if (inlineHeader) header()
                                Column(
                                    Modifier.fillMaxWidth()
                                        .padding(horizontal = CapTheme.compactMargin),
                                    content = content,
                                )
                            }
                            if (footer != null) {
                                Column(
                                    Modifier.fillMaxWidth()
                                        .padding(horizontal = CapTheme.compactMargin)
                                        .padding(top = 28.dp),
                                    verticalArrangement = Arrangement.spacedBy(8.dp),
                                ) {
                                    footer()
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun SettingsSheet(
    title: String,
    onDismiss: () -> Unit,
    content: @Composable ColumnScope.() -> Unit,
) {
    ModalBottomSheet(
        onDismissRequest = onDismiss,
        containerColor = CapTheme.colors.canvas,
        shape = RoundedCornerShape(topStart = CapTheme.sheetRadius, topEnd = CapTheme.sheetRadius),
        dragHandle = null,
        sheetState =
            rememberBottomSheetState(
                SheetValue.Hidden,
                setOf(SheetValue.Hidden, SheetValue.Expanded),
            ),
    ) {
        CapPanelScaffold(
            title = title,
            onDone = onDismiss,
            doneLabel = stringResource(R.string.settings_cancel),
            modifier =
                Modifier.fillMaxWidth()
                    .semantics { dialog() }
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = CapTheme.compactMargin, vertical = 12.dp),
        ) {
            Column(
                Modifier.fillMaxWidth().padding(top = 12.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
                content = content,
            )
        }
    }
}

@Composable
internal fun SettingsHeading(title: String) {
    Text(
        title,
        Modifier.padding(top = 18.dp, bottom = 10.dp).semantics { heading() },
        style = CapType.section,
    )
}

@Composable
internal fun SettingsLabel(title: String) {
    Text(
        title,
        Modifier.padding(top = 16.dp, bottom = 8.dp).semantics { heading() },
        color = CapTheme.colors.onCanvasSecondary,
        style = CapType.control.copy(fontSize = 15.sp),
    )
}

@Composable
internal fun SettingsNote(text: String, modifier: Modifier = Modifier) {
    Text(
        text,
        modifier,
        color = CapTheme.colors.onCanvasSecondary,
        style = CapType.secondary.copy(fontSize = 15.sp, lineHeight = 21.sp),
    )
}

@Composable
internal fun SettingsLink(
    label: String,
    @DrawableRes icon: Int? = null,
    detail: String? = null,
    external: Boolean = false,
    enabled: Boolean = true,
    actionLabel: String? = null,
    destructive: Boolean = false,
    onClick: () -> Unit,
) {
    val color =
        when {
            !enabled -> CapTheme.colors.onCanvasSecondary
            destructive -> MaterialTheme.colorScheme.error
            else -> CapTheme.colors.onCanvas
        }
    SettingsLine(
        label,
        detail,
        icon,
        color,
        Modifier.clickable(
            enabled = enabled,
            role = Role.Button,
            onClickLabel = actionLabel,
            onClick = onClick,
        ),
    ) {
        Icon(
            painterResource(
                if (external) R.drawable.ic_open_in_new else R.drawable.ic_cap_chevron_right
            ),
            null,
            Modifier.size(if (external) 18.dp else 20.dp),
            tint = CapTheme.colors.onCanvasSecondary,
        )
    }
}

@Composable
internal fun SettingsToggle(
    label: String,
    checked: Boolean,
    modifier: Modifier = Modifier,
    detail: String? = null,
    @DrawableRes icon: Int? = null,
    onChange: (Boolean) -> Unit,
) {
    SettingsLine(
        label,
        detail,
        icon,
        CapTheme.colors.onCanvas,
        modifier.toggleable(value = checked, role = Role.Switch, onValueChange = onChange),
    ) {
        CapSwitchTrack(checked)
    }
}

@Composable
private fun SettingsLine(
    label: String,
    detail: String?,
    @DrawableRes icon: Int?,
    color: Color,
    modifier: Modifier,
    trailing: @Composable () -> Unit,
) {
    Row(
        modifier
            .fillMaxWidth()
            .heightIn(min = if (detail == null) 58.dp else 76.dp)
            .padding(vertical = 10.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (icon != null) Icon(painterResource(icon), null, Modifier.size(22.dp), tint = color)
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
            Text(
                label,
                color = color,
                style = CapType.control.copy(fontSize = 17.sp, lineHeight = 23.sp),
            )
            if (detail != null) SettingsNote(detail)
        }
        trailing()
    }
    CapHairline()
}

@Composable
internal fun <T> SettingsChoices(
    options: List<T>,
    selected: T,
    label: @Composable (T) -> String,
    enabled: (T) -> Boolean = { true },
    onSelect: (T) -> Unit,
) {
    val labels = options.map { label(it) }
    val style = CapType.control
    val measure = rememberTextMeasurer()
    val widest = labels.maxOf { measure.measure(it, style).size.width }
    val colors = CapTheme.colors
    BoxWithConstraints(
        Modifier.fillMaxWidth()
            .selectableGroup()
            .background(colors.panel, RoundedCornerShape(14.dp))
            .padding(4.dp)
    ) {
        val item: @Composable (Int, Modifier) -> Unit = { index, modifier ->
            val option = options[index]
            val allowed = enabled(option)
            val active = option == selected && allowed
            val fill =
                when {
                    !active -> Color.Transparent
                    CapTheme.isDark -> colors.link
                    else -> colors.canvas
                }
            val ink =
                when {
                    !allowed -> colors.onCanvasSecondary.copy(alpha = 0.55f)
                    active && CapTheme.isDark -> colors.viewer
                    active -> colors.link
                    else -> colors.onCanvasSecondary
                }
            Box(
                modifier
                    .heightIn(min = CapTheme.touchTarget)
                    .background(fill, RoundedCornerShape(11.dp))
                    .selectable(active, enabled = allowed, role = Role.RadioButton) {
                        onSelect(option)
                    }
                    .padding(horizontal = 6.dp, vertical = 8.dp),
                contentAlignment = Alignment.Center,
            ) {
                Text(labels[index], color = ink, style = style, textAlign = TextAlign.Center)
            }
        }
        if (maxWidth / options.size < with(LocalDensity.current) { widest.toDp() } + 12.dp) {
            Column { options.indices.forEach { item(it, Modifier.fillMaxWidth()) } }
        } else {
            Row(Modifier.fillMaxWidth()) {
                options.indices.forEach { item(it, Modifier.weight(1f)) }
            }
        }
    }
}

@Composable
internal fun SettingsField(
    state: TextFieldState,
    label: String,
    enabled: Boolean,
    keyboardOptions: KeyboardOptions,
    invalid: Boolean = false,
) {
    val colors = CapTheme.colors
    val shape = RoundedCornerShape(CapTheme.controlRadius)
    val interactions = remember { MutableInteractionSource() }
    val focused by interactions.collectIsFocusedAsState()
    val border =
        when {
            invalid -> MaterialTheme.colorScheme.error
            focused -> colors.focus
            else -> colors.hairline
        }
    SettingsLabel(label)
    BasicTextField(
        state = state,
        modifier =
            Modifier.fillMaxWidth()
                .background(colors.panel, shape)
                .border(if (focused) 2.dp else 1.dp, border, shape)
                .semantics { contentDescription = label },
        enabled = enabled,
        textStyle = CapType.reading.copy(color = colors.onCanvas),
        keyboardOptions = keyboardOptions,
        lineLimits = TextFieldLineLimits.SingleLine,
        interactionSource = interactions,
        cursorBrush = SolidColor(colors.link),
        decorator = { field ->
            Box(
                Modifier.fillMaxWidth().heightIn(min = 56.dp).padding(14.dp),
                contentAlignment = Alignment.CenterStart,
            ) {
                field()
            }
        },
    )
}

@Composable
internal fun SettingsSaveAction(
    saving: Boolean,
    enabled: Boolean,
    retry: Boolean,
    onSave: () -> Unit,
) {
    val text =
        when {
            saving -> R.string.settings_saving
            retry -> R.string.settings_try_again
            else -> R.string.settings_save
        }
    CapPrimaryButton(stringResource(text), onSave, Modifier.fillMaxWidth(), enabled && !saving)
}

@Composable
internal fun SettingsError(message: String) {
    val error = MaterialTheme.colorScheme.error
    Row(
        Modifier.fillMaxWidth()
            .padding(top = 12.dp)
            .background(error.copy(alpha = 0.07f), RoundedCornerShape(14.dp))
            .padding(14.dp)
            .semantics(mergeDescendants = true) { liveRegion = LiveRegionMode.Polite },
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Icon(painterResource(R.drawable.ic_error), null, Modifier.size(20.dp), tint = error)
        Text(message, style = CapType.bodyText, color = error)
    }
}

@Composable
internal fun SettingsLoading() {
    Box(Modifier.fillMaxWidth().heightIn(min = 64.dp), contentAlignment = Alignment.Center) {
        CircularProgressIndicator(
            Modifier.size(24.dp),
            color = CapTheme.colors.link,
            strokeWidth = 2.dp,
        )
    }
}

@Composable
internal fun SettingsBusy(title: String) {
    Surface(Modifier.fillMaxSize(), color = CapTheme.colors.canvas) {
        Column(
            Modifier.fillMaxSize()
                .windowInsetsPadding(WindowInsets.safeDrawing)
                .verticalScroll(rememberScrollState())
                .padding(24.dp),
            verticalArrangement = Arrangement.Center,
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            SettingsLoading()
            SettingsHeading(title)
        }
    }
}

@Composable
internal fun SettingsFailure(title: String, detail: String, onRetry: () -> Unit) {
    Column(
        Modifier.fillMaxWidth().padding(top = 48.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Icon(
            painterResource(R.drawable.ic_error),
            null,
            Modifier.size(40.dp),
            tint = CapTheme.colors.link,
        )
        SettingsHeading(title)
        SettingsNote(detail)
        Spacer(Modifier.height(16.dp))
        CapTextAction(stringResource(R.string.settings_retry), onRetry)
    }
}

@Composable
internal fun DestructiveAction(text: String, onClick: () -> Unit) {
    TextButton(onClick, Modifier.fillMaxWidth().heightIn(min = CapTheme.touchTarget)) {
        Text(text, style = CapType.control, color = MaterialTheme.colorScheme.error)
    }
}

internal fun openSystemSettings(context: Context, open: (Context) -> Unit) {
    try {
        open(context)
    } catch (_: ActivityNotFoundException) {
        Toast.makeText(context, R.string.settings_android_unavailable, Toast.LENGTH_LONG).show()
    }
}
