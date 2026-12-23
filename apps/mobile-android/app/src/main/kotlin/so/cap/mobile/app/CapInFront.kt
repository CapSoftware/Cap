package so.cap.mobile.app

import android.app.Activity
import android.app.Application
import android.os.Bundle
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import so.cap.mobile.MainActivity

/** Whether Cap's own window is what the phone shows. The recorder keeps the times. */
class CapInFront(application: Application) {
    private val shown = mutableSetOf<Activity>()
    private val state = MutableStateFlow(false)

    val shows: StateFlow<Boolean> = state.asStateFlow()

    init {
        application.registerActivityLifecycleCallbacks(
            object : Application.ActivityLifecycleCallbacks {
                override fun onActivityStarted(activity: Activity) {
                    if (activity !is MainActivity) return
                    shown += activity
                    state.value = true
                }

                override fun onActivityStopped(activity: Activity) {
                    shown -= activity
                    state.value = shown.isNotEmpty()
                }

                override fun onActivityCreated(activity: Activity, saved: Bundle?) = Unit

                override fun onActivityResumed(activity: Activity) = Unit

                override fun onActivityPaused(activity: Activity) = Unit

                override fun onActivitySaveInstanceState(activity: Activity, out: Bundle) = Unit

                override fun onActivityDestroyed(activity: Activity) = Unit
            }
        )
    }
}
