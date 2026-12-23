package so.cap.mobile.features.screenshot

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import so.cap.kit.DeviceFinish
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapPanelScaffold
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.features.studio.CleanStatusBarRow
import so.cap.mobile.features.studio.EditorPicker
import so.cap.mobile.features.studio.PanelSwitchRow
import so.cap.mobile.features.studio.PanelTextChoices

@Composable
internal fun ScreenshotStyleOptions(
    model: ScreenshotEditorModel,
    background: @Composable () -> Unit,
) {
    var frameOpen by rememberSaveable { mutableStateOf(false) }
    val device = model.project.background.device
    val title = stringResource(R.string.screenshot_device_frame)
    BackHandler(enabled = frameOpen) { frameOpen = false }
    CapPanelScaffold(
        title = stringResource(R.string.screenshot_tool_style),
        onDone = { if (frameOpen) frameOpen = false else model.closePanel() },
        doneLabel =
            stringResource(if (frameOpen) R.string.navigate_back else R.string.screenshot_done),
    ) {
        if (!frameOpen) {
            background()
            Row(
                Modifier.fillMaxWidth().heightIn(min = 52.dp).clickable(role = Role.Button) {
                    frameOpen = true
                },
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Text(title, Modifier.weight(1f), style = CapType.control, color = Color.White)
                Text(
                    stringResource(if (device.frame) R.string.frame_phone else R.string.frame_none),
                    style = CapType.bodyText,
                    color = CapTheme.colors.onCanvasSecondary,
                )
                Icon(painterResource(CapIcons.ChevronDown), null, tint = CapTheme.colors.link)
            }
            return@CapPanelScaffold
        }
        Text(title, Modifier.padding(vertical = 8.dp), style = CapType.control, color = Color.White)
        PanelTextChoices(
            listOf(
                false to stringResource(R.string.frame_none),
                true to stringResource(R.string.frame_phone),
            ),
            device.frame,
            { model.changeDevice(device.copy(frame = it)) },
            "screenshot-frame",
        )
        if (device.frame) {
            EditorPicker(
                stringResource(R.string.device_finish),
                device.finish,
                DeviceFinish.entries.map { finish ->
                    finish to
                        stringResource(
                            when (finish) {
                                DeviceFinish.LIGHT -> R.string.device_finish_light
                                DeviceFinish.DARK -> R.string.device_finish_dark
                            }
                        )
                },
                { model.changeDevice(device.copy(finish = it)) },
                "screenshot-finish",
            )
            if (model.project.visible.y == 0.0) {
                PanelSwitchRow(
                    stringResource(R.string.device_punch_hole),
                    device.punchHole,
                    { model.changeDevice(device.copy(punchHole = it)) },
                )
            }
        }
        if (model.canCleanStatusBar) {
            CleanStatusBarRow(
                checked = device.cleanStatusBar,
                needsConfirmation = model.project.insets?.statusBarMayBeAbsent == true,
                onChange = { model.changeDevice(device.copy(cleanStatusBar = it)) },
            )
        } else {
            Text(
                stringResource(R.string.screenshot_bar_unavailable),
                modifier = Modifier.padding(vertical = 12.dp),
                color = CapTheme.colors.onCanvasSecondary,
                style = CapType.secondary,
            )
        }
    }
}
