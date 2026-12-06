package so.cap.mobile.features.auth

import android.provider.Settings
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.blur
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import so.cap.mobile.R
import so.cap.mobile.app.FirstRunPreferences
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.features.permissions.RuntimeAppPermission
import so.cap.mobile.features.permissions.RuntimePermissionPrimeSheet
import so.cap.mobile.features.permissions.granted
import so.cap.mobile.features.permissions.openOverlaySettings
import so.cap.mobile.features.permissions.rememberRuntimePermissionRequester

@Composable
fun FirstRunScreen(preferences: FirstRunPreferences, onContinue: () -> Unit) {
    val context = androidx.compose.ui.platform.LocalContext.current
    val requester = rememberRuntimePermissionRequester(preferences)
    var refresh by remember { mutableIntStateOf(0) }
    LifecycleEventEffect(Lifecycle.Event.ON_RESUME) { refresh++ }
    val priming = requester.prime
    val runtimeStates =
        remember(refresh, priming != null) {
            RuntimeAppPermission.entries.associateWith { it.granted(context) }
        }
    val overlayGranted = remember(refresh, priming != null) { Settings.canDrawOverlays(context) }

    Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        val topInset =
            WindowInsets.safeDrawing
                .only(WindowInsetsSides.Top)
                .asPaddingValues()
                .calculateTopPadding()
        val scroll = rememberScrollState()
        Box(
            Modifier.fillMaxSize()
                .windowInsetsPadding(
                    WindowInsets.safeDrawing.only(
                        WindowInsetsSides.Horizontal + WindowInsetsSides.Bottom
                    )
                )
        ) {
            Column(
                Modifier.fillMaxSize().verticalScroll(scroll),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                SkyHero(
                    FirstRunSky,
                    Modifier.fillMaxWidth().height(FIRST_RUN_HERO_HEIGHT + topInset),
                    topInset,
                )
                Column(
                    Modifier.fillMaxWidth().padding(horizontal = CapTheme.pageMargin),
                    horizontalAlignment = Alignment.Start,
                ) {
                    Spacer(Modifier.height(8.dp))
                    Text(
                        stringResource(R.string.first_run_title),
                        modifier = Modifier.semantics { heading() },
                        style = CapType.screenTitle,
                    )
                    Spacer(Modifier.height(8.dp))
                    Text(
                        stringResource(R.string.first_run_message),
                        color = CapTheme.colors.textSecondary,
                        style = CapType.body,
                    )
                    Spacer(Modifier.height(44.dp))
                    PermissionRow(
                        title = stringResource(R.string.first_run_overlay),
                        detail = stringResource(R.string.first_run_overlay_detail),
                        allowed = overlayGranted,
                        first = true,
                        onAllow = { openOverlaySettings(context) },
                    )
                    PermissionRow(
                        title = stringResource(R.string.first_run_microphone),
                        detail = stringResource(R.string.first_run_microphone_detail),
                        allowed = runtimeStates[RuntimeAppPermission.Microphone] == true,
                        onAllow = { requester.ask(RuntimeAppPermission.Microphone) {} },
                    )
                    PermissionRow(
                        title = stringResource(R.string.first_run_camera),
                        detail = stringResource(R.string.first_run_camera_detail),
                        allowed = runtimeStates[RuntimeAppPermission.Camera] == true,
                        onAllow = { requester.ask(RuntimeAppPermission.Camera) {} },
                    )
                    PermissionRow(
                        title = stringResource(R.string.first_run_notifications),
                        detail = stringResource(R.string.first_run_notifications_detail),
                        allowed = runtimeStates[RuntimeAppPermission.Notifications] == true,
                        onAllow = { requester.ask(RuntimeAppPermission.Notifications) {} },
                    )
                    PermissionRow(
                        title = stringResource(R.string.first_run_screen_capture),
                        detail = stringResource(R.string.first_run_screen_capture_detail),
                        allowed = null,
                        last = true,
                        onAllow = {},
                    )
                    Spacer(Modifier.height(34.dp))
                    CapPrimaryButton(
                        onClick = onContinue,
                        modifier = Modifier.fillMaxWidth(),
                        height = 56.dp,
                    ) {
                        Text(stringResource(R.string.sign_in_continue))
                    }
                    Spacer(Modifier.height(32.dp))
                }
            }
            StatusBarScrim(scroll, topInset, FIRST_RUN_HERO_HEIGHT)
        }
    }
    RuntimePermissionPrimeSheet(requester)
}

@Composable
private fun PermissionRow(
    title: String,
    detail: String,
    allowed: Boolean?,
    first: Boolean = false,
    last: Boolean = false,
    onAllow: () -> Unit,
) {
    Column {
        if (first) Hairline()
        Row(
            Modifier.fillMaxWidth().heightIn(min = 66.dp).padding(vertical = 10.dp),
            horizontalArrangement = Arrangement.spacedBy(16.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Column(Modifier.weight(1f)) {
                Text(title, style = CapType.rowTitle)
                Text(detail, color = CapTheme.colors.textSecondary, style = CapType.metadata)
            }
            when (allowed) {
                true -> Allowed()
                false -> SmallAllowButton(title, onAllow)
                null ->
                    Text(
                        stringResource(R.string.first_run_each_time),
                        color = CapTheme.colors.textSecondary,
                        style = CapType.metadata,
                    )
            }
        }
        if (last) Hairline() else Hairline()
    }
}

@Composable
private fun Hairline() {
    Box(Modifier.fillMaxWidth().height(CapTheme.hairline).background(CapTheme.colors.hairline))
}

@Composable
private fun Allowed() {
    Row(
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(
            painterResource(R.drawable.ic_cap_check),
            contentDescription = null,
            modifier = Modifier.size(18.dp),
            tint = CapTheme.colors.blue,
        )
        Text(stringResource(R.string.first_run_allowed), style = CapType.metadataStrong)
    }
}

@Composable
private fun SmallAllowButton(title: String, onClick: () -> Unit) {
    OutlinedButton(
        onClick = onClick,
        modifier = Modifier.height(44.dp).semantics { contentDescription = "Allow $title" },
        shape = RoundedCornerShape(CapTheme.controlRadius),
    ) {
        Text(stringResource(R.string.first_run_allow), style = CapType.metadataStrong)
    }
}

private val FirstRunSky =
    SkyScene(
        width = 412f,
        height = 340f,
        skyStop = 0.45f,
        paleStop = 0.82f,
        ringCentreY = 150f,
        ringRadii = listOf(64f, 112f, 180f, 270f),
        clouds =
            listOf(
                SkyCloud(
                    left = 262f,
                    top = 70f,
                    blur = 8f,
                    puffs =
                        listOf(
                            SkyPuff(0f, 52f, 200f, 44f, CLOUD_SHADE),
                            SkyPuff(20f, 30f, 70f, 66f),
                            SkyPuff(66f, 0f, 96f, 96f),
                        ),
                ),
                SkyCloud(
                    left = -70f,
                    top = 150f,
                    blur = 9f,
                    puffs =
                        listOf(
                            SkyPuff(10f, 66f, 240f, 54f, CLOUD_SHADE),
                            SkyPuff(36f, 36f, 90f, 84f),
                            SkyPuff(100f, 0f, 120f, 116f),
                        ),
                ),
                SkyCloud(
                    left = -60f,
                    top = 236f,
                    blur = 13f,
                    meetsLightPage = true,
                    puffs =
                        listOf(
                            SkyPuff(0f, 56f, 532f, 94f, CLOUD_BASE, rounded = false),
                            SkyPuff(20f, 22f, 150f, 120f),
                            SkyPuff(140f, 36f, 170f, 110f),
                            SkyPuff(270f, 8f, 150f, 130f),
                            SkyPuff(390f, 34f, 130f, 110f),
                        ),
                ),
            ),
        fadeFrom = 0.72f,
        logoTop = 114f,
        logoSize = 72f,
    )

private val FIRST_RUN_HERO_HEIGHT = 340.dp
