package so.cap.mobile.features.studio

import android.graphics.Paint
import android.graphics.Typeface
import android.text.TextPaint
import androidx.annotation.DrawableRes
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFontFamilyResolver
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import kotlin.math.floor
import kotlin.math.min
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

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
    val total = exactTime(model.timeline.outputDuration).dropLast(3)
    val quiet = CapTheme.colors.onCanvasSecondary.toArgb()
    val style = CapType.secondary
    val resources = LocalResources.current
    val face by LocalFontFamilyResolver.current.resolve(style.fontFamily, FontWeight.Normal)
    val density = LocalDensity.current
    val paint =
        remember(face, density) {
            TextPaint(Paint.ANTI_ALIAS_FLAG).apply {
                typeface = face as Typeface
                fontFeatureSettings = "tnum"
            }
        }
    val size = with(density) { style.fontSize.toPx() }
    // A screen reader is told of whole seconds while the video plays, and of every frame at rest.
    val spoken by
        remember(model) {
            derivedStateOf {
                exactTime(model.outputTime).let { if (model.isPlaying) it.dropLast(3) else it }
            }
        }
    // Drawn rather than composed: it changes with every frame of a drag and of playback.
    Box(
        modifier
            .height(with(density) { style.lineHeight.toDp() })
            .semantics {
                contentDescription = resources.getString(R.string.studio_time_spoken, spoken, total)
            }
            .testTag("studio-time")
            .graphicsLayer {}
            .drawBehind {
                val now = exactTime(model.outputTime)
                val both = "$now  $total"
                paint.textSize = size
                // At the largest text sizes both times still have to fit beside the player's
                // buttons.
                paint.textSize = size * min(1f, this.size.width / paint.measureText(both))
                val line = (this.size.height - paint.ascent() - paint.descent()) / 2
                val canvas = drawContext.canvas.nativeCanvas
                paint.color = quiet
                val apart = paint.measureText("$now  ")
                canvas.drawText(total, apart, line, paint)
                paint.color = android.graphics.Color.WHITE
                canvas.drawText(now, 0f, line, paint)
            }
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
