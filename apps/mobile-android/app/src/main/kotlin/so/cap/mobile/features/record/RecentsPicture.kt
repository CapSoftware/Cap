package so.cap.mobile.features.record

import android.app.Activity
import android.app.ActivityManager
import android.os.Build
import androidx.activity.compose.LocalActivity
import androidx.annotation.RequiresApi
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.graphics.toArgb
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import androidx.lifecycle.compose.LifecycleStartEffect
import so.cap.mobile.designsystem.CapColorTokens
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.services.LiveRecordings

/**
 * Android keeps a picture of the app as it was left and shows it while the app opens again. One of
 * a running recording would offer a Stop button long after the recording ended.
 */
@Composable
internal fun Modifier.leavesNoRecordingBehind(live: Boolean): Modifier {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
        val activity = LocalActivity.current
        val canvas = CapTheme.colors.canvas.toArgb()
        DisposableEffect(activity, live, canvas) {
            activity?.keepPicture(!live, if (live) CapColorTokens.Midnight.toArgb() else canvas)
            onDispose { activity?.keepPicture(true, canvas) }
        }
        return this
    }
    var away by remember { mutableStateOf(false) }
    LifecycleEventEffect(Lifecycle.Event.ON_PAUSE) { away = true }
    LifecycleEventEffect(Lifecycle.Event.ON_RESUME) { away = false }
    return drawWithContent {
        if (live && away) drawRect(CapColorTokens.Midnight) else drawContent()
    }
}

/**
 * Counts the times Cap came back after a recording had ended without it. Nothing moves while Cap is
 * away, so the dial would otherwise play the end of the recording then, starting from its old time.
 */
@Composable
internal fun recordingsEndedAway(): Int {
    var ended by remember { mutableIntStateOf(0) }
    var leftOneRunning by remember { mutableStateOf(false) }
    LifecycleStartEffect(Unit) {
        if (leftOneRunning && LiveRecordings.current.value == null) ended++
        onStopOrDispose { leftOneRunning = LiveRecordings.current.value != null }
    }
    return ended
}

@RequiresApi(Build.VERSION_CODES.TIRAMISU)
private fun Activity.keepPicture(kept: Boolean, ground: Int) {
    setRecentsScreenshotEnabled(kept)
    setTaskDescription(
        ActivityManager.TaskDescription.Builder()
            .setBackgroundColor(ground)
            .setStatusBarColor(ground)
            .setNavigationBarColor(ground)
            .build()
    )
}
