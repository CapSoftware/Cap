package so.cap.mobile.features.settings

import android.content.Context
import android.content.Intent
import android.provider.Settings
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.lifecycle.compose.LifecycleResumeEffect
import so.cap.mobile.R

// Android tells an app nothing about touches in other apps, so Cap can't draw them itself. The
// system can, and only its own settings may switch that on.
@Composable
internal fun ShowTaps() {
    val context = LocalContext.current
    var shown by remember { mutableStateOf(showsTaps(context)) }
    var unlocked by remember { mutableStateOf(developerOptions(context)) }
    LifecycleResumeEffect(Unit) {
        shown = showsTaps(context)
        unlocked = developerOptions(context)
        onPauseOrDispose {}
    }
    SettingsRow(
        title = stringResource(R.string.show_taps),
        detail =
            stringResource(if (unlocked) R.string.show_taps_detail else R.string.show_taps_locked),
        value =
            shown?.let { stringResource(if (it) R.string.settings_on else R.string.settings_off) },
        leavesApp = true,
    ) {
        openSystemSettings(context) {
            it.startActivity(
                Intent(
                    if (unlocked) Settings.ACTION_APPLICATION_DEVELOPMENT_SETTINGS
                    else Settings.ACTION_DEVICE_INFO_SETTINGS
                )
            )
        }
    }
}

private fun showsTaps(context: Context): Boolean? =
    try {
        Settings.System.getInt(context.contentResolver, "show_touches", 0) == 1
    } catch (_: SecurityException) {
        null
    }

private fun developerOptions(context: Context): Boolean =
    Settings.Global.getInt(
        context.contentResolver,
        Settings.Global.DEVELOPMENT_SETTINGS_ENABLED,
        0,
    ) == 1
