package so.cap.mobile.features.record

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.calculateZoom
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.setProgress
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.unit.dp
import java.text.NumberFormat
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.rememberCapHaptics

internal class FinderControls(
    val shown: Boolean,
    val grid: Boolean,
    val onGrid: (Boolean) -> Unit,
    val zoom: Float,
    val zooms: ClosedFloatingPointRange<Float>,
    val onZoom: (Float) -> Unit,
    val onFocus: (x: Float, y: Float, width: Int, height: Int) -> Unit,
)

private val Shade = Color.Black.copy(alpha = .38f)
private const val CLOSER = 2f

/** Lies over the viewfinder: pinch to zoom, tap to focus, thirds to compose by. */
@Composable
internal fun FinderTools(controls: FinderControls, modifier: Modifier = Modifier) {
    val latest by rememberUpdatedState(controls)
    val haptics = rememberCapHaptics()
    val shown by
        animateFloatAsState(if (controls.shown) 1f else 0f, CapMotion.fade(), label = "finder")
    val grid by
        animateFloatAsState(if (controls.grid) 1f else 0f, CapMotion.fade(), label = "thirds")
    var aim by remember { mutableStateOf<Aim?>(null) }
    val ring = remember { Animatable(0f) }
    LaunchedEffect(aim) {
        if (aim == null) return@LaunchedEffect
        ring.snapTo(0f)
        ring.animateTo(1f, CapMotion.bouncy())
        ring.animateTo(2f, CapMotion.gentle())
        aim = null
    }
    Box(
        modifier
            .fillMaxSize()
            .pointerInput(Unit) {
                awaitEachGesture {
                    val down = awaitFirstDown()
                    var moved = false
                    var pinched = false
                    do {
                        val event = awaitPointerEvent()
                        val fingers = event.changes.count { it.pressed }
                        if (fingers > 1) {
                            pinched = true
                            val now = latest
                            val by = event.calculateZoom()
                            if (now.shown && by != 1f) {
                                val before = now.zoom
                                val after = (before * by).coerceIn(now.zooms)
                                if ((before - 1f) * (after - 1f) < 0f) haptics.detent()
                                now.onZoom(after)
                            }
                            event.changes.forEach { it.consume() }
                        }
                        val change = event.changes.firstOrNull { it.id == down.id }
                        if (
                            change == null ||
                                change.isConsumed && !pinched ||
                                (change.position - down.position).getDistance() >
                                    viewConfiguration.touchSlop
                        )
                            moved = true
                    } while (event.changes.any { it.pressed })
                    if (!moved && !pinched && latest.shown) {
                        haptics.tick()
                        aim = Aim(down.position)
                        latest.onFocus(
                            down.position.x / size.width,
                            down.position.y / size.height,
                            size.width,
                            size.height,
                        )
                    }
                }
            }
            .drawBehind {
                if (grid * shown > 0f) {
                    val line = Color.White.copy(alpha = .42f * grid * shown)
                    val width = 1.dp.toPx()
                    for (third in 1..2) {
                        val x = size.width * third / 3f
                        val y = size.height * third / 3f
                        drawLine(line, Offset(x, 0f), Offset(x, size.height), width)
                        drawLine(line, Offset(0f, y), Offset(size.width, y), width)
                    }
                }
                aim?.let {
                    val at = ring.value
                    drawCircle(
                        Color.White,
                        radius = 34.dp.toPx() * (1.5f - .5f * at.coerceAtMost(1.1f)),
                        center = it.at,
                        alpha = (at * 3f).coerceAtMost(1f) * (2f - at).coerceIn(0f, 1f),
                        style = Stroke(1.75.dp.toPx()),
                    )
                }
            }
    ) {
        if (shown > 0f) {
            Box(Modifier.fillMaxSize().graphicsLayer { alpha = shown }) { Buttons(controls) }
        }
    }
}

private class Aim(val at: Offset)

@Composable
private fun BoxScope.Buttons(controls: FinderControls) {
    val haptics = rememberCapHaptics()
    val thirds = stringResource(R.string.recorder_grid)
    val fill by
        animateFloatAsState(if (controls.grid) 1f else 0f, CapMotion.fade(), label = "thirds-fill")
    Box(
        Modifier.align(Alignment.BottomStart)
            .padding(8.dp)
            .size(CapTheme.touchTarget)
            .testTag("recorder-grid")
            .toggleable(controls.grid, enabled = controls.shown, role = Role.Switch) {
                haptics.detent()
                controls.onGrid(it)
            }
            .semantics { contentDescription = thirds },
        contentAlignment = Alignment.Center,
    ) {
        Box(
            Modifier.size(40.dp).drawBehind {
                drawCircle(Shade)
                drawCircle(Color.White, alpha = fill)
            },
            contentAlignment = Alignment.Center,
        ) {
            Icon(
                painterResource(R.drawable.ic_recorder_thirds),
                null,
                Modifier.size(20.dp),
                tint = if (controls.grid) Color.Black else Color.White,
            )
        }
    }
    if (controls.zooms.endInclusive < CLOSER) return
    val zoom = controls.zoom
    val number = remember { NumberFormat.getNumberInstance().apply { maximumFractionDigits = 1 } }
    val readout = stringResource(R.string.recorder_zoom_value, number.format(zoom))
    val name = stringResource(R.string.recorder_zoom)
    Box(
        Modifier.align(Alignment.BottomCenter)
            .padding(8.dp)
            .heightIn(min = CapTheme.touchTarget)
            .widthIn(min = 56.dp)
            .testTag("recorder-zoom")
            .clickable(
                enabled = controls.shown,
                onClickLabel = stringResource(R.string.recorder_zoom_switch),
                role = Role.Button,
            ) {
                haptics.detent()
                controls.onZoom(if (zoom > 1.05f) 1f else CLOSER)
            }
            .semantics(mergeDescendants = true) {
                contentDescription = name
                stateDescription = readout
                progressBarRangeInfo = ProgressBarRangeInfo(zoom, controls.zooms)
                setProgress {
                    controls.onZoom(it)
                    true
                }
            },
        contentAlignment = Alignment.Center,
    ) {
        Text(
            readout,
            Modifier.clip(CircleShape)
                .background(Shade)
                .padding(horizontal = 14.dp, vertical = 10.dp),
            color = Color.White,
            style = CapType.secondary,
            maxLines = 1,
        )
    }
}
