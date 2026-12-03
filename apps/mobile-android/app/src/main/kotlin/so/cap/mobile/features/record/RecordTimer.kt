package so.cap.mobile.features.record

import androidx.compose.animation.core.EaseInOut
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import kotlin.time.Duration
import kotlin.time.Duration.Companion.seconds
import kotlin.time.TimeMark
import kotlinx.coroutines.delay
import so.cap.mobile.R

private val Warning = Color(0xFFFF9500)

@Composable
fun RecordTimer(startedAt: TimeMark, limit: Duration?, paused: Boolean = false) {
    var elapsed by remember { mutableStateOf(startedAt.elapsedNow()) }
    LaunchedEffect(startedAt, paused) {
        while (true) {
            elapsed = startedAt.elapsedNow()
            if (paused) break
            delay(1_000 - elapsed.inWholeMilliseconds % 1_000)
        }
    }
    val warning = limit != null && elapsed >= limit - WARNING_BEFORE_LIMIT
    val haptics = LocalHapticFeedback.current
    LaunchedEffect(warning) {
        if (warning) haptics.performHapticFeedback(HapticFeedbackType.Reject)
    }
    val pulse = rememberInfiniteTransition()
    val dot by
        pulse.animateFloat(
            initialValue = 1f,
            targetValue = 0.35f,
            animationSpec = infiniteRepeatable(tween(800, easing = EaseInOut), RepeatMode.Reverse),
        )
    val label = stringResource(R.string.recorder_recording)
    Row(
        Modifier.height(36.dp)
            .clip(CircleShape)
            .background(Color.White.copy(alpha = 0.16f))
            .padding(horizontal = 14.dp)
            .clearAndSetSemantics { contentDescription = label },
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Box(Modifier.size(8.dp).graphicsLayer { alpha = dot }.background(Color.Red, CircleShape))
        Text(
            recordingClock(elapsed.inWholeSeconds),
            style = MaterialTheme.typography.labelLarge.copy(fontFeatureSettings = "tnum"),
            fontWeight = FontWeight.SemiBold,
            color = if (warning) Warning else Color.White,
        )
        if (limit != null) {
            Text(
                "/ " + recordingClock(limit.inWholeSeconds),
                style = MaterialTheme.typography.labelLarge.copy(fontFeatureSettings = "tnum"),
                color = Color.White.copy(alpha = 0.6f),
            )
        }
    }
}

fun recordingClock(seconds: Long): String {
    val hours = seconds / 3_600
    val minutes = seconds % 3_600 / 60
    val rest = seconds % 60
    return if (hours > 0) "%d:%02d:%02d".format(hours, minutes, rest)
    else "%d:%02d".format(minutes, rest)
}

private val WARNING_BEFORE_LIMIT = 30.seconds
