package so.cap.mobile.features.settings

import android.text.format.Formatter
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.VectorConverter
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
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
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.util.VelocityTracker
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.Velocity
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.round
import androidx.compose.ui.unit.toOffset
import kotlin.math.roundToInt
import kotlinx.coroutines.launch
import so.cap.kit.BubbleLayout
import so.cap.kit.BubbleSpot
import so.cap.kit.OverlayArea
import so.cap.media.ScreenSize
import so.cap.mobile.R
import so.cap.mobile.app.RecordingDefaults
import so.cap.mobile.designsystem.Avatar
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.rememberCapHaptics

data class CameraLook(val spot: BubbleSpot, val round: Boolean)

class PreviewPerson(val name: String, val imageUrl: String?)

@Composable
internal fun RecordingPreview(
    defaults: RecordingDefaults,
    framesPerSecond: Int,
    camera: CameraLook?,
    person: PreviewPerson,
    screen: ScreenSize,
    onCamera: (CameraLook) -> Unit,
) {
    val context = LocalContext.current
    val size = RecordingSize(screen, defaults.quality, framesPerSecond)
    Row(
        Modifier.fillMaxWidth()
            .background(CapTheme.colors.panel, RoundedCornerShape(CapTheme.groupRadius))
            .padding(start = 24.dp, end = 20.dp, top = 24.dp, bottom = 24.dp),
        horizontalArrangement = Arrangement.spacedBy(24.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        PreviewPhone(camera, defaults.cameraOn, person, screen, onCamera)
        Column(Modifier.weight(1f)) {
            Text(
                Formatter.formatShortFileSize(context, size.instantBytesPerMinute),
                style = CapType.mediaTime,
                color = CapTheme.colors.onCanvas,
            )
            Text(
                stringResource(R.string.recording_size_a_minute),
                style = CapType.bodyText,
                color = CapTheme.colors.onCanvas,
            )
            Text(
                stringResource(
                    R.string.recording_size_studio,
                    Formatter.formatShortFileSize(
                        context,
                        size.studioBytesPerMinute(defaults.cameraOn),
                    ),
                ),
                Modifier.padding(top = 12.dp),
                style = CapType.secondary,
                color = CapTheme.colors.onCanvasSecondary,
            )
        }
    }
}

@Composable
private fun PreviewPhone(
    camera: CameraLook?,
    cameraOn: Boolean,
    person: PreviewPerson,
    screen: ScreenSize,
    onCamera: (CameraLook) -> Unit,
) {
    val colors = CapTheme.colors
    val shape = RoundedCornerShape(16.dp)
    val portrait = minOf(screen.width, screen.height).toFloat() / maxOf(screen.width, screen.height)
    val density = LocalDensity.current.density
    val phoneWidth = minOf(screen.width, screen.height) / density
    var size by remember { mutableStateOf(IntSize.Zero) }
    val described = stringResource(R.string.recording_preview_description)
    Box(
        Modifier.height(208.dp)
            .aspectRatio(portrait)
            .clip(shape)
            .background(colors.canvas)
            .border(CapTheme.hairline, colors.hairline, shape)
            .clearAndSetSemantics { contentDescription = described }
            .onSizeChanged { size = it }
            .drawBehind {
                val left = this.size.width * 0.1f
                val line = 5.dp.toPx()
                val round = CornerRadius(line / 2)
                listOf(0.13f to 0.46f, 0.18f to 0.68f, 0.23f to 0.58f).forEach { (y, width) ->
                    drawRoundRect(
                        colors.hairline,
                        Offset(left, this.size.height * y),
                        Size(this.size.width * width, line),
                        round,
                    )
                }
                drawRoundRect(
                    colors.panel,
                    Offset(left, this.size.height * 0.32f),
                    Size(this.size.width * 0.8f, this.size.height * 0.3f),
                    CornerRadius(8.dp.toPx()),
                )
            }
    ) {
        if (camera != null && size != IntSize.Zero) {
            PreviewBubble(
                spot = camera.spot,
                round = camera.round,
                visible = cameraOn,
                person = person,
                area =
                    OverlayArea(
                        left = 0,
                        top = (size.height * 0.05f).roundToInt(),
                        right = size.width,
                        bottom = (size.height * 0.97f).roundToInt(),
                        density = size.width / phoneWidth.toDouble(),
                    ),
                onSpot = { onCamera(camera.copy(spot = it)) },
            )
        }
    }
}

@Composable
private fun PreviewBubble(
    spot: BubbleSpot,
    round: Boolean,
    visible: Boolean,
    person: PreviewPerson,
    area: OverlayArea,
    onSpot: (BubbleSpot) -> Unit,
) {
    val placed = BubbleLayout.place(spot, area)
    val position = remember {
        Animatable(IntOffset(placed.x, placed.y), IntOffset.VectorConverter)
    }
    val scope = rememberCoroutineScope()
    val haptics = rememberCapHaptics()
    var dragging by remember { mutableStateOf(false) }
    val currentSpot by rememberUpdatedState(spot)
    val currentArea by rememberUpdatedState(area)
    val save by rememberUpdatedState(onSpot)
    val shown by animateFloatAsState(if (visible) 1f else 0f, CapMotion.snappy())
    val diameter by animateFloatAsState(placed.size.toFloat(), CapMotion.snappy())
    val corner by animateFloatAsState(if (round) CIRCLE else ROUNDED, CapMotion.smooth())
    val shape = RoundedCornerShape(percent = (corner * 100).roundToInt())
    LaunchedEffect(placed, dragging) {
        if (!dragging) position.animateTo(IntOffset(placed.x, placed.y), CapMotion.smooth())
    }
    val inPixels = LocalDensity.current
    Box(
        Modifier.offset { position.value }
            .size(with(inPixels) { diameter.toDp() })
            .graphicsLayer {
                alpha = shown
                val scale = 0.6f + 0.4f * shown
                scaleX = scale
                scaleY = scale
            }
            .then(
                if (!visible) Modifier
                else
                    Modifier.pointerInput(Unit) {
                        val tracker = VelocityTracker()
                        val drop = { speed: Velocity ->
                            val last = position.value
                            val size = BubbleLayout.place(currentSpot, currentArea).size
                            val next =
                                BubbleLayout.land(
                                        last.x.toDouble(),
                                        last.y.toDouble(),
                                        size.toDouble(),
                                        speed.x.toDouble(),
                                        speed.y.toDouble(),
                                        currentArea,
                                    )
                                    .copy(size = currentSpot.size)
                            if (next.side != currentSpot.side) haptics.detent() else haptics.tick()
                            save(next)
                            dragging = false
                        }
                        var held = Offset.Zero
                        detectDragGestures(
                            onDragStart = {
                                held = position.value.toOffset()
                                tracker.resetTracking()
                                dragging = true
                            },
                            onDragEnd = { drop(tracker.calculateVelocity()) },
                            onDragCancel = { drop(Velocity.Zero) },
                        ) { change, amount ->
                            tracker.addPosition(change.uptimeMillis, held)
                            change.consume()
                            val room = currentArea
                            val edge = BubbleLayout.place(currentSpot, room).size
                            held =
                                Offset(
                                    (held.x + amount.x).coerceIn(
                                        room.left.toFloat(),
                                        maxOf(room.left, room.right - edge).toFloat(),
                                    ),
                                    (held.y + amount.y).coerceIn(
                                        room.top.toFloat(),
                                        maxOf(room.top, room.bottom - edge).toFloat(),
                                    ),
                                )
                            val next = held.round()
                            scope.launch { position.snapTo(next) }
                        }
                    }
            )
            .clip(shape)
            .border(1.5.dp, CapTheme.colors.canvas, shape),
        contentAlignment = Alignment.Center,
    ) {
        Avatar(
            person.name,
            person.imageUrl,
            Modifier.fillMaxSize(),
            size = with(inPixels) { diameter.toDp() },
            shape = shape,
        )
    }
}

private const val CIRCLE = 0.5f
private const val ROUNDED = 0.26f
