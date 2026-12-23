package so.cap.mobile.features.permissions

import android.app.AppOpsManager
import android.content.Context
import android.content.ContextWrapper
import android.content.Intent
import androidx.activity.ComponentActivity
import androidx.lifecycle.DefaultLifecycleObserver
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.lifecycleScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/**
 * Opens Settings for one switch and brings Cap back as soon as it is on, so nobody has to find
 * their way out of Settings.
 */
internal fun Context.openSettingsFor(op: String, granted: () -> Boolean, settings: Intent) {
    startActivity(settings)
    val activity = activity() ?: return
    val ops = getSystemService(AppOpsManager::class.java)
    val changed =
        AppOpsManager.OnOpChangedListener { _, _ ->
            activity.lifecycleScope.launch {
                delay(SWITCH_SETTLES_MILLIS)
                if (!granted() || activity.lifecycle.currentState == Lifecycle.State.RESUMED)
                    return@launch
                activity.startActivity(
                    Intent(activity, activity.javaClass)
                        .addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP)
                )
            }
        }
    ops.startWatchingMode(op, packageName, changed)
    activity.lifecycle.addObserver(
        object : DefaultLifecycleObserver {
            private var left = false

            override fun onPause(owner: LifecycleOwner) {
                left = true
            }

            override fun onResume(owner: LifecycleOwner) {
                if (left) stop(owner)
            }

            override fun onDestroy(owner: LifecycleOwner) = stop(owner)

            private fun stop(owner: LifecycleOwner) {
                ops.stopWatchingMode(changed)
                owner.lifecycle.removeObserver(this)
            }
        }
    )
}

private tailrec fun Context.activity(): ComponentActivity? =
    when (this) {
        is ComponentActivity -> this
        is ContextWrapper -> baseContext.activity()
        else -> null
    }

/** Long enough to see the switch move before Settings goes away. */
private const val SWITCH_SETTLES_MILLIS = 350L
