package so.cap.mobile.services

import android.app.AutomaticZenRule
import android.app.NotificationManager
import android.content.ComponentName
import android.content.Context
import android.net.Uri
import android.os.Build
import android.service.notification.Condition
import android.service.notification.ZenPolicy
import androidx.core.net.toUri
import androidx.work.CoroutineWorker
import androidx.work.ExistingPeriodicWorkPolicy
import androidx.work.PeriodicWorkRequest
import androidx.work.PeriodicWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import java.time.Duration
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import so.cap.mobile.CapApplication
import so.cap.mobile.MainActivity
import so.cap.mobile.R
import so.cap.mobile.app.SettingsPreferences

// Do Not Disturb is a rule of Cap's own that is switched on and off, never the phone's own
// switch. Whatever the person had set, or changes while recording, is still there afterwards.
class QuietRecording(private val context: Context, private val settings: SettingsPreferences) {
    private val manager = context.getSystemService(NotificationManager::class.java)
    private val turn = Mutex()

    val allowed: Boolean
        get() = manager.isNotificationPolicyAccessGranted

    fun follow(scope: CoroutineScope) {
        scope.launch { LiveRecordings.current.collect { settle() } }
    }

    suspend fun settle() = turn.withLock {
        val live = LiveRecordings.current.value
        when {
            !allowed -> live?.quieted = false
            live == null -> lift()
            settings.quietWhileRecording() -> live.quieted = quiet()
        }
    }

    private fun quiet(): Boolean {
        val rule = manager.automaticZenRules.keys.firstOrNull() ?: create()
        // A recording that dies with its process can't lift the rule, so the check that will is
        // already waiting before the rule is on.
        WorkManager.getInstance(context)
            .enqueueUniquePeriodicWork(CHECK, ExistingPeriodicWorkPolicy.KEEP, check())
        manager.setAutomaticZenRuleState(rule, condition(Condition.STATE_TRUE))
        return manager.getAutomaticZenRule(rule)?.isEnabled == true
    }

    private fun lift() {
        val rules = manager.automaticZenRules.keys
        if (rules.isEmpty()) return
        rules.forEach {
            manager.setAutomaticZenRuleState(it, condition(Condition.STATE_FALSE))
        }
        WorkManager.getInstance(context).cancelUniqueWork(CHECK)
    }

    private fun create(): String {
        val name = context.getString(R.string.recording_quiet_rule)
        val policy = ZenPolicy.Builder().showPeeking(false).build()
        val owner = ComponentName(context, MainActivity::class.java)
        val rule =
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.VANILLA_ICE_CREAM) {
                AutomaticZenRule.Builder(name, CONDITION)
                    .setConfigurationActivity(owner)
                    .setInterruptionFilter(NotificationManager.INTERRUPTION_FILTER_PRIORITY)
                    .setTriggerDescription(context.getString(R.string.recording_quiet_trigger))
                    .setIconResId(R.drawable.ic_record)
                    .setZenPolicy(policy)
                    .build()
            } else {
                AutomaticZenRule(
                    name,
                    null,
                    owner,
                    CONDITION,
                    policy,
                    NotificationManager.INTERRUPTION_FILTER_PRIORITY,
                    true,
                )
            }
        return manager.addAutomaticZenRule(rule)
    }

    private fun condition(state: Int) =
        Condition(CONDITION, context.getString(R.string.recording_quiet_trigger), state)

    private fun check() =
        PeriodicWorkRequestBuilder<QuietRecordingWorker>(
                Duration.ofMillis(PeriodicWorkRequest.MIN_PERIODIC_INTERVAL_MILLIS)
            )
            .setInitialDelay(Duration.ofMillis(PeriodicWorkRequest.MIN_PERIODIC_INTERVAL_MILLIS))
            .build()

    private companion object {
        const val CHECK = "quiet-recording"
        val CONDITION: Uri = "cap://recording".toUri()
    }
}

class QuietRecordingWorker(context: Context, parameters: WorkerParameters) :
    CoroutineWorker(context, parameters) {
    override suspend fun doWork(): Result {
        (applicationContext as CapApplication).quietRecording.settle()
        return Result.success()
    }
}
