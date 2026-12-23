package so.cap.mobile.services.capture

import android.app.ActivityManager
import android.app.ActivityManager.RunningAppProcessInfo

/**
 * Some apps, Android's own settings among them, hide every window laid over them without telling
 * its owner. Android still ranks Cap by what it shows, so with nothing else running this tells.
 */
internal fun overlaysHidden(): Boolean =
    RunningAppProcessInfo().also(ActivityManager::getMyMemoryState).importance >=
        RunningAppProcessInfo.IMPORTANCE_SERVICE
