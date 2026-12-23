package so.cap.mobile.services.capture

import android.app.ActivityManager
import android.app.ActivityManager.RunningAppProcessInfo

internal fun capOnScreen(): Boolean = importance() == RunningAppProcessInfo.IMPORTANCE_FOREGROUND

/**
 * Some apps, Android's own settings among them, hide every window laid over them without telling
 * its owner. Android still ranks Cap by what it shows, so with nothing else running this tells.
 */
internal fun overlaysHidden(): Boolean = importance() >= RunningAppProcessInfo.IMPORTANCE_SERVICE

private fun importance(): Int =
    RunningAppProcessInfo().also(ActivityManager::getMyMemoryState).importance
