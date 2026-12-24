package so.cap.mobile.app

import android.app.Activity
import android.app.Application
import android.content.Context
import android.os.Bundle
import so.cap.mobile.CapApplication
import so.cap.mobile.MainActivity

// Cap's own window tells how an upload or a recording went. The share sheet and the see-through
// screens that start a recording are Cap too, but they close without telling.
fun Context.capOnScreen(): Boolean = (applicationContext as CapApplication).window.inFront

class CapWindow : Application.ActivityLifecycleCallbacks {
    @Volatile
    var inFront = false
        private set

    /** Cap can be seen, if only behind the notices someone has pulled down over it. */
    var onScreen = false
        private set

    override fun onActivityResumed(activity: Activity) {
        if (activity is MainActivity) inFront = true
    }

    override fun onActivityPaused(activity: Activity) {
        if (activity is MainActivity) inFront = false
    }

    override fun onActivityCreated(activity: Activity, savedInstanceState: Bundle?) = Unit

    override fun onActivityStarted(activity: Activity) {
        if (activity is MainActivity) onScreen = true
    }

    override fun onActivityStopped(activity: Activity) {
        if (activity is MainActivity) onScreen = false
    }

    override fun onActivitySaveInstanceState(activity: Activity, outState: Bundle) = Unit

    override fun onActivityDestroyed(activity: Activity) = Unit
}
