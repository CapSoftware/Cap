package so.cap.mobile.features.screenshot

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.calculateCentroid
import androidx.compose.foundation.gestures.calculatePan
import androidx.compose.foundation.gestures.calculateRotation
import androidx.compose.foundation.gestures.calculateZoom
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.retain.retain
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Paint
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.input.pointer.PointerInputScope
import androidx.compose.ui.input.pointer.PointerType
import androidx.compose.ui.input.pointer.changedToUp
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChanged
import androidx.compose.ui.input.pointer.util.VelocityTracker
import androidx.compose.ui.input.pointer.util.addPointerInputChange
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.toSize
import androidx.compose.ui.zIndex
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.launch
import so.cap.kit.AnnotationPoint
import so.cap.kit.BackgroundConfiguration
import so.cap.kit.BackgroundSource
import so.cap.kit.ScreenshotProject
import so.cap.kit.solid
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.rememberCapHaptics
import so.cap.mobile.features.studio.exportTextMeasurer

@Composable
fun ScreenshotStage(
    model: ScreenshotEditorModel,
    images: ScreenshotImages,
    modifier: Modifier = Modifier,
) {
    val context = LocalContext.current
    val density = LocalDensity.current
    val haptics = rememberCapHaptics()
    val scope = rememberCoroutineScope()
    val text = remember(context) { exportTextMeasurer(context) }
    val viewport = retain { ScreenshotViewport() }
    var size by remember { mutableStateOf(Size.Zero) }
    val hand = remember { Hand() }

    val cropping = model.tool == Tool.CROP
    val shown by
        remember(cropping) {
            derivedStateOf { if (cropping) model.project.uncropped() else model.project }
        }
    // Marks have no part in this, so moving one leaves the picture and its frame as they are.
    val bare by remember(cropping) { derivedStateOf { shown.copy(annotations = emptyList()) } }
    val changing by remember { derivedStateOf { model.project !== model.finished } }
    val frame = rememberFrameMotion(bare.background, held = changing)
    fun scene(background: BackgroundConfiguration): ScreenshotScene {
        val framed = bare.copy(background = background)
        return ScreenshotScene(
            framed,
            images,
            framed.wallpaper(context),
            text,
            whole = images::onScreen,
        )
    }
    val rested = remember(bare) { scene(bare.background) }
    val content = rested.content
    val around by
        remember(bare) {
            derivedStateOf { if (frame.leaving == null) rested else scene(frame.arriving) }
        }
    val behind by remember(bare) { derivedStateOf { frame.leaving?.let(::scene) } }
    val sheets = remember(images) { ScreenshotSheets(images) }
    DisposableEffect(sheets) { onDispose { sheets.release() } }
    var settled by remember { mutableStateOf(true) }
    LaunchedEffect(model) {
        snapshotFlow { model.held }
            .collectLatest {
                if (it == null) delay(SETTLE_MILLIS)
                settled = it == null
            }
    }

    model.onFeel = { feel ->
        when (feel) {
            ScreenshotEditorModel.Feel.SNAP -> haptics.tick()
            ScreenshotEditorModel.Feel.PLACE -> haptics.detent()
            ScreenshotEditorModel.Feel.TIDY -> haptics.confirm()
            ScreenshotEditorModel.Feel.LEAVE -> haptics.tick()
            ScreenshotEditorModel.Feel.DELETE -> haptics.detent()
        }
    }

    val presence =
        animateFloatAsState(
            if (model.leaving) LEAVING_ALPHA else 1f,
            CapMotion.fade(),
            label = "leaving",
        )
    val parting = remember(model.departed) { Animatable(presence.value) }
    LaunchedEffect(parting) { parting.animateTo(0f, CapMotion.fade()) }

    val margin = with(density) { (if (cropping) CROP_MARGIN else STAGE_MARGIN).toPx() }
    val typing = model.editingText != null
    LaunchedEffect(content, size, margin, typing) {
        if (size != Size.Zero) viewport.show(content, size, margin, typing, scope)
    }

    LaunchedEffect(images) {
        snapshotFlow { images.halvings(viewport.scale) }.collectLatest { images.halve(it) }
    }

    if (images.sample > 1) {
        LaunchedEffect(images) {
            snapshotFlow {
                val seen = viewport.seen()
                if (viewport.scale * images.sample <= 1f) emptyList()
                else images.slices(seen.top.toDouble(), seen.bottom.toDouble())
            }
                .collect { images.sharpen(it) }
        }
    }

    val edited = model.editingText?.let { id -> model.project.annotations.find { it.id == id } }
    if (edited != null) {
        LaunchedEffect(edited.id, edited.bounds, size) {
            viewport.reveal(edited.bounds.toRect(), with(density) { 28.dp.toPx() })
        }
    }

    // Over its neighbours, so a mark on its way out stays with the finger wherever that goes.
    Box(modifier.zIndex(1f).fillMaxSize()) {
        Box(
            Modifier.fillMaxSize()
                .clipToBounds()
                .onSizeChanged {
                    size = it.toSize()
                    viewport.begin(content, size, margin)
                }
                .pointerInput(model, viewport) { followHand(model, viewport, hand, scope) }
        ) {
            Canvas(Modifier.fillMaxSize()) {
                val now = around
                val old = behind
                val seen = viewport.seen()
                val faint = model.active
                sheets.show(
                    now.pieces(shown.annotations).filter { it.id != model.editingText },
                    model.held,
                    model.selected,
                    model.held != null || !settled,
                    faint,
                    presence.value,
                )
                val made = listOf(viewport.value, now, old, frame.part, this.size, now.parts(seen))
                with(sheets.ground) {
                    drawSheet(made) {
                        if (old != null)
                            drawShot(viewport, old) {
                                with(old) {
                                    drawBase(it)
                                    onCard { drawMarks() }
                                }
                            }
                        drawIntoCanvas { canvas ->
                            if (old != null)
                                canvas.saveLayer(
                                    Rect(Offset.Zero, this.size),
                                    Paint().apply { alpha = frame.part },
                                )
                            drawShot(viewport, now) {
                                with(now) {
                                    drawBase(it)
                                    onCard { drawMarks() }
                                }
                            }
                            if (old != null) canvas.restore()
                        }
                    }
                }
                drawHeld(sheets, viewport, now, solid = false)
                with(sheets.top) {
                    drawSheet(made) {
                        drawShot(viewport, now) {
                            with(now) {
                                onCard { drawMarks() }
                                drawHole()
                            }
                        }
                    }
                }
                drawHeld(sheets, viewport, now, solid = true)
            }
            model.departed?.let { gone ->
                Canvas(Modifier.fillMaxSize()) {
                    if (parting.value == 0f) return@Canvas
                    val piece = around.pieces(gone.project.annotations).find { it.holds(gone.id) }
                    if (piece != null)
                        drawShot(viewport, around) {
                            with(around) { onCard { drawFaint(piece, parting.value) } }
                        }
                }
            }
            AnimatedVisibility(
                cropping,
                enter = fadeIn(CapMotion.fade()),
                exit = fadeOut(CapMotion.fade()),
            ) {
                CropOverlay(model, viewport)
            }
            if (!cropping) {
                PictureEdge(viewport) { around.content }
                SelectionOverlay(model, viewport)
            }
            if (edited != null) WordsField(model, edited, viewport)
            MarkNodes(model, images, viewport, content, hidden = cropping)
            PictureRail(viewport)
            if (cropping) CropReach(model, viewport) else MarkBubble(model, viewport, content, hand)
            Loupe(hand, model, viewport) {
                drawShot(viewport, around) { seen ->
                    with(around) {
                        drawBase(seen)
                        onCard {
                            with(sheets.ground) { drawMarks() }
                            with(sheets) { drawHeld(solid = false) }
                            with(sheets.top) { drawMarks() }
                            with(sheets) { drawHeld(solid = true) }
                        }
                        drawHole()
                        hanging(model, around) { parting.value }
                            ?.let {
                                offCard { with(it) { draw() } }
                            }
                    }
                }
            }
        }
        if (!cropping) Overhang(model, viewport, { parting.value }) { around }
        LetGo(model, hand)
    }
}

// What a mark in hand has over the picture's edge. It stays with the finger and stays faint, since
// the file ends where the picture does.
private class Hanging(private val piece: Piece, private val alpha: Float, val free: Boolean) {
    fun DrawScope.draw() = drawFaint(piece, alpha)
}

private fun hanging(
    model: ScreenshotEditorModel,
    scene: ScreenshotScene,
    parting: () -> Float,
): Hanging? {
    val gone = model.departed?.takeIf { it.left && parting() > 0f }
    val marks = gone?.project?.annotations ?: model.project.annotations
    val id = gone?.id ?: model.active?.takeIf { model.editingText == null } ?: return null
    val mark = marks.find { it.id == id }?.takeIf { it.type.solid } ?: return null
    val piece = scene.pieces(listOf(mark)).single()
    val picture = scene.geometry.visible.toRect()
    val reach = piece.reach()
    if (picture.contains(reach.topLeft) && picture.contains(reach.bottomRight)) return null
    val alpha = if (gone == null) LEAVING_ALPHA else parting()
    return Hanging(piece, alpha, free = gone != null || model.moving)
}

@Composable
private fun Overhang(
    model: ScreenshotEditorModel,
    viewport: ScreenshotViewport,
    parting: () -> Float,
    scene: () -> ScreenshotScene,
) {
    Canvas(Modifier.fillMaxSize()) {
        val around = scene()
        val hanging = hanging(model, around, parting) ?: return@Canvas
        fun DrawScope.shot() =
            drawShot(viewport, around) {
                with(around) { offCard { with(hanging) { draw() } } }
            }
        if (hanging.free) shot() else clipRect { shot() }
    }
}

private fun DrawScope.drawHeld(
    sheets: ScreenshotSheets,
    viewport: ScreenshotViewport,
    scene: ScreenshotScene,
    solid: Boolean,
) {
    if (!sheets.holds(solid)) return
    drawShot(viewport, scene) {
        with(scene) {
            onCard { with(sheets) { drawHeld(solid) } }
            if (solid) drawHole()
        }
    }
}

private fun DrawScope.drawFaint(piece: Piece, alpha: Float) = drawIntoCanvas { canvas ->
    canvas.saveLayer(piece.reach(), Paint().apply { this.alpha = alpha })
    piece.run { draw() }
    canvas.restore()
}

// The crop is chosen on the whole picture without its frame.
private fun ScreenshotProject.uncropped(): ScreenshotProject =
    copy(
        crop = null,
        background =
            BackgroundConfiguration(
                source = BackgroundSource.None,
                padding = 0.0,
                rounding = 0.0,
                shadow = 0.0,
                device = background.device.copy(frame = false),
            ),
    )

private fun DrawScope.drawShot(
    viewport: ScreenshotViewport,
    scene: ScreenshotScene,
    block: DrawScope.(seen: Rect) -> Unit,
) {
    val view = viewport.value
    val corner = scene.content.topLeft
    val seen = viewport.seen().translate(-corner.x, -corner.y)
    drawIntoCanvas { canvas ->
        canvas.save()
        canvas.translate(view.x + corner.x * view.scale, view.y + corner.y * view.scale)
        canvas.scale(view.scale, view.scale)
        canvas.drawScreenshot(scene.size) { block(seen) }
        canvas.restore()
    }
}

// What the finger is doing right now, for the closer look above it.
class Hand {
    var down by mutableStateOf(false)
    var at: Offset? by mutableStateOf(null)
    var finger by mutableStateOf(Offset.Zero)
    var steady by mutableStateOf(false)
    var stylus = false
}

private enum class Drag {
    Waiting,
    Marking,
    Turning,
    Viewing,
    Erasing,
}

// One finger works on the picture and two fingers always move it. A second finger that joins a
// mark being dragged turns and scales that mark. Once a pen has been used, a finger only moves the
// picture, so a resting palm never draws.
private suspend fun PointerInputScope.followHand(
    model: ScreenshotEditorModel,
    viewport: ScreenshotViewport,
    hand: Hand,
    scope: CoroutineScope,
) = awaitEachGesture {
    val down = awaitFirstDown(requireUnconsumed = true)
    val pen = down.type == PointerType.Stylus || down.type == PointerType.Eraser
    if (pen) hand.stylus = true
    val draws = pen || !hand.stylus || down.type == PointerType.Mouse
    scope.launch { viewport.stop() }
    val speed = VelocityTracker()
    speed.addPointerInputChange(down)
    var drag = if (down.type == PointerType.Eraser) Drag.Erasing else Drag.Waiting
    var pinchedAt = AnnotationPoint(0.0, 0.0)
    var pinchedNow = pinchedAt
    var pinchScale = 1f
    var pinchTurn = 0f
    var resting: Job? = null
    hand.down = true

    fun reach(size: Float) = (size.dp.toPx() / viewport.scale).toDouble()
    fun view(pan: Offset, around: Offset, zoom: Float) {
        scope.launch(start = CoroutineStart.UNDISPATCHED) { viewport.move(around, pan, zoom) }
    }
    try {
        while (true) {
            val event = awaitPointerEvent()
            val fingers = event.changes.filter { it.pressed }
            if (fingers.size > 1 && drag != Drag.Erasing) {
                val centre = event.calculateCentroid(useCurrent = false)
                if (drag != Drag.Turning && drag != Drag.Viewing) {
                    hand.at = null
                    resting?.cancel()
                    drag =
                        if (drag == Drag.Marking && model.beginPinch()) Drag.Turning
                        else {
                            model.cancel()
                            Drag.Viewing
                        }
                    pinchedAt = viewport.toPicture(centre)
                    pinchedNow = pinchedAt
                }
                val pan = event.calculatePan()
                val zoom = event.calculateZoom()
                if (drag == Drag.Turning) {
                    pinchScale *= zoom
                    pinchTurn += event.calculateRotation()
                    pinchedNow =
                        AnnotationPoint(
                            pinchedNow.x + pan.x / viewport.scale,
                            pinchedNow.y + pan.y / viewport.scale,
                        )
                    model.pinch(pinchedAt, pinchedNow, pinchScale.toDouble(), pinchTurn.toDouble())
                } else if (centre != Offset.Unspecified) {
                    speed.resetTracking()
                    view(pan, centre, zoom)
                }
                event.changes.forEach { if (it.positionChanged()) it.consume() }
                continue
            }
            if (fingers.isEmpty()) {
                val up = event.changes.first()
                when (drag) {
                    Drag.Waiting ->
                        if (up.changedToUp() && draws)
                            model.tap(viewport.toPicture(up.position), reach(TAP))
                    Drag.Marking,
                    Drag.Turning -> model.release()
                    Drag.Viewing,
                    Drag.Erasing -> Unit
                }
                event.changes.forEach { it.consume() }
                break
            }
            val finger = fingers.first()
            speed.addPointerInputChange(finger)
            val at = finger.position
            when (drag) {
                Drag.Waiting ->
                    if ((at - down.position).getDistance() > viewConfiguration.touchSlop) {
                        val from = viewport.toPicture(down.position)
                        drag =
                            if (draws && model.press(from, reach(HOLD))) Drag.Marking
                            else Drag.Viewing
                        if (drag == Drag.Marking) model.drag(viewport.toPicture(at), reach(SNAP))
                        finger.consume()
                    }
                Drag.Marking -> {
                    hand.finger = at
                    val velocity = speed.calculateVelocity()
                    val pace = Offset(velocity.x, velocity.y).getDistance() / density
                    val freehand = model.kind == MarkKind.PEN && model.selected == null
                    if (freehand) {
                        for (past in finger.historical) model.drag(
                            viewport.toPicture(past.position),
                            0.0,
                        )
                    }
                    model.drag(viewport.toPicture(at), reach(SNAP), free = pace > FAST)
                    hand.at = at.takeIf { model.aiming && finger.type == PointerType.Touch }
                    if (pace > HURRIED) hand.steady = false
                    resting?.cancel()
                    if (!hand.steady && pace < CALM)
                        resting = scope.launch {
                            delay(RESTING_MILLIS)
                            hand.steady = true
                        }
                    finger.consume()
                }
                Drag.Viewing -> {
                    view(finger.position - finger.previousPosition, at, 1f)
                    finger.consume()
                }
                Drag.Erasing -> {
                    model.project.topmost(viewport.toPicture(at), reach(TAP))?.let {
                        model.delete(it.id)
                    }
                    finger.consume()
                }
                Drag.Turning -> Unit
            }
        }
    } finally {
        if (model.busy) model.cancel()
        resting?.cancel()
        hand.down = false
        hand.at = null
        hand.steady = false
        if (drag == Drag.Viewing) {
            val velocity = speed.calculateVelocity()
            scope.launch { viewport.settle(Offset(velocity.x, velocity.y)) }
        }
    }
}

val STAGE_MARGIN = 12.dp
private val CROP_MARGIN = 26.dp
private const val HOLD = 24f
private const val TAP = 16f
private const val SNAP = 6f
private const val FAST = 700f
private const val HURRIED = 260f
private const val CALM = 60f
private const val RESTING_MILLIS = 130L
private const val SETTLE_MILLIS = 300L

private const val LEAVING_ALPHA = 0.5f
