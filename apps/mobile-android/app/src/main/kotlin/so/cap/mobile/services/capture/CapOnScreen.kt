package so.cap.mobile.services.capture

import android.app.ActivityManager
import android.app.ActivityManager.RunningAppProcessInfo
import android.content.Context

internal fun Context.capOnScreen(): Boolean {
    val process = RunningAppProcessInfo()
    ActivityManager.getMyMemoryState(process)
    return process.importance == RunningAppProcessInfo.IMPORTANCE_FOREGROUND
}
