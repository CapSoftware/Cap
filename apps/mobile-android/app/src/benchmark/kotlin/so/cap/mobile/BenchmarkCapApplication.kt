package so.cap.mobile

import android.app.Activity
import android.app.Application
import android.os.Bundle
import java.io.File
import java.io.IOException
import so.cap.kit.CapEnvironment

// One launch with the extras points the app at a local server and signs it in. The address is kept
// on disk so every measured launch after that is the launcher intent a person would send.
class BenchmarkCapApplication : CapApplication(), Application.ActivityLifecycleCallbacks {
    private val address by lazy { File(noBackupFilesDir, "benchmark-api") }

    override fun startEnvironment(): CapEnvironment =
        try {
            local(address.readText())
        } catch (_: IOException) {
            null
        } ?: super.startEnvironment()

    override fun onCreate() {
        super.onCreate()
        registerActivityLifecycleCallbacks(this)
    }

    override fun onActivityPreCreated(activity: Activity, savedInstanceState: Bundle?) {
        if (activity !is MainActivity || savedInstanceState != null) return
        val url = activity.intent.getStringExtra(LaunchArguments.API_BASE_URL) ?: return
        val environment = local(url) ?: return
        address.writeText(url)
        pointAt(environment)
        val session =
            activity.intent.getStringExtra(LaunchArguments.DEBUG_SESSION)?.let {
                LaunchArguments.session(it, environment)
            } ?: return
        services.vault.replace(session)
        services.firstRun.setCompleted(true)
    }

    private fun local(url: String) = CapEnvironment.parse(url, allowInsecureLocalhost = true)

    override fun onActivityCreated(activity: Activity, savedInstanceState: Bundle?) {}

    override fun onActivityStarted(activity: Activity) {}

    override fun onActivityResumed(activity: Activity) {}

    override fun onActivityPaused(activity: Activity) {}

    override fun onActivityStopped(activity: Activity) {}

    override fun onActivitySaveInstanceState(activity: Activity, outState: Bundle) {}

    override fun onActivityDestroyed(activity: Activity) {}
}
