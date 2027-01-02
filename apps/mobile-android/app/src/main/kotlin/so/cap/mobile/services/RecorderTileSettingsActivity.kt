package so.cap.mobile.services

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.annotation.StringRes
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import so.cap.kit.RecorderLaunchMode
import so.cap.mobile.CapApplication
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapButtonSize
import so.cap.mobile.designsystem.CapButtonStyle
import so.cap.mobile.designsystem.CapChoiceRow
import so.cap.mobile.designsystem.CapListGroup
import so.cap.mobile.designsystem.CapSheet
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.features.record.recorderLaunchMode

class RecorderTileSettingsActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val services = (application as CapApplication).services
        showOverOtherApps(services) {
            val selection by services.capture.selectionUpdates.collectAsState(initial = null)
            ModeChoice(current = recorderLaunchMode(selection?.mode), onBack = ::finish) { mode ->
                services.capture.setMode(mode.name)
                finish()
            }
        }
    }
}

@Composable
internal fun ModeChoice(
    current: RecorderLaunchMode?,
    onBack: () -> Unit,
    onChoose: (RecorderLaunchMode) -> Unit,
) {
    var pending by rememberSaveable { mutableStateOf<RecorderLaunchMode?>(null) }
    val selected = RecorderSurfaceAvailability.supported(pending ?: current)
    CapSheet(
        onDismiss = onBack,
        title = stringResource(R.string.tile_settings_title),
        action = {
            CapButton(
                stringResource(R.string.cap_done),
                { close { pending?.let(onChoose) } },
                style = CapButtonStyle.Plain,
                size = CapButtonSize.Medium,
            )
        },
    ) {
        Text(
            stringResource(R.string.tile_settings_description),
            modifier = Modifier.padding(bottom = 16.dp),
            style = CapType.secondary,
            color = CapTheme.colors.onCanvasSecondary,
        )
        CapListGroup(Modifier.selectableGroup()) {
            for (mode in RecorderSurfaceAvailability.modes()) {
                CapChoiceRow(
                    title = stringResource(mode.title),
                    selected = selected == mode,
                    onClick = { pending = mode },
                    detail =
                        stringResource(
                            when (mode) {
                                RecorderLaunchMode.INSTANT -> R.string.tile_settings_instant
                                RecorderLaunchMode.STUDIO -> R.string.tile_settings_studio
                                RecorderLaunchMode.SCREENSHOT -> R.string.tile_settings_screenshot
                            }
                        ),
                )
            }
        }
    }
}

@get:StringRes
internal val RecorderLaunchMode.title: Int
    get() =
        when (this) {
            RecorderLaunchMode.INSTANT -> R.string.surface_mode_instant
            RecorderLaunchMode.STUDIO -> R.string.surface_mode_studio
            RecorderLaunchMode.SCREENSHOT -> R.string.surface_mode_screenshot
        }
