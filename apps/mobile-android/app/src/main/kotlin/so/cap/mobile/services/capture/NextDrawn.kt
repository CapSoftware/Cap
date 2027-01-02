package so.cap.mobile.services.capture

import android.app.Activity
import android.app.Application
import android.content.Context
import android.os.Bundle
import kotlin.coroutines.resume
import kotlinx.coroutines.suspendCancellableCoroutine

/** Runs [start], then waits until the screen of Cap that it opens has been drawn. */
internal suspend fun Context.nextDrawn(start: () -> Unit) = suspendCancellableCoroutine { waiting ->
    val app = applicationContext as Application
    val opened =
        object : Application.ActivityLifecycleCallbacks {
            override fun onActivityResumed(activity: Activity) {
                app.unregisterActivityLifecycleCallbacks(this)
                activity.window.decorView.afterDrawn {
                    if (waiting.isActive) waiting.resume(Unit)
                }
            }

            override fun onActivityCreated(activity: Activity, savedInstanceState: Bundle?) = Unit

            override fun onActivityStarted(activity: Activity) = Unit

            override fun onActivityPaused(activity: Activity) = Unit

            override fun onActivityStopped(activity: Activity) = Unit

            override fun onActivitySaveInstanceState(activity: Activity, outState: Bundle) = Unit

            override fun onActivityDestroyed(activity: Activity) = Unit
        }
    app.registerActivityLifecycleCallbacks(opened)
    waiting.invokeOnCancellation { app.unregisterActivityLifecycleCallbacks(opened) }
    start()
}
