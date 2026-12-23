package so.cap.mobile.features.permissions

import android.Manifest
import android.app.Activity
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
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.SheetValue
import androidx.compose.material3.Text
import androidx.compose.material3.rememberBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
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
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapTextAction
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

private const val POST_NOTIFICATIONS_PERMISSION = "android.permission.POST_NOTIFICATIONS"

enum class RuntimeAppPermission(
    val manifestPermission: String,
    @StringRes val title: Int,
    @StringRes val message: Int,
    @StringRes val allow: Int,
    @StringRes val settingsTitle: Int,
) {
    Camera(
        Manifest.permission.CAMERA,
        R.string.permission_camera_title,
        R.string.permission_camera_message,
        R.string.permission_camera_allow,
        R.string.permission_camera_settings_title,
    ),
    Microphone(
        Manifest.permission.RECORD_AUDIO,
        R.string.permission_microphone_title,
        R.string.permission_microphone_message,
        R.string.permission_microphone_allow,
        R.string.permission_microphone_settings_title,
    ),
    Notifications(
        POST_NOTIFICATIONS_PERMISSION,
        R.string.permission_notifications_title,
        R.string.permission_notifications_message,
        R.string.permission_notifications_allow,
        R.string.permission_notifications_settings_title,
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

fun openNotificationSettings(context: Context) {
    context.startActivity(
        Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS)
            .putExtra(Settings.EXTRA_APP_PACKAGE, context.packageName)
    )
}

fun openAppSettings(context: Context) {
    context.startActivity(
        Intent(
            Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
            Uri.fromParts("package", context.packageName, null),
        )
    )
}

fun openOverlaySettings(context: Context) {
    context.startActivity(
        Intent(
            Settings.ACTION_MANAGE_OVERLAY_PERMISSION,
            Uri.fromParts("package", context.packageName, null),
        )
    )
}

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

    fun allow() {
        val current = prime ?: return
        if (current.permanentlyDenied) {
            prime = current.copy(waitingForSettings = true)
            openSettings(current.permission)
        } else {
            rationaleBefore = shouldShowRationale(current.permission)
            asked = timeSource.markNow()
            launch(current.permission)
        }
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
        if (grants[permission.manifestPermission] == true || isGranted(permission)) {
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
        if (answeredIn < PermissionMemory.FASTEST_ANSWER && permanentlyDenied(permission)) {
            prime = current.copy(permanentlyDenied = true)
        } else {
            finish(PermissionOutcome.Denied)
        }
    }

    fun resumed() {
        val current = prime ?: return
        if (!current.waitingForSettings) return
        // Settings can also turn "Don't allow" into "Ask every time", which brings the dialog back.
        remember(current.permission, PermissionMemory.Fresh)
        if (isGranted(current.permission)) {
            finish(PermissionOutcome.Granted)
        } else {
            prime = PermissionPrime(current.permission, permanentlyDenied(current.permission))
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
                    openSettings = {
                        if (it == RuntimeAppPermission.Notifications) {
                            openNotificationSettings(context)
                        } else {
                            openAppSettings(context)
                        }
                    },
                )
                .also { reference.requester = it }
        }
    LifecycleEventEffect(Lifecycle.Event.ON_RESUME) { requester.resumed() }
    return requester
}

@Composable
fun RuntimePermissionPrimeSheet(requester: RuntimePermissionRequester) {
    val prime = requester.prime ?: return
    PermissionContextSheet(
        title =
            stringResource(
                if (prime.permanentlyDenied) prime.permission.settingsTitle
                else prime.permission.title
            ),
        detail =
            stringResource(
                if (prime.permanentlyDenied) R.string.permission_settings_message
                else prime.permission.message
            ),
        action =
            stringResource(
                if (prime.permanentlyDenied) R.string.permission_open_settings
                else prime.permission.allow
            ),
        onAllow = requester::allow,
        onNotNow = requester::notNow,
        onDismiss = requester::dismiss,
    )
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun PermissionContextSheet(
    title: String,
    detail: String,
    action: String,
    onAllow: () -> Unit,
    onNotNow: () -> Unit,
    onDismiss: () -> Unit,
) {
    ModalBottomSheet(
        onDismissRequest = onDismiss,
        shape = RoundedCornerShape(topStart = 24.dp, topEnd = 24.dp),
        containerColor = CapTheme.colors.canvas,
        contentColor = CapTheme.colors.onCanvas,
        dragHandle = null,
        sheetState =
            rememberBottomSheetState(
                SheetValue.Hidden,
                setOf(SheetValue.Hidden, SheetValue.Expanded),
            ),
    ) {
        Column(
            Modifier.fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = CapTheme.compactMargin)
                .padding(top = 10.dp, bottom = 8.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            val stacked = LocalDensity.current.fontScale >= 1.5f
            val close = stringResource(R.string.permission_close)
            if (stacked) CapTextAction(close, onDismiss, Modifier.align(Alignment.End))
            Row(
                Modifier.fillMaxWidth().heightIn(min = CapTheme.touchTarget),
                horizontalArrangement = Arrangement.spacedBy(12.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    title,
                    modifier = Modifier.weight(1f).semantics { heading() },
                    style = CapType.panelHeading,
                )
                if (!stacked) CapTextAction(close, onDismiss)
            }
            Text(
                detail,
                color = CapTheme.colors.onCanvasSecondary,
                style = CapType.bodyText,
                modifier = Modifier.padding(bottom = 8.dp),
            )
            CapPrimaryButton(action, onAllow, Modifier.fillMaxWidth())
            CapTextAction(
                stringResource(R.string.permission_not_now),
                onNotNow,
                Modifier.fillMaxWidth(),
            )
        }
    }
}
