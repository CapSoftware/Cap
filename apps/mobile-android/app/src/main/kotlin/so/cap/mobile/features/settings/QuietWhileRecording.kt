package so.cap.mobile.features.settings

import android.content.ActivityNotFoundException
import android.content.Intent
import android.provider.Settings
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.lifecycle.compose.LifecycleResumeEffect
import so.cap.mobile.CapApplication
import so.cap.mobile.R
import so.cap.mobile.app.SettingsPreferences

@Composable
internal fun QuietWhileRecording(settings: SettingsPreferences) {
    val context = LocalContext.current
    val quiet = remember { (context.applicationContext as CapApplication).quietRecording }
    val wanted by settings.quietWhileRecording.collectAsState(initial = false)
    var allowed by remember { mutableStateOf(quiet.allowed) }
    LifecycleResumeEffect(Unit) {
        allowed = quiet.allowed
        onPauseOrDispose {}
    }
    SettingsSwitch(
        title = stringResource(R.string.recording_quiet_label),
        detail =
            stringResource(
                if (wanted && !allowed) R.string.recording_quiet_blocked
                else R.string.recording_quiet_detail
            ),
        checked = wanted && allowed,
        onChange = { on ->
            settings.setQuietWhileRecording(on)
            if (on && !allowed) {
                try {
                    context.startActivity(
                        Intent(Settings.ACTION_NOTIFICATION_POLICY_ACCESS_SETTINGS)
                    )
                } catch (_: ActivityNotFoundException) {
                    settings.setQuietWhileRecording(false)
                }
            }
        },
    )
}
