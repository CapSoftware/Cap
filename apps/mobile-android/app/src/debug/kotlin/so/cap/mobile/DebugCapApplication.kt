package so.cap.mobile

import android.app.Activity
import android.app.Application
import android.os.Bundle
import java.io.IOException
import so.cap.kit.CapEnvironment

class DebugCapApplication : CapApplication(), Application.ActivityLifecycleCallbacks {
    @Volatile override var overlayFoldMillis: Long? = super.overlayFoldMillis

    override fun onCreate() {
        super.onCreate()
        registerActivityLifecycleCallbacks(this)
    }

    override fun onActivityPreCreated(activity: Activity, savedInstanceState: Bundle?) {
        if (activity !is MainActivity && activity !is PatternRecorderActivity) return
        val intent = activity.intent
        intent
            .getStringExtra(LaunchArguments.API_BASE_URL)
            ?.let { CapEnvironment.parse(it, allowInsecureLocalhost = true) }
            ?.let(::pointAt)
        if (savedInstanceState != null) return
        val session =
            intent.getStringExtra(LaunchArguments.DEBUG_SESSION)?.let {
                LaunchArguments.session(it, services.environment)
            } ?: return
        try {
            services.vault.replace(session)
        } catch (_: IOException) {}
    }

    override fun onActivityCreated(activity: Activity, savedInstanceState: Bundle?) {}

    override fun onActivityStarted(activity: Activity) {}

    override fun onActivityResumed(activity: Activity) {}

    override fun onActivityPaused(activity: Activity) {}

    override fun onActivityStopped(activity: Activity) {}

    override fun onActivitySaveInstanceState(activity: Activity, outState: Bundle) {}

    override fun onActivityDestroyed(activity: Activity) {}
}
