package so.cap.mobile.features.auth

import android.provider.Settings
import androidx.annotation.DrawableRes
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import so.cap.mobile.R
import so.cap.mobile.app.FirstRunPreferences
import so.cap.mobile.designsystem.CapHairline
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapTextAction
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.features.permissions.PermissionContextSheet
import so.cap.mobile.features.permissions.RuntimeAppPermission
import so.cap.mobile.features.permissions.RuntimePermissionPrimeSheet
import so.cap.mobile.features.permissions.granted
import so.cap.mobile.features.permissions.openOverlaySettings
import so.cap.mobile.features.permissions.rememberRuntimePermissionRequester

@Composable
fun FirstRunScreen(preferences: FirstRunPreferences, onContinue: () -> Unit) {
    val context = LocalContext.current
    val requester = rememberRuntimePermissionRequester(preferences)
    var refresh by remember { mutableIntStateOf(0) }
    LifecycleEventEffect(Lifecycle.Event.ON_RESUME) { refresh++ }
    var explainOverlay by rememberSaveable { mutableStateOf(false) }
    val priming = requester.prime
    val runtimeStates =
        remember(refresh, priming != null) {
            RuntimeAppPermission.entries.associateWith { it.granted(context) }
        }
    val overlayGranted = remember(refresh, explainOverlay) { Settings.canDrawOverlays(context) }

    Surface(modifier = Modifier.fillMaxSize(), color = CapTheme.colors.canvas) {
        EntryPage(
            body = {
                Spacer(Modifier.height(6.dp))
                EntryHeading(
                    stringResource(R.string.first_run_title),
                    stringResource(R.string.first_run_message),
                    style = CapType.section.copy(fontSize = 34.sp, lineHeight = 39.sp),
                )
                Spacer(Modifier.height(24.dp))
                PermissionRow(
                    R.drawable.ic_cap_mic,
                    stringResource(R.string.first_run_microphone),
                    stringResource(R.string.first_run_microphone_detail),
                    runtimeStates[RuntimeAppPermission.Microphone] == true,
                    requester.permanentlyDenied(RuntimeAppPermission.Microphone),
                ) {
                    requester.ask(RuntimeAppPermission.Microphone) {}
                }
                PermissionRow(
                    R.drawable.ic_cap_camera,
                    stringResource(R.string.first_run_camera),
                    stringResource(R.string.first_run_camera_detail),
                    runtimeStates[RuntimeAppPermission.Camera] == true,
                    requester.permanentlyDenied(RuntimeAppPermission.Camera),
                ) {
                    requester.ask(RuntimeAppPermission.Camera) {}
                }
                PermissionRow(
                    R.drawable.ic_entry_notifications,
                    stringResource(R.string.first_run_notifications),
                    stringResource(R.string.first_run_notifications_detail),
                    runtimeStates[RuntimeAppPermission.Notifications] == true,
                    requester.permanentlyDenied(RuntimeAppPermission.Notifications),
                ) {
                    requester.ask(RuntimeAppPermission.Notifications) {}
                }
                PermissionRow(
                    R.drawable.ic_entry_overlay,
                    stringResource(R.string.first_run_overlay),
                    stringResource(R.string.first_run_overlay_detail),
                    overlayGranted,
                ) {
                    explainOverlay = true
                }
                PermissionRow(
                    R.drawable.ic_entry_capture,
                    stringResource(R.string.first_run_screen_capture),
                    stringResource(R.string.first_run_screen_capture_detail),
                )
            },
            actions = {
                if (priming == null && !explainOverlay) {
                    CapPrimaryButton(
                        stringResource(R.string.sign_in_continue),
                        onContinue,
                        Modifier.fillMaxWidth(),
                    )
                    CapTextAction(
                        stringResource(R.string.permission_not_now),
                        onContinue,
                        Modifier.fillMaxWidth(),
                    )
                }
            },
        )
    }
    RuntimePermissionPrimeSheet(requester)
    if (explainOverlay) {
        PermissionContextSheet(
            title = stringResource(R.string.first_run_overlay_title),
            detail = stringResource(R.string.first_run_overlay_message),
            action = stringResource(R.string.permission_open_settings),
            onAllow = {
                explainOverlay = false
                openOverlaySettings(context)
            },
            onNotNow = { explainOverlay = false },
            onDismiss = { explainOverlay = false },
        )
    }
}

@Composable
private fun PermissionRow(
    @DrawableRes icon: Int,
    title: String,
    detail: String,
    allowed: Boolean = false,
    blocked: Boolean = false,
    onAllow: (() -> Unit)? = null,
) {
    val colors = CapTheme.colors
    val stacked = LocalDensity.current.fontScale >= 1.5f
    Row(
        Modifier.fillMaxWidth().heightIn(min = 75.dp).padding(vertical = 10.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(painterResource(icon), null, Modifier.size(22.dp), tint = colors.onCanvas)
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(title, style = CapType.control, color = colors.onCanvas)
            Text(detail, style = CapType.secondary, color = colors.onCanvasSecondary)
            if (stacked) {
                Spacer(Modifier.height(6.dp))
                PermissionAction(title, allowed, blocked, onAllow)
            }
        }
        if (!stacked) PermissionAction(title, allowed, blocked, onAllow)
    }
    CapHairline()
}

@Composable
private fun PermissionAction(
    title: String,
    allowed: Boolean,
    blocked: Boolean,
    onAllow: (() -> Unit)?,
) {
    val colors = CapTheme.colors
    when {
        onAllow == null ->
            Text(
                stringResource(R.string.first_run_each_time),
                color = colors.onCanvasSecondary,
                style = CapType.secondary,
                textAlign = TextAlign.End,
            )
        allowed ->
            Icon(
                painterResource(R.drawable.ic_cap_check),
                stringResource(R.string.first_run_granted, title),
                Modifier.size(24.dp),
                tint = colors.link,
            )
        else -> {
            val label =
                stringResource(
                    if (blocked) R.string.first_run_settings_label
                    else R.string.first_run_allow_label,
                    title,
                )
            Surface(
                onClick = onAllow,
                modifier =
                    Modifier.widthIn(min = 82.dp).heightIn(min = CapTheme.touchTarget).semantics {
                        contentDescription = label
                        role = Role.Button
                    },
                color = if (CapTheme.isDark) colors.selectedTray else colors.panel,
                shape = RoundedCornerShape(CapTheme.controlRadius),
            ) {
                Box(
                    Modifier.padding(horizontal = 10.dp, vertical = 8.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        stringResource(
                            if (blocked) R.string.first_run_settings else R.string.first_run_allow
                        ),
                        style = CapType.secondary,
                        color = colors.link,
                        textAlign = TextAlign.Center,
                    )
                }
            }
        }
    }
}
