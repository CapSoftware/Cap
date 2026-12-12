package so.cap.mobile.features.record

import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.scale
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import so.cap.mobile.R

val RecordRed = Color(0xFFFF3B30)

@Composable
fun RecordButton(
    isRecording: Boolean,
    isBusy: Boolean,
    enabled: Boolean,
    isCancelling: Boolean = false,
    onClick: () -> Unit,
) {
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val scale by animateFloatAsState(if (pressed) 0.92f else 1f, spring(stiffness = 900f))
    val side by animateDpAsState(if (isRecording) 32.dp else 64.dp, spring(dampingRatio = 0.8f))
    val corner by animateDpAsState(if (isRecording) 8.dp else 32.dp, spring(dampingRatio = 0.8f))
    val label =
        stringResource(
            when {
                isCancelling -> R.string.action_cancel
                isRecording -> R.string.recorder_stop
                else -> R.string.recorder_start
            }
        )
    Box(
        Modifier.size(88.dp)
            .scale(scale)
            .clip(CircleShape)
            .clickable(
                interactionSource = interaction,
                indication = null,
                enabled = enabled,
                role = Role.Button,
                onClick = onClick,
            )
            .semantics { contentDescription = label },
        contentAlignment = Alignment.Center,
    ) {
        Box(Modifier.size(80.dp).border(5.dp, Color.White, CircleShape))
        Box(Modifier.size(side).clip(RoundedCornerShape(corner)).background(RecordRed))
        if (isBusy) CircularProgressIndicator(Modifier.size(28.dp), color = Color.White)
    }
}
