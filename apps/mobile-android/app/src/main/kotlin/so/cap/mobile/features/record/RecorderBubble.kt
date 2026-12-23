package so.cap.mobile.features.record

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.VectorConverter
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.util.VelocityTracker
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.core.graphics.Insets
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import kotlinx.coroutines.launch
import so.cap.kit.BubbleLayout
import so.cap.kit.BubbleSpot
import so.cap.kit.OverlayArea
import so.cap.kit.OverlaySide
import so.cap.mobile.R
import so.cap.mobile.app.CapturePreferences
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.rememberCapHaptics

internal enum class BubbleCorner(val label: Int, val x: Int, val y: Int) {
    TopStart(R.string.recorder_bubble_top_left, -1, -1),
    TopEnd(R.string.recorder_bubble_top_right, 1, -1),
    BottomStart(R.string.recorder_bubble_bottom_left, -1, 1),
    BottomEnd(R.string.recorder_bubble_bottom_right, 1, 1);

    fun on(dial: Rect): Offset {
        val reach = dial.width / 2f * (1f - SHARE)
        return dial.center + Offset(x * reach, y * reach)
    }

    companion object {
        fun of(spot: BubbleSpot): BubbleCorner = entries.first {
            (it.x < 0) == (spot.side == OverlaySide.LEFT) && (it.y < 0) == (spot.along < .5)
        }
    }
}

internal class CameraSeat(
    val corner: BubbleCorner,
    val onCorner: (BubbleCorner) -> Unit,
    val onFlip: () -> Unit,
    val flipped: Boolean,
    val preview: @Composable (Modifier) -> Unit,
)

private const val SHARE = .225f

/**
 * The floating camera takes over from the one on the dial, so it starts in the same place, unless
 * someone has since put it somewhere of their own.
 */
@Composable
internal fun SeatFloatingCamera(
    corner: BubbleCorner?,
    picked: Boolean,
    capture: CapturePreferences,
    dial: Rect?,
) {
    val view = LocalView.current
    val density = LocalDensity.current.density
    LaunchedEffect(corner, picked, dial, density) {
        if (corner == null || dial == null) return@LaunchedEffect
        val kept = capture.keptBubble()
        if (!picked && kept != null) return@LaunchedEffect
        val bars =
            ViewCompat.getRootWindowInsets(view)
                ?.getInsetsIgnoringVisibility(
                    WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout()
                ) ?: Insets.NONE
        val root = view.rootView
        val area =
            OverlayArea(
                bars.left,
                bars.top,
                root.width - bars.right,
                root.height - bars.bottom,
                density.toDouble(),
            )
        val side = if (corner.x < 0) OverlaySide.LEFT else OverlaySide.RIGHT
        val spot =
            BubbleLayout.at(
                side,
                corner.on(dial).y.toDouble(),
                (kept ?: BubbleSpot.DEFAULT).size,
                area,
            )
        if (spot != kept) capture.setBubble(spot, capture.bubbleRound())
    }
}

@Composable
internal fun CameraBubble(seat: CameraSeat?, dial: () -> Rect?, modifier: Modifier = Modifier) {
    var kept by remember { mutableStateOf(seat) }
    if (seat != null) kept = seat
    val shown by
        animateFloatAsState(
            if (seat != null) 1f else 0f,
            CapMotion.smooth(),
            label = "camera-bubble",
            finishedListener = { if (it == 0f) kept = null },
        )
    val current = kept ?: return
    val scope = rememberCoroutineScope()
    val haptics = rememberCapHaptics()
    val latest by rememberUpdatedState(current)
    val moved = remember { Animatable(Offset.Zero, Offset.VectorConverter) }
    val turn by
        animateFloatAsState(if (current.flipped) 180f else 0f, CapMotion.smooth(), label = "flip")
    var at by remember { mutableStateOf(current.corner) }
    fun centre(corner: BubbleCorner): Offset {
        return corner.on(dial() ?: return Offset.Zero)
    }
    LaunchedEffect(current.corner) {
        if (at == current.corner) return@LaunchedEffect
        val from = centre(at) + moved.value - centre(current.corner)
        at = current.corner
        moved.snapTo(from)
        moved.animateTo(Offset.Zero, CapMotion.bouncy())
    }
    fun move(corner: BubbleCorner, velocity: Offset) {
        val from = centre(at) + moved.value - centre(corner)
        at = corner
        haptics.detent()
        latest.onCorner(corner)
        scope.launch {
            moved.snapTo(from)
            moved.animateTo(Offset.Zero, CapMotion.bouncy(), velocity)
        }
    }
    val description = stringResource(R.string.recorder_bubble)
    val flip = stringResource(R.string.recorder_bubble_flip)
    val moves =
        BubbleCorner.entries
            .filter { it != at }
            .map { corner ->
                CustomAccessibilityAction(stringResource(corner.label)) {
                    move(corner, Offset.Zero)
                    true
                }
            }
    Box(
        modifier
            .at {
                dial()?.let { Rect(centre(at) + moved.value, it.width * SHARE / 2f) }
            }
            .graphicsLayer {
                scaleX = shown
                scaleY = shown
                alpha = shown.coerceIn(0f, 1f)
            }
            .shadow(10.dp, CircleShape)
            .background(CapTheme.colors.canvas, CircleShape)
            .pointerInput(Unit) {
                val tracker = VelocityTracker()
                detectDragGestures(
                    onDragStart = {
                        tracker.resetTracking()
                        haptics.tick()
                    },
                    onDrag = { change, amount ->
                        change.consume()
                        tracker.addPosition(change.uptimeMillis, moved.value)
                        scope.launch { moved.snapTo(moved.value + amount) }
                    },
                    onDragCancel = { move(at, Offset.Zero) },
                    onDragEnd = {
                        val speed = tracker.calculateVelocity()
                        val velocity = Offset(speed.x, speed.y)
                        val landing = centre(at) + moved.value + velocity * .12f
                        move(
                            BubbleCorner.entries.minBy {
                                (centre(it) - landing).getDistanceSquared()
                            },
                            velocity,
                        )
                    },
                )
            }
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
                onClickLabel = flip,
                role = Role.Button,
            ) {
                haptics.tick()
                latest.onFlip()
            }
            .testTag("recorder-camera")
            .semantics {
                contentDescription = description
                customActions = moves
            }
            .padding(3.dp),
        contentAlignment = Alignment.Center,
    ) {
        Box(
            Modifier.fillMaxSize()
                .graphicsLayer {
                    rotationY = turn
                    cameraDistance = 12f * density
                    // Past edge-on the picture would be mirrored, so it is turned back.
                    scaleX = if (turn > 90f) -1f else 1f
                }
                .clip(CircleShape)
                .background(CapTheme.colors.panel),
            contentAlignment = Alignment.Center,
        ) {
            RecorderIcon(CapIcons.Camera, CapTheme.colors.onCanvasSecondary)
            current.preview(Modifier.fillMaxSize())
        }
        Box(
            Modifier.fillMaxSize()
                .border(1.dp, CapTheme.colors.hairline.copy(alpha = .5f), CircleShape)
        )
    }
}
