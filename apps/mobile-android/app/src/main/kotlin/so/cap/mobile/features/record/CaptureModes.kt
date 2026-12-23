package so.cap.mobile.features.record

import androidx.annotation.DrawableRes
import androidx.annotation.StringRes
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.scale
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack
import so.cap.kit.StudioZoom
import so.cap.mobile.R
import so.cap.mobile.features.studio.StudioStage

private val ModeGlass = Color.White.copy(alpha = 0.16f)

enum class CaptureMode(
    @StringRes val title: Int,
    @StringRes val shortTitle: Int,
    @DrawableRes val icon: Int,
) {
    INSTANT(
        R.string.recorder_mode_instant,
        R.string.recorder_mode_instant_short,
        R.drawable.ic_bolt,
    ),
    STUDIO(R.string.recorder_mode_studio, R.string.recorder_mode_studio_short, R.drawable.ic_movie),
    SCREENSHOT(
        R.string.recorder_mode_screenshot,
        R.string.recorder_mode_screenshot_short,
        R.drawable.ic_screenshot_frame,
    ),
}

@Composable
fun CaptureModeSwitch(
    mode: CaptureMode,
    compact: Boolean,
    onChoose: (CaptureMode) -> Unit,
    modifier: Modifier = Modifier,
) {
    val haptics = LocalHapticFeedback.current
    Row(
        modifier.clip(CircleShape).background(ModeGlass).padding(4.dp).animateContentSize(),
        horizontalArrangement = Arrangement.spacedBy(2.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        CaptureMode.entries.forEach { option ->
            val chosen = option == mode
            val fill by
                animateColorAsState(
                    if (chosen) Color.White else Color.Transparent,
                    label = "mode-fill",
                )
            val ink by
                animateColorAsState(if (chosen) Color.Black else Color.White, label = "mode-ink")
            val bump by
                animateFloatAsState(
                    if (chosen) 1f else 0.96f,
                    spring(Spring.DampingRatioMediumBouncy, Spring.StiffnessMedium),
                    label = "mode-bump",
                )
            val title = stringResource(option.title)
            Row(
                Modifier.height(36.dp)
                    .scale(bump)
                    .clip(CircleShape)
                    .background(fill)
                    .clickable(role = Role.Tab) {
                        if (!chosen) haptics.performHapticFeedback(HapticFeedbackType.SegmentTick)
                        onChoose(option)
                    }
                    .padding(horizontal = if (chosen || !compact) 12.dp else 10.dp)
                    .clearAndSetSemantics {
                        contentDescription = title
                        selected = chosen
                    },
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Icon(
                    painterResource(option.icon),
                    contentDescription = null,
                    modifier = Modifier.size(16.dp),
                    tint = ink,
                )
                if (chosen || !compact) {
                    Text(
                        stringResource(option.shortTitle),
                        style = MaterialTheme.typography.labelLarge,
                        fontWeight = FontWeight.SemiBold,
                        color = ink,
                        maxLines = 1,
                        softWrap = false,
                    )
                }
            }
        }
    }
}

@Composable
fun StudioModePanel(
    camera: Boolean,
    microphone: Boolean,
    onToggleCamera: () -> Unit,
    onToggleMicrophone: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    onResume: (() -> Unit)? = null,
    cameraPreview: (@Composable (Modifier) -> Unit)? = null,
) {
    Column(
        modifier.padding(horizontal = 28.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(20.dp),
    ) {
        StudioStage(
            project =
                PanelProject.copy(
                    recording =
                        PanelProject.recording.copy(camera = if (camera) PanelCamera else null)
                ),
            zoom = { StudioZoom.NONE },
            modifier = Modifier.widthIn(max = 220.dp).fillMaxWidth().aspectRatio(0.62f),
            camera = cameraPreview,
        ) {
            YourScreen(it)
        }
        PanelText(R.string.studio_panel_title, R.string.studio_panel_message)
        Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            ToggleChip(
                on = camera,
                onIcon = R.drawable.ic_videocam,
                offIcon = R.drawable.ic_videocam_off,
                onLabel = R.string.studio_panel_camera_on,
                offLabel = R.string.studio_panel_camera_off,
                enabled = enabled,
                onClick = onToggleCamera,
            )
            ToggleChip(
                on = microphone,
                onIcon = R.drawable.ic_graphic_eq,
                offIcon = R.drawable.ic_mic_off,
                onLabel = R.string.recorder_microphone_on,
                offLabel = R.string.recorder_microphone_off,
                enabled = enabled,
                onClick = onToggleMicrophone,
            )
        }
        if (onResume != null) {
            TextButton(onClick = onResume) {
                Icon(
                    painterResource(R.drawable.ic_movie),
                    null,
                    Modifier.size(18.dp),
                    tint = Color.White,
                )
                Text(
                    stringResource(R.string.studio_panel_resume),
                    Modifier.padding(start = 8.dp),
                    color = Color.White,
                    fontWeight = FontWeight.SemiBold,
                )
            }
        }
    }
}

private val PanelCamera = StudioTrack(720, 1280)

private val PanelProject =
    StudioProject(
        id = "",
        title = "",
        createdAt = 0,
        recording = StudioRecording(1.0, StudioTrack(1080, 2340), PanelCamera, true),
    )

@Composable
private fun YourScreen(modifier: Modifier) {
    Box(modifier.background(Color(0xFF1C1C1E)), contentAlignment = Alignment.Center) {
        Icon(
            painterResource(R.drawable.ic_smartphone),
            contentDescription = null,
            modifier = Modifier.size(30.dp),
            tint = Color.White.copy(alpha = 0.5f),
        )
    }
}

@Composable
fun PanelText(@StringRes title: Int, @StringRes message: Int) {
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Text(
            stringResource(title),
            modifier = Modifier.semantics { heading() },
            style = MaterialTheme.typography.titleLarge,
            color = Color.White,
            textAlign = TextAlign.Center,
        )
        Text(
            stringResource(message),
            style = MaterialTheme.typography.bodyMedium,
            color = Color.White.copy(alpha = 0.7f),
            textAlign = TextAlign.Center,
        )
    }
}

@Composable
fun ToggleChip(
    on: Boolean,
    @DrawableRes onIcon: Int,
    @DrawableRes offIcon: Int,
    @StringRes onLabel: Int,
    @StringRes offLabel: Int,
    enabled: Boolean = true,
    onClick: () -> Unit,
) {
    val haptics = LocalHapticFeedback.current
    val fill by animateColorAsState(if (on) Color.White else ModeGlass, label = "chip-fill")
    val ink by animateColorAsState(if (on) Color.Black else Color.White, label = "chip-ink")
    Row(
        Modifier.clip(CircleShape)
            .background(fill)
            .clickable(enabled = enabled, role = Role.Switch) {
                haptics.performHapticFeedback(
                    if (on) HapticFeedbackType.ToggleOff else HapticFeedbackType.ToggleOn
                )
                onClick()
            }
            .padding(horizontal = 14.dp, vertical = 9.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Icon(
            painterResource(if (on) onIcon else offIcon),
            contentDescription = null,
            modifier = Modifier.size(16.dp),
            tint = ink,
        )
        Text(
            stringResource(if (on) onLabel else offLabel),
            style = MaterialTheme.typography.labelMedium,
            fontWeight = FontWeight.SemiBold,
            color = ink,
        )
    }
}

@Composable
fun DashedPhone(modifier: Modifier = Modifier, content: @Composable () -> Unit) {
    Box(
        modifier.size(width = 112.dp, height = 200.dp).drawBehind {
            drawRoundRect(
                color = Color.White.copy(alpha = 0.35f),
                cornerRadius = CornerRadius(34.dp.toPx()),
                style =
                    Stroke(
                        width = 2.dp.toPx(),
                        pathEffect =
                            PathEffect.dashPathEffect(floatArrayOf(7.dp.toPx(), 7.dp.toPx())),
                    ),
            )
        },
        contentAlignment = Alignment.Center,
    ) {
        content()
    }
}
