package so.cap.mobile.app

import android.app.Activity
import android.app.Application
import android.content.Context
import android.os.Bundle
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import so.cap.mobile.CapApplication
import so.cap.mobile.MainActivity

// Cap's own window tells how an upload or a recording went. The share sheet and the see-through
// screens that start a recording are Cap too, but they close without telling.
fun Context.capOnScreen(): Boolean = (applicationContext as CapApplication).window.inFront.value

class CapWindow : Application.ActivityLifecycleCallbacks {
    private val resumed = MutableStateFlow(false)

    /** Whether Cap's own window is the one being used. */
    val inFront: StateFlow<Boolean> = resumed.asStateFlow()

    private val started = mutableSetOf<Activity>()
    private val visible = MutableStateFlow(false)

    /** Whether the phone shows Cap's own window, even with something small over it. */
    val shows: StateFlow<Boolean> = visible.asStateFlow()

    override fun onActivityResumed(activity: Activity) {
        if (activity is MainActivity) resumed.value = true
    }

    override fun onActivityPaused(activity: Activity) {
        if (activity is MainActivity) resumed.value = false
    }

    override fun onActivityCreated(activity: Activity, savedInstanceState: Bundle?) = Unit

    override fun onActivityStarted(activity: Activity) {
        if (activity is MainActivity) started += activity
        visible.value = started.isNotEmpty()
    }

    override fun onActivityStopped(activity: Activity) {
        started -= activity
        visible.value = started.isNotEmpty()
    }

    override fun onActivitySaveInstanceState(activity: Activity, outState: Bundle) = Unit

    override fun onActivityDestroyed(activity: Activity) = Unit
}
