package so.cap.mobile.features.studio

import androidx.annotation.DrawableRes
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.foundation.text.TextAutoSize
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.math.floor
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit

/** Minutes, seconds and hundredths, so stepping a single frame always changes what it says. */
internal fun exactTime(seconds: Double): String {
    val hundredths = floor(seconds.coerceAtLeast(0.0) * 100 + 1e-6).toLong()
    return "%d:%02d.%02d".format(hundredths / 6000, hundredths / 100 % 60, hundredths % 100)
}

@Composable
internal fun StudioTransport(
    model: StudioEditorModel,
    full: Boolean,
    onFull: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
) {
    val ready = enabled && !model.previewUnavailable
    val steps = animateFloatAsState(if (model.isPlaying) 0f else 1f, label = "studio frame steps")
    Row(modifier.padding(horizontal = 4.dp), verticalAlignment = Alignment.CenterVertically) {
        Clock(model, Modifier.weight(1f).padding(start = 12.dp))
        TransportButton(
            CapIcons.StepBack,
            stringResource(R.string.studio_step_back),
            { model.step(-1) },
            Modifier.graphicsLayer { alpha = steps.value },
            enabled = !model.isPlaying && ready,
            size = 20.dp,
            tint = CapTheme.colors.onCanvasSecondary,
        )
        val play = !model.isPlaying
        TransportButton(
            if (play) CapIcons.Play else CapIcons.Pause,
            stringResource(if (play) R.string.player_play else R.string.player_pause),
            model::togglePlay,
            Modifier.testTag("studio-play"),
            enabled = ready,
            size = 28.dp,
        )
        TransportButton(
            CapIcons.StepForward,
            stringResource(R.string.studio_step_forward),
            { model.step(1) },
            Modifier.graphicsLayer { alpha = steps.value },
            enabled = !model.isPlaying && ready,
            size = 20.dp,
            tint = CapTheme.colors.onCanvasSecondary,
        )
        Box(Modifier.weight(1f), contentAlignment = Alignment.CenterEnd) {
            TransportButton(
                if (full) CapIcons.ExitFullscreen else CapIcons.Fullscreen,
                stringResource(
                    if (full) R.string.player_close_fullscreen else R.string.player_fullscreen
                ),
                onFull,
                enabled = enabled,
            )
        }
    }
}

@Composable
private fun Clock(model: StudioEditorModel, modifier: Modifier) {
    val now = exactTime(model.outputTime)
    val total = exactTime(model.timeline.outputDuration).dropLast(3)
    val quiet = CapTheme.colors.onCanvasSecondary
    val spoken = stringResource(R.string.studio_time_spoken, now, total)
    val style = CapType.secondary.monospacedDigit().copy(color = Color.White)
    BasicText(
        buildAnnotatedString {
            append(now)
            withStyle(SpanStyle(color = quiet)) { append("  $total") }
        },
        modifier.semantics { contentDescription = spoken }.testTag("studio-time"),
        style = style,
        maxLines = 1,
        // At the largest text sizes both times still have to fit beside the player's buttons.
        autoSize = TextAutoSize.StepBased(SMALLEST_CLOCK, style.fontSize),
    )
}

@Composable
private fun TransportButton(
    @DrawableRes icon: Int,
    label: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    size: Dp = 22.dp,
    tint: Color = Color.White,
) {
    val alpha by animateFloatAsState(if (enabled) 1f else 0.35f, label = "studio transport")
    Box(
        modifier
            .size(48.dp)
            .clip(CircleShape)
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
            .semantics { contentDescription = label },
        contentAlignment = Alignment.Center,
    ) {
        Icon(
            painterResource(icon),
            null,
            Modifier.size(size).graphicsLayer { this.alpha = alpha },
            tint = tint,
        )
    }
}

private val SMALLEST_CLOCK = 9.sp
