package so.cap.mobile.features.studio

import androidx.annotation.DrawableRes
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.SheetValue
import androidx.compose.material3.Text
import androidx.compose.material3.rememberBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import so.cap.kit.BackgroundConfiguration
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapPanelScaffold
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

internal val LocalStatusBarPreview =
    staticCompositionLocalOf<MutableState<Boolean>> { error("Missing editor workspace") }

internal fun BackgroundConfiguration.withCleanStatusBar() =
    copy(device = device.copy(cleanStatusBar = true))

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun CleanStatusBarRow(
    checked: Boolean,
    needsConfirmation: Boolean,
    onChange: (Boolean) -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
) {
    var preview by LocalStatusBarPreview.current
    PanelSwitchRow(
        title = stringResource(R.string.device_status_bar),
        subtitle = stringResource(R.string.device_status_bar_detail),
        checked = checked && enabled,
        enabled = enabled,
        onChange = { if (it && needsConfirmation) preview = true else onChange(it) },
        modifier = modifier,
    )
    if (!preview) return
    val window = LocalWindowInfo.current.containerSize
    val maxHeight = with(LocalDensity.current) { window.height.toDp() * 0.45f }
    ModalBottomSheet(
        onDismissRequest = { preview = false },
        dragHandle = null,
        sheetState =
            rememberBottomSheetState(
                initialValue = SheetValue.Hidden,
                enabledValues = setOf(SheetValue.Hidden, SheetValue.Expanded),
            ),
        containerColor = CapTheme.colors.tray,
        contentColor = Color.White,
    ) {
        CapPanelScaffold(
            title = stringResource(R.string.device_status_bar_question),
            onDone = { preview = false },
            doneLabel = stringResource(R.string.action_cancel),
            modifier =
                Modifier.fillMaxWidth()
                    .heightIn(max = maxHeight)
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = 20.dp, vertical = 8.dp),
        ) {
            Text(stringResource(R.string.device_status_bar_warning), style = CapType.bodyText)
            Spacer(Modifier.height(16.dp))
            EditorAction(
                stringResource(R.string.device_status_bar_apply),
                {
                    preview = false
                    onChange(true)
                },
                Modifier.fillMaxWidth().testTag("apply-status-bar"),
                enabled = enabled,
                background = CapTheme.colors.action,
            )
        }
    }
}

@Composable
internal fun EditorIcon(
    @DrawableRes icon: Int,
    label: String,
    enabled: Boolean,
    onClick: () -> Unit,
) {
    CapIconButton(icon, label, onClick, Modifier.clip(RoundedCornerShape(50)), enabled, Color.White)
}

@Composable
private fun Modifier.editorPress(enabled: Boolean, onClick: () -> Unit): Modifier {
    var focused by remember { mutableStateOf(false) }
    val shape = RoundedCornerShape(12.dp)
    return clip(shape)
        .then(if (focused) Modifier.border(3.dp, CapTheme.colors.viewerFocus, shape) else Modifier)
        .onFocusChanged { focused = it.isFocused }
        .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
}

@Composable
internal fun EditorAction(
    label: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    @DrawableRes icon: Int? = null,
    background: Color = Color.Transparent,
    foreground: Color = Color.White,
) {
    val tint = foreground.copy(alpha = if (enabled) 1f else 0.45f)
    Row(
        modifier
            .heightIn(min = 48.dp)
            .widthIn(min = 48.dp)
            .editorPress(enabled, onClick)
            .background(background)
            .padding(horizontal = if (background == Color.Transparent) 4.dp else 16.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (icon != null) Icon(painterResource(icon), null, Modifier.size(20.dp), tint = tint)
        Text(label, style = CapType.control, color = tint)
    }
}
