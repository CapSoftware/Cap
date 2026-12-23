package so.cap.mobile.features.settings

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.provider.Settings
import androidx.annotation.StringRes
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
internal enum class ShowTaps(@StringRes val detail: Int) {
    ON(R.string.show_taps_on),
    OFF(R.string.show_taps_off),
    LOCKED(R.string.show_taps_locked);

    companion object {
        fun read(context: Context): ShowTaps {
            val resolver = context.contentResolver
            val shown =
                try {
                    Settings.System.getInt(resolver, "show_touches", 0) == 1
                } catch (_: SecurityException) {
                    false
                }
            val unlocked =
                Settings.Global.getInt(resolver, Settings.Global.DEVELOPMENT_SETTINGS_ENABLED, 0) ==
                    1
            return if (shown) ON else if (unlocked) OFF else LOCKED
        }

        fun open(context: Context, state: ShowTaps) {
            val page =
                if (state == LOCKED) Settings.ACTION_DEVICE_INFO_SETTINGS
                else Settings.ACTION_APPLICATION_DEVELOPMENT_SETTINGS
            try {
                context.startActivity(Intent(page))
            } catch (_: ActivityNotFoundException) {
                context.startActivity(Intent(Settings.ACTION_SETTINGS))
            }
        }
    }
}

@Composable
internal fun ShowTapsGuide() {
    val context = LocalContext.current
    var state by remember { mutableStateOf(ShowTaps.read(context)) }
    LifecycleResumeEffect(context) {
        state = ShowTaps.read(context)
        onPauseOrDispose {}
    }
    SettingsLink(
        label = stringResource(R.string.show_taps),
        detail = stringResource(state.detail),
        external = true,
        actionLabel = stringResource(R.string.show_taps_open),
        onClick = { openSystemSettings(context) { ShowTaps.open(it, state) } },
    )
}
