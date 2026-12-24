package so.cap.mobile.features.studio

import android.content.res.Resources
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.calculateZoom
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.requiredSize
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.draw.dropShadow
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.ClipOp
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipPath
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.graphics.shadow.Shadow
import androidx.compose.ui.input.pointer.PointerInputScope
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.imageResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.DpOffset
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import kotlin.math.abs
import kotlin.math.hypot
import kotlin.math.roundToInt
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import so.cap.kit.BackgroundConfiguration
import so.cap.kit.BackgroundSource
import so.cap.kit.CameraPlace
import so.cap.kit.CaptionSettings
import so.cap.kit.CaptionTrack
import so.cap.kit.DeviceFrames
import so.cap.kit.DeviceGeometry
import so.cap.kit.InsetSpan
import so.cap.kit.StatusBars
import so.cap.kit.StudioFrame
import so.cap.kit.StudioLayout
import so.cap.kit.StudioProject
import so.cap.kit.StudioRect
import so.cap.kit.StudioSize
import so.cap.kit.StudioTouch
import so.cap.kit.StudioZoom
import so.cap.kit.ZoomSegment
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.drawCapHand
import so.cap.mobile.designsystem.rememberCapHaptics

internal fun fitStudioPreview(base: StudioSize, bounds: Size): StudioSize {
    val fit = minOf(bounds.width / base.width, bounds.height / base.height)
    return StudioSize(base.width * fit, base.height * fit)
}

enum class StageTarget {
    PICTURE,
    SURROUND,
    CAMERA,
    CAPTIONS,
}

/** What the picture does with a finger. A drag or pinch ends with one [finish]. */
interface StageTouch {
    fun tap(target: StageTarget, x: Double, y: Double)

    fun moveCamera(place: CameraPlace)

    fun sizeCamera(size: Double)

    fun aim(x: Double, y: Double)

    fun strength(amount: Double)

    fun pad(padding: Double)

    fun lift(lift: Double)

    fun finish()
}

class StageCaptions(
    val track: CaptionTrack,
    val settings: CaptionSettings,
    val time: () -> Double,
)

private class StageGeometry(
    val project: StudioProject,
    val output: StudioSize,
    val origin: Offset,
    val aim: ZoomSegment?,
    val cameraSelected: Boolean,
    val camera: (StudioZoom) -> StudioRect?,
    val captions: () -> Rect?,
) {
    val captionLift = StudioLayout.captionLift(project, output)
    val captionRest = StudioLayout.captionRest(project, output)
}

private fun StudioZoom.towardsNone(share: Float): StudioZoom =
    if (share <= 0f) this
    else copy(scale = scale + (1 - scale) * share, progress = progress * (1 - share))

/**
 * The picture being edited. [zoom] is read while drawing, so playback and scrubbing never recompose
 * it. With [aim] set it pulls back to show the whole recording and the part that zoom will show.
 */
@Composable
fun StudioStage(
    project: StudioProject,
    zoom: () -> StudioZoom,
    modifier: Modifier = Modifier,
    aim: ZoomSegment? = null,
    touch: StageTouch? = null,
    cameraSelected: Boolean = false,
    camera: (@Composable (Modifier) -> Unit)? = null,
    captions: StageCaptions? = null,
    insets: InsetSpan? = null,
    layer: (@Composable (StudioFrame, () -> StudioZoom) -> Unit)? = null,
    sweep: ExportSweep? = null,
    arriving: Boolean = false,
    screen: @Composable (Modifier) -> Unit,
) {
    val base = StudioLayout.baseSize(project)
    val haptics = rememberCapHaptics()
    val aiming =
        animateFloatAsState(
            if (aim == null) 0f else 1f,
            CapMotion.smooth(),
            label = "studio aim",
        )
    var lastAim by remember { mutableStateOf(aim) }
    if (aim != null && aim != lastAim) lastAim = aim
    val shownZoom = remember(zoom) { { zoom().towardsNone(aiming.value) } }
    var guide by remember { mutableStateOf<CameraPlace?>(null) }
    val arrived =
        animateFloatAsState(if (arriving) 0f else 1f, CapMotion.fade(), label = "studio camera")
    BoxWithConstraints(modifier, contentAlignment = Alignment.Center) {
        val density = LocalDensity.current
        val bounds = with(density) { Size(maxWidth.toPx(), maxHeight.toPx()) }
        if (bounds.width < 1 || bounds.height < 1) return@BoxWithConstraints
        val output = fitStudioPreview(base, bounds)
        val frame = StudioLayout.frame(project, output)
        val lift = StudioLayout.captionLift(project, output)
        val painter = captions?.let {
            remember(it.settings.style, output) {
                CaptionPainter(
                    it.settings.style,
                    output.width.roundToInt(),
                    output.height.roundToInt(),
                )
            }
        }
        val geometry by
            rememberUpdatedState(
                StageGeometry(
                    project,
                    output,
                    Offset(
                        ((bounds.width - output.width) / 2).toFloat(),
                        ((bounds.height - output.height) / 2).toFloat(),
                    ),
                    aim,
                    cameraSelected,
                    camera = { now ->
                        project.recording.camera
                            ?.takeIf { camera != null && !project.camera.hide }
                            ?.let {
                                StudioLayout.camera(project.camera, it, output, now.progress)
                            }
                    },
                    captions = {
                        captions
                            ?.let { it.track.at(it.time()) }
                            ?.let { page -> painter?.bounds(page, lift) }
                            ?.let { Rect(it.left, it.top, it.right, it.bottom) }
                    },
                )
            )
        val whole =
            Modifier.requiredSize(
                with(density) { output.width.roundToInt().toDp() },
                with(density) { output.height.roundToInt().toDp() },
            )
        val zoomed =
            Modifier.fillMaxSize().graphicsLayer {
                val now = shownZoom()
                transformOrigin = TransformOrigin(0f, 0f)
                scaleX = now.scale.toFloat()
                scaleY = now.scale.toFloat()
                translationX = -now.left(output, frame.display).toFloat() * size.width * scaleX
                translationY = -now.top(output, frame.display).toFloat() * size.height * scaleY
            }
        Box(whole.clipToBounds().testTag("studio-output")) {
            Box(zoomed) {
                StudioBackground(project.background, Modifier.fillMaxSize())
                Box(Modifier.fillMaxSize().graphicsLayer { alpha = if (arriving) 0f else 1f }) {
                    Recording(project, frame, insets, screen)
                }
                lastAim?.let { ZoomWindow(output, frame.display, it) { aiming.value } }
            }
            val rect = frame.camera
            val track = project.recording.camera
            if (camera != null && rect != null && track != null) {
                CameraBubble(
                    project,
                    frame,
                    rect,
                    { StudioLayout.camera(project.camera, track, output, shownZoom().progress) },
                    { arrived.value },
                    cameraSelected,
                    touch,
                    camera,
                )
            }
            if (captions != null && painter != null) {
                Canvas(Modifier.fillMaxSize()) {
                    val page = captions.track.at(captions.time()) ?: return@Canvas
                    drawIntoCanvas { painter.draw(it.nativeCanvas, page, lift) }
                }
            }
            val place = guide
            if (place != null && rect != null) CameraGuides(place, rect)
            if (sweep != null) SweepHand(sweep)
        }
        // What lies over the picture may reach past its edges, except while it zooms.
        if (layer != null)
            Box(whole.graphicsLayer { clip = shownZoom().scale > 1.0 }) {
                Box(zoomed) { layer(frame, shownZoom) }
            }
        if (touch != null) {
            val moves =
                when {
                    aim != null -> aimActions(aim, touch)
                    captions != null ->
                        liftActions(lift, StudioLayout.captionRest(project, output), touch)
                    else -> emptyList()
                }
            Box(
                Modifier.fillMaxSize()
                    .testTag("studio-touch")
                    .semantics { if (moves.isNotEmpty()) customActions = moves }
                    .pointerInput(touch) {
                        stageGestures(
                            { geometry },
                            shownZoom,
                            touch,
                            { guide = it },
                            haptics::detent,
                        )
                    }
            )
        }
    }
}

@Composable
private fun aimActions(zoom: ZoomSegment, touch: StageTouch) =
    listOf(
            Triple(R.string.zoom_focus_left, -AIM_STEP, 0.0),
            Triple(R.string.zoom_focus_right, AIM_STEP, 0.0),
            Triple(R.string.zoom_focus_up, 0.0, -AIM_STEP),
            Triple(R.string.zoom_focus_down, 0.0, AIM_STEP),
        )
        .map { (label, x, y) ->
            CustomAccessibilityAction(stringResource(label)) {
                touch.aim((zoom.x + x).coerceIn(0.0, 1.0), (zoom.y + y).coerceIn(0.0, 1.0))
                touch.finish()
                true
            }
        }

@Composable
private fun liftActions(lift: Double, rest: Double, touch: StageTouch) =
    listOf(R.string.captions_move_up to -LIFT_STEP, R.string.captions_move_down to LIFT_STEP).map {
        (label, down) ->
        CustomAccessibilityAction(stringResource(label)) {
            touch.lift(StudioTouch.lift(lift, down, rest))
            touch.finish()
            true
        }
    }

private suspend fun PointerInputScope.stageGestures(
    geometry: () -> StageGeometry,
    zoom: () -> StudioZoom,
    touch: StageTouch,
    onGuide: (CameraPlace?) -> Unit,
    tick: () -> Unit,
) = awaitEachGesture {
    val down = awaitFirstDown()
    val start = geometry()
    val point = down.position - start.origin
    val now = zoom()
    val camera = start.camera(now)
    val slack = CAPTION_SLACK.toPx()
    val target =
        when {
            start.captions()?.inflate(slack)?.contains(point) == true -> StageTarget.CAPTIONS
            camera != null && camera.toRect().contains(point) -> StageTarget.CAMERA
            point.x < 0 ||
                point.y < 0 ||
                point.x > start.output.width ||
                point.y > start.output.height -> StageTarget.SURROUND
            else -> StageTarget.PICTURE
        }
    val display = StudioLayout.frame(start.project, start.output).display
    var moved = Offset.Zero
    var dragging = false
    var strayed = false
    var pinch = 1f
    var pinching = false
    var caught: Any? = null
    fun catchAt(next: Any?) {
        if (next != null && next != caught) tick()
        caught = next
    }

    while (true) {
        val event = awaitPointerEvent()
        if (event.changes.any { it.isConsumed }) break
        val pressed = event.changes.count { it.pressed }
        if (pressed == 0) {
            if (!strayed && !pinching) {
                val x = (point.x - display.x) / display.width
                val y = (point.y - display.y) / display.height
                touch.tap(target, x, y)
            }
            break
        }
        if (pressed > 1) {
            pinch *= event.calculateZoom()
            if (!pinching && abs(1 - pinch) > PINCH_SLOP) {
                pinching = true
                pinch = 1f
            }
            if (!pinching) continue
            event.changes.forEach { it.consume() }
            val factor = pinch.toDouble()
            val project = start.project
            when {
                start.aim != null ->
                    touch.strength(StudioTouch.zoomAmount(start.aim.amount, factor))
                camera != null && (start.cameraSelected || target == StageTarget.CAMERA) ->
                    touch.sizeCamera(StudioTouch.cameraSize(project.camera.size, factor))
                else -> {
                    val raw = StudioTouch.padding(project.background.padding, factor)
                    val next = StudioTouch.caughtPadding(raw)
                    catchAt(next.takeIf { it != raw || it == 0.0 })
                    touch.pad(next)
                }
            }
            continue
        }
        if (pinching) continue
        val change = event.changes.first { it.pressed }
        moved += change.positionChange()
        if (!dragging) {
            if (hypot(moved.x, moved.y) < viewConfiguration.touchSlop) continue
            strayed = true
            if (start.aim == null && target != StageTarget.CAMERA && target != StageTarget.CAPTIONS)
                continue
            dragging = true
            moved = change.positionChange()
        }
        change.consume()
        when {
            target == StageTarget.CAPTIONS -> {
                val next =
                    StudioTouch.lift(
                        start.captionLift,
                        moved.y / start.output.height,
                        start.captionRest,
                    )
                catchAt(next.takeIf { it == CaptionSettings.DEFAULT_LIFT })
                touch.lift(next)
            }
            target == StageTarget.CAMERA && start.aim == null -> {
                val track = start.project.recording.camera ?: break
                val place =
                    StudioTouch.caught(
                        StudioTouch.cameraPlace(
                            start.project.camera,
                            track,
                            start.output,
                            moved.x.toDouble(),
                            moved.y.toDouble(),
                            now.progress,
                        )
                    )
                val rests = Pair(resting(place.x), resting(place.y))
                val before = caught as? Pair<*, *>
                if (
                    (rests.first != null && rests.first != before?.first) ||
                        (rests.second != null && rests.second != before?.second)
                )
                    tick()
                caught = rests
                onGuide(place)
                touch.moveCamera(place)
            }
            start.aim != null -> {
                val scale = now.scale
                touch.aim(
                    (start.aim.x + moved.x / display.width / scale).coerceIn(0.0, 1.0),
                    (start.aim.y + moved.y / display.height / scale).coerceIn(0.0, 1.0),
                )
            }
        }
    }
    onGuide(null)
    if (dragging || pinching) touch.finish()
}

private val CAPTION_SLACK = 12.dp
private const val PINCH_SLOP = 0.03f
private const val AIM_STEP = 0.1
private const val LIFT_STEP = 0.05

private fun resting(value: Double): Double? = value.takeIf(StudioTouch::isResting)

/** What is still to be exported stays dim until the hand has passed it. */
@Composable
private fun SweepHand(sweep: ExportSweep) {
    val colour = CapTheme.colors.playhead
    val shade = CapTheme.colors.canvas
    Canvas(Modifier.fillMaxSize()) {
        val shown = sweep.shown.value.coerceIn(0f, 1f)
        if (shown == 0f) return@Canvas
        val margin = 7.dp.toPx()
        val x = margin + (size.width - margin * 2) * sweep.made.value.coerceIn(0f, 1f)
        drawRect(
            shade.copy(alpha = 0.78f * shown),
            Offset(x, 0f),
            Size(size.width - x, size.height),
        )
        drawCapHand(Offset(x, size.height), size.height, colour.copy(alpha = shown))
    }
}

@Composable
private fun CameraGuides(place: CameraPlace, camera: StudioRect) {
    val colour = CapTheme.colors.link
    Canvas(Modifier.fillMaxSize()) {
        val stroke = 1.dp.toPx()
        fun along(value: Double, from: Double, length: Double) = (from + length * value).toFloat()
        if (StudioTouch.isResting(place.x)) {
            val x = along(place.x, camera.x, camera.width)
            drawLine(colour, Offset(x, 0f), Offset(x, size.height), stroke)
        }
        if (StudioTouch.isResting(place.y)) {
            val y = along(place.y, camera.y, camera.height)
            drawLine(colour, Offset(0f, y), Offset(size.width, y), stroke)
        }
    }
}

@Composable
private fun Recording(
    project: StudioProject,
    frame: StudioFrame,
    insets: InsetSpan?,
    screen: @Composable (Modifier) -> Unit,
) {
    val text = rememberTextMeasurer()
    val style = project.background.device
    val device = frame.device
    val track = project.recording.screen
    val scale = frame.display.width / track.width
    val statusBar = insets?.let { StatusBars.geometry(it.insets, track) }
    if (device != null) DeviceBody(device, frame, project.background)
    Card(frame, project.background, screen) {
        if (style.cleanStatusBar && statusBar != null) {
            drawStatusBar(
                StatusBars.layout(statusBar.placed(scale, 0.0, 0.0)),
                insets.barColor,
                text,
            )
        }
    }
    if (style.line) {
        Canvas(Modifier.fillMaxSize()) {
            val stroke = (size.width * 3f / 412f).coerceAtLeast(1f)
            drawRoundRect(
                Color(0xFF1B1B1B),
                topLeft = Offset(frame.display.x.toFloat(), frame.display.y.toFloat()),
                size = Size(frame.display.width.toFloat(), frame.display.height.toFloat()),
                cornerRadius = CornerRadius(frame.displayRadius.toFloat()),
                style = Stroke(stroke),
            )
        }
    }
    if (device != null && style.punchHole) {
        val hole =
            DeviceFrames.punchHole(
                frame.display,
                statusBar?.placed(scale, frame.display.x, frame.display.y),
            )
        Canvas(Modifier.fillMaxSize()) { drawPunchHole(hole) }
    }
}

@Composable
private fun DeviceBody(
    device: DeviceGeometry,
    frame: StudioFrame,
    background: BackgroundConfiguration,
) {
    val density = LocalDensity.current
    val body = device.body
    val shape = RoundedCornerShape(with(density) { device.bodyRadius.toFloat().toDp() })
    if (background.shadow > 0) {
        Box(
            Modifier.offset { IntOffset(body.x.roundToInt(), body.y.roundToInt()) }
                .size(
                    with(density) { body.width.toFloat().toDp() },
                    with(density) { body.height.toFloat().toDp() },
                )
                .dropShadow(shape, shadowOf(frame, density))
        )
    }
    Canvas(Modifier.fillMaxSize()) { drawDeviceBody(device, background.device.finish) }
}

private fun shadowOf(frame: StudioFrame, density: Density): Shadow =
    with(density) {
        Shadow(
            radius = frame.shadow.blur.toFloat().toDp(),
            color = Color.Black,
            offset = DpOffset(0.dp, frame.shadow.offsetY.toFloat().toDp()),
            alpha = frame.shadow.opacity.toFloat(),
        )
    }

@Composable
private fun Card(
    frame: StudioFrame,
    background: BackgroundConfiguration,
    screen: @Composable (Modifier) -> Unit,
    overlay: DrawScope.() -> Unit,
) {
    val density = LocalDensity.current
    val display = frame.display
    val shape = RoundedCornerShape(with(density) { frame.displayRadius.toFloat().toDp() })
    Box(
        Modifier.offset { IntOffset(display.x.roundToInt(), display.y.roundToInt()) }
            .size(
                with(density) { display.width.toFloat().toDp() },
                with(density) { display.height.toFloat().toDp() },
            )
            .then(
                if (background.shadow <= 0 || frame.device != null) Modifier
                else Modifier.dropShadow(shape, shadowOf(frame, density))
            )
            .clip(shape)
    ) {
        screen(Modifier.fillMaxSize())
        Canvas(Modifier.fillMaxSize(), onDraw = overlay)
    }
}

private val CameraMoves =
    listOf(
        CameraPlace(0.0, 0.0) to R.string.camera_move_top_left,
        CameraPlace(0.5, 0.0) to R.string.camera_move_top_centre,
        CameraPlace(1.0, 0.0) to R.string.camera_move_top_right,
        CameraPlace(0.0, 1.0) to R.string.camera_move_bottom_left,
        CameraPlace(0.5, 1.0) to R.string.camera_move_bottom_centre,
        CameraPlace(1.0, 1.0) to R.string.camera_move_bottom_right,
    )

@Composable
private fun CameraBubble(
    project: StudioProject,
    frame: StudioFrame,
    rect: StudioRect,
    shown: () -> StudioRect,
    opacity: () -> Float,
    selected: Boolean,
    touch: StageTouch?,
    content: @Composable (Modifier) -> Unit,
) {
    val density = LocalDensity.current
    val radius = with(density) { frame.cameraRadius.toFloat().toDp() }
    val shape = RoundedCornerShape(radius)
    val label = stringResource(R.string.studio_tool_camera)
    val moves =
        if (touch == null) emptyList()
        else
            CameraMoves.map { (place, text) ->
                CustomAccessibilityAction(stringResource(text)) {
                    touch.moveCamera(place)
                    touch.finish()
                    true
                }
            }
    val outline = animateFloatAsState(if (selected) 1f else 0f, label = "studio camera outline")
    Box(
        Modifier.size(
                with(density) { rect.width.toFloat().toDp() },
                with(density) { rect.height.toFloat().toDp() },
            )
            .graphicsLayer {
                val now = shown()
                transformOrigin = TransformOrigin(0f, 0f)
                scaleX = (now.width / rect.width).toFloat()
                scaleY = scaleX
                translationX = now.x.toFloat()
                translationY = now.y.toFloat()
                alpha = opacity()
            }
            .testTag("studio-camera")
            .semantics {
                contentDescription = label
                this.selected = selected
                customActions = moves
                if (touch != null)
                    onClick {
                        touch.tap(StageTarget.CAMERA, 0.0, 0.0)
                        true
                    }
            }
            .drawWithContent {
                drawContent()
                if (outline.value > 0f) {
                    val gap = 3.dp.toPx()
                    drawRoundRect(
                        Color.White.copy(alpha = outline.value),
                        topLeft = Offset(-gap, -gap),
                        size = Size(size.width + gap * 2, size.height + gap * 2),
                        cornerRadius = CornerRadius(frame.cameraRadius.toFloat() + gap),
                        style = Stroke(2.dp.toPx()),
                    )
                }
            }
            .dropShadow(shape, CameraShadow)
            .clip(shape)
            .graphicsLayer { if (project.camera.mirror) scaleX = -1f }
    ) {
        content(Modifier.fillMaxSize())
    }
}

private val CameraShadow =
    Shadow(radius = 14.dp, color = Color.Black, offset = DpOffset(0.dp, 4.dp), alpha = 0.35f)

@Composable
private fun ZoomWindow(
    output: StudioSize,
    display: StudioRect,
    zoom: ZoomSegment,
    shown: () -> Float,
) {
    val shade = CapTheme.colors.canvas
    Canvas(Modifier.fillMaxSize()) {
        val alpha = shown()
        if (alpha <= 0f) return@Canvas
        val window = StudioZoom(zoom.amount, zoom.x, zoom.y, 1.0)
        val left = (window.left(output, display) * size.width).toFloat()
        val top = (window.top(output, display) * size.height).toFloat()
        val area = Size(size.width / zoom.amount.toFloat(), size.height / zoom.amount.toFloat())
        val corner = CornerRadius(8.dp.toPx())
        val hole = Path().apply { addRoundRect(RoundRect(Rect(Offset(left, top), area), corner)) }
        clipPath(hole, ClipOp.Difference) { drawRect(shade.copy(alpha = 0.6f * alpha)) }
        drawRoundRect(
            Color.White.copy(alpha = alpha),
            topLeft = Offset(left, top),
            size = area,
            cornerRadius = corner,
            style = Stroke(2.dp.toPx()),
        )
    }
}

@Composable
fun StudioBackground(background: BackgroundConfiguration, modifier: Modifier = Modifier) {
    val source = background.source
    val wallpaper = (source as? BackgroundSource.Wallpaper)?.let { Wallpaper.of(it.id) }
    val resources = LocalResources.current
    val image by
        produceState<Pair<Wallpaper, ImageBitmap>?>(null, wallpaper) {
            if (wallpaper == null) return@produceState
            value = wallpaper to load(resources, wallpaper.thumbnail)
            value = wallpaper to load(resources, wallpaper.image)
        }
    Canvas(modifier) {
        if (wallpaper != null && image == null) return@Canvas
        drawBackground(source, image?.second)
    }
}

private suspend fun load(resources: Resources, id: Int): ImageBitmap =
    withContext(Dispatchers.IO) { ImageBitmap.imageResource(resources, id) }
