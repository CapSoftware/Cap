package so.cap.mobile.features.home

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.pulltorefresh.PullToRefreshState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.capFloatingShadow
import so.cap.mobile.designsystem.drawCapHand
import so.cap.mobile.designsystem.rememberCapHaptics

// Pulling winds the hand once round its dial, and letting go sets it running.
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun RefreshDial(
    state: PullToRefreshState,
    isRefreshing: Boolean,
    modifier: Modifier = Modifier,
) {
    val colors = CapTheme.colors
    val turn = remember { Animatable(0f) }
    val haptics = rememberCapHaptics()
    val label = stringResource(R.string.library_refreshing)
    LaunchedEffect(isRefreshing) {
        if (isRefreshing) {
            turn.snapTo(0f)
            turn.animateTo(1f, infiniteRepeatable(tween(900, easing = LinearEasing)))
        }
    }
    val wound = state.distanceFraction >= 1f
    LaunchedEffect(wound) { if (wound && !isRefreshing) haptics.detent() }
    if (state.distanceFraction <= 0f && !isRefreshing) return
    Canvas(
        modifier
            .graphicsLayer {
                val shown = state.distanceFraction.coerceIn(0f, 1f)
                alpha = shown
                scaleX = 0.6f + 0.4f * shown
                scaleY = scaleX
                translationY = (state.distanceFraction * 56.dp.toPx()) - size.height
            }
            .capFloatingShadow(CircleShape)
            .background(if (colors.isDark) colors.quietFill else colors.canvas, CircleShape)
            .padding(7.dp)
            .size(30.dp)
            .semantics { if (isRefreshing) contentDescription = label }
    ) {
        val fraction = if (isRefreshing) turn.value else state.distanceFraction
        val radius = size.minDimension / 2
        drawMinuteDial(
            center,
            radius,
            colors.onCanvasSecondary,
            minutes = 12,
            alpha = { if (isRefreshing || it <= fraction * 12) 1f else 0.3f },
        )
        drawCapHand(
            tip = center,
            length = radius,
            color = colors.playhead,
            headWidth = 6.dp,
            stemWidth = 1.5.dp,
            angle = fraction * 360f,
        )
    }
}
