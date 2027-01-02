package so.cap.mobile.features.permissions

import android.Manifest
import android.app.Activity
import android.app.AppOpsManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.provider.Settings
import androidx.activity.compose.LocalActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.annotation.StringRes
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import kotlin.time.Duration
import kotlin.time.TimeMark
import kotlin.time.TimeSource
import so.cap.kit.PermissionMemory
import so.cap.mobile.R
import so.cap.mobile.app.FirstRunPreferences
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapButtonStyle
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapSheet
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

private const val POST_NOTIFICATIONS_PERMISSION = "android.permission.POST_NOTIFICATIONS"
private const val NOTIFICATIONS_OP = "android:post_notification"

enum class RuntimeAppPermission(
    val manifestPermission: String,
    @StringRes val title: Int,
    @StringRes val message: Int,
    @StringRes val allow: Int,
    @StringRes val settingsTitle: Int,
    @StringRes val settingsMessage: Int,
) {
    Camera(
        Manifest.permission.CAMERA,
        R.string.permission_camera_title,
        R.string.permission_camera_message,
        R.string.permission_camera_allow,
        R.string.permission_camera_settings_title,
        R.string.permission_camera_settings_message,
    ),
    Microphone(
        Manifest.permission.RECORD_AUDIO,
        R.string.permission_microphone_title,
        R.string.permission_microphone_message,
        R.string.permission_microphone_allow,
        R.string.permission_microphone_settings_title,
        R.string.permission_microphone_settings_message,
    ),
    Notifications(
        POST_NOTIFICATIONS_PERMISSION,
        R.string.permission_notifications_title,
        R.string.permission_notifications_message,
        R.string.permission_notifications_allow,
        R.string.permission_notifications_settings_title,
        R.string.permission_notifications_settings_message,
    ),
}

fun RuntimeAppPermission.required(): Boolean =
    this != RuntimeAppPermission.Notifications ||
        Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU

interface RuntimePermissionControl {
    fun permissionDenied(permission: RuntimeAppPermission): Boolean
}

fun RuntimeAppPermission.granted(context: Context): Boolean =
    if ((context.applicationContext as? RuntimePermissionControl)?.permissionDenied(this) == true) {
        false
    } else if (this == RuntimeAppPermission.Notifications) {
        NotificationManagerCompat.from(context).areNotificationsEnabled()
    } else {
        ContextCompat.checkSelfPermission(context, manifestPermission) ==
            PackageManager.PERMISSION_GRANTED
    }

fun RuntimeAppPermission.shouldShowRationale(activity: Activity?): Boolean =
    required() && activity?.shouldShowRequestPermissionRationale(manifestPermission) == true

private fun RuntimeAppPermission.openSettings(context: Context) {
    context.openSettingsFor(
        op =
            when (this) {
                RuntimeAppPermission.Camera -> AppOpsManager.OPSTR_CAMERA
                RuntimeAppPermission.Microphone -> AppOpsManager.OPSTR_RECORD_AUDIO
                RuntimeAppPermission.Notifications -> NOTIFICATIONS_OP
            },
        granted = { granted(context) },
        settings =
            if (this == RuntimeAppPermission.Notifications) {
                context.notificationSettings()
            } else {
                context.appSettings()
            },
    )
}

fun openNotificationSettings(context: Context) {
    context.startActivity(context.notificationSettings())
}

fun openAppSettings(context: Context) {
    context.startActivity(context.appSettings())
}

fun openOverlaySettings(context: Context) {
    context.openSettingsFor(
        op = AppOpsManager.OPSTR_SYSTEM_ALERT_WINDOW,
        granted = { Settings.canDrawOverlays(context) },
        settings = Intent(Settings.ACTION_MANAGE_OVERLAY_PERMISSION, context.packageUri()),
    )
}

private fun Context.notificationSettings() =
    Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS)
        .putExtra(Settings.EXTRA_APP_PACKAGE, packageName)

private fun Context.appSettings() =
    Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, packageUri())

private fun Context.packageUri() = Uri.fromParts("package", packageName, null)

enum class PermissionOutcome {
    Granted,
    Denied,
    Cancelled,
}

data class PermissionPrime(
    val permission: RuntimeAppPermission,
    val permanentlyDenied: Boolean,
    val waitingForSettings: Boolean = false,
)

class RuntimePermissionRequester(
    private val preferences: FirstRunPreferences,
    private val isGranted: (RuntimeAppPermission) -> Boolean,
    private val shouldShowRationale: (RuntimeAppPermission) -> Boolean,
    private val launch: (RuntimeAppPermission) -> Unit,
    private val openSettings: (RuntimeAppPermission) -> Unit,
    private val timeSource: TimeSource = TimeSource.Monotonic,
) {
    var prime by mutableStateOf<PermissionPrime?>(null)
        private set

    private var continuation: ((PermissionOutcome) -> Unit)? = null
    private var asked: TimeMark? = null
    private var rationaleBefore = false

    fun ask(permission: RuntimeAppPermission, onResult: (PermissionOutcome) -> Unit) {
        if (isGranted(permission)) {
            remember(permission, PermissionMemory.Fresh)
            onResult(PermissionOutcome.Granted)
            return
        }
        prime = PermissionPrime(permission, permanentlyDenied(permission))
        continuation = onResult
    }

    /** For what Cap can do without: once turned down it isn't brought up again. */
    fun askOnce(permission: RuntimeAppPermission, onResult: (PermissionOutcome) -> Unit) {
        if (wasRefused(permission)) {
            onResult(PermissionOutcome.Denied)
            return
        }
        ask(permission) { outcome ->
            if (outcome != PermissionOutcome.Granted) {
                preferences.turnDown(permission.manifestPermission)
            }
            onResult(outcome)
        }
    }

    /** At the moment it would be used. A no is remembered, closing the question isn't one. */
    fun askUnlessRefused(
        permission: RuntimeAppPermission,
        onResult: (PermissionOutcome) -> Unit,
    ) {
        if (wasRefused(permission)) {
            onResult(PermissionOutcome.Denied)
            return
        }
        ask(permission) { outcome ->
            if (outcome == PermissionOutcome.Denied) {
                preferences.turnDown(permission.manifestPermission)
            }
            onResult(outcome)
        }
    }

    fun wasRefused(permission: RuntimeAppPermission): Boolean =
        !isGranted(permission) && preferences.turnedDown(permission.manifestPermission)

    fun allow() {
        val current = prime ?: return
        if (current.permanentlyDenied) {
            prime = current.copy(waitingForSettings = true)
            openSettings(current.permission)
        } else {
            askAndroid(current.permission)
        }
    }

    private fun askAndroid(permission: RuntimeAppPermission) {
        rationaleBefore = shouldShowRationale(permission)
        asked = timeSource.markNow()
        launch(permission)
    }

    fun notNow() {
        finish(PermissionOutcome.Denied)
    }

    fun dismiss() {
        finish(PermissionOutcome.Cancelled)
    }

    fun result(grants: Map<String, Boolean>) {
        val current = prime ?: return
        val permission = current.permission
        if (grants.isNotEmpty() && permission.manifestPermission !in grants) return
        if (isGranted(permission)) {
            remember(permission, PermissionMemory.Fresh)
            finish(PermissionOutcome.Granted)
            return
        }
        val answeredIn = asked?.elapsedNow() ?: Duration.INFINITE
        remember(
            permission,
            memory(permission)
                .afterRefusal(rationaleBefore, shouldShowRationale(permission), answeredIn),
        )
        val androidWasSilent =
            current.permanentlyDenied || answeredIn < PermissionMemory.FASTEST_ANSWER
        if (androidWasSilent && permanentlyDenied(permission)) {
            prime = current.copy(permanentlyDenied = true)
        } else {
            finish(PermissionOutcome.Denied)
        }
    }

    /**
     * Still off keeps the way to Settings on screen. "Ask every time" also reads as off, so Android
     * is asked again: it shows its dialog for that choice and nothing at all for a real no.
     */
    fun resumed() {
        val current = prime ?: return
        if (!current.waitingForSettings) return
        if (isGranted(current.permission)) {
            remember(current.permission, PermissionMemory.Fresh)
            finish(PermissionOutcome.Granted)
        } else {
            prime = current.copy(waitingForSettings = false)
            if (current.permission.required()) askAndroid(current.permission)
        }
    }

    internal fun permanentlyDenied(permission: RuntimeAppPermission): Boolean =
        (!permission.required() && !isGranted(permission)) ||
            (memory(permission) == PermissionMemory.Blocked &&
                !isGranted(permission) &&
                !shouldShowRationale(permission))

    private fun memory(permission: RuntimeAppPermission) =
        preferences.permissionMemory(permission.manifestPermission)

    private fun remember(permission: RuntimeAppPermission, memory: PermissionMemory) {
        if (memory(permission) != memory) {
            preferences.setPermissionMemory(permission.manifestPermission, memory)
        }
    }

    private fun finish(result: PermissionOutcome) {
        val callback = continuation
        continuation = null
        prime = null
        callback?.invoke(result)
    }
}

private class RequesterReference {
    var requester: RuntimePermissionRequester? = null
}

@Composable
fun rememberRuntimePermissionRequester(
    preferences: FirstRunPreferences
): RuntimePermissionRequester {
    val context = LocalContext.current
    val activity = LocalActivity.current
    val reference = remember { RequesterReference() }
    val launcher =
        rememberLauncherForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) {
            reference.requester?.result(it)
        }
    val requester =
        remember(context, activity, preferences) {
            RuntimePermissionRequester(
                    preferences = preferences,
                    isGranted = { it.granted(context) },
                    shouldShowRationale = { it.shouldShowRationale(activity) },
                    launch = { launcher.launch(arrayOf(it.manifestPermission)) },
                    openSettings = { it.openSettings(context) },
                )
                .also { reference.requester = it }
        }
    LifecycleEventEffect(Lifecycle.Event.ON_RESUME) { requester.resumed() }
    return requester
}

@Composable
fun RuntimePermissionPrimeSheet(requester: RuntimePermissionRequester) {
    var answered by remember { mutableIntStateOf(0) }
    val prime = requester.prime ?: return
    val permission = prime.permission
    val blocked = prime.permanentlyDenied
    // Not now has already slid the sheet away, and the next question may follow at once.
    key(answered) {
        PermissionContextSheet(
            title = stringResource(if (blocked) permission.settingsTitle else permission.title),
            detail =
                stringResource(if (blocked) permission.settingsMessage else permission.message),
            action =
                stringResource(
                    if (blocked) R.string.permission_open_settings else permission.allow
                ),
            onAllow = requester::allow,
            onNotNow = {
                answered++
                requester.notNow()
            },
            onDismiss = requester::dismiss,
        )
    }
}

/** Dismissing stops what was asked for. Not now carries on without the permission. */
@Composable
internal fun PermissionContextSheet(
    title: String,
    detail: String,
    action: String,
    onAllow: () -> Unit,
    onNotNow: () -> Unit,
    onDismiss: () -> Unit,
    picture: (@Composable () -> Unit)? = null,
) {
    var declined by remember { mutableStateOf(false) }
    CapSheet(
        onDismiss = { if (declined) onNotNow() else onDismiss() },
        title = title,
        closeLabel = null,
    ) {
        val sheet = this
        AnimatedContent(
            targetState = detail,
            transitionSpec = { fadeIn(CapMotion.smooth()) togetherWith fadeOut(CapMotion.fade()) },
            label = "permission",
        ) { shown ->
            Text(
                shown,
                Modifier.fillMaxWidth(),
                color = CapTheme.colors.onCanvasSecondary,
                style = CapType.bodyText,
            )
        }
        if (picture != null) {
            Spacer(Modifier.height(16.dp))
            picture()
        }
        Column(Modifier.padding(top = 24.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            CapButton(action, onAllow, Modifier.fillMaxWidth())
            CapButton(
                stringResource(R.string.permission_not_now),
                {
                    declined = true
                    sheet.close()
                },
                Modifier.fillMaxWidth(),
                style = CapButtonStyle.Quiet,
            )
        }
    }
}
