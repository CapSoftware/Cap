package so.cap.mobile.features.screenshot

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.verticalDrag
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.systemGestureExclusion
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.selection.LocalTextSelectionColors
import androidx.compose.foundation.text.selection.TextSelectionColors
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import kotlin.math.hypot
import kotlin.math.max
import kotlin.math.roundToInt
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.flow.dropWhile
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import so.cap.kit.Annotation
import so.cap.kit.AnnotationPoint
import so.cap.kit.AnnotationType
import so.cap.kit.BoxHandle
import so.cap.kit.Snap
import so.cap.kit.end
import so.cap.kit.handle
import so.cap.kit.linear
import so.cap.kit.middle
import so.cap.kit.round
import so.cap.kit.start
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

// A picture as dark as the stage would otherwise have no end.
@Composable
fun PictureEdge(viewport: ScreenshotViewport, shown: () -> Rect) {
    val colour = CapTheme.colors.hairline
    Canvas(Modifier.fillMaxSize()) {
        val content = shown()
        val from = viewport.toStage(content.left.toDouble(), content.top.toDouble())
        val to = viewport.toStage(content.right.toDouble(), content.bottom.toDouble())
        val line = 1.dp.toPx()
        val around = Rect(from, to).inflate(line / 2)
        drawRect(colour, around.topLeft, around.size, style = Stroke(line))
    }
}

@Composable
fun SelectionOverlay(model: ScreenshotEditorModel, viewport: ScreenshotViewport) {
    Canvas(Modifier.fillMaxSize()) {
        val guides = if (model.leaving) Snap.NONE else model.guides
        guides.x?.let {
            val x = viewport.toStage(it, 0.0).x
            drawLine(Guide, Offset(x, 0f), Offset(x, size.height), 1.dp.toPx())
        }
        guides.y?.let {
            val y = viewport.toStage(0.0, it).y
            drawLine(Guide, Offset(0f, y), Offset(size.width, y), 1.dp.toPx())
        }
        val mark = model.selectedAnnotation ?: return@Canvas
        if (model.editingText != null) return@Canvas
        if (mark.type.linear) {
            drawHandle(viewport.toStage(mark.start))
            drawHandle(viewport.toStage(mark.end))
            val span = (viewport.toStage(mark.start) - viewport.toStage(mark.end)).getDistance()
            if (span > 72.dp.toPx()) drawHandle(viewport.toStage(mark.middle), small = true)
            return@Canvas
        }
        if (mark.outlined) {
            val corners = BoxHandle.CORNERS.map { viewport.toStage(mark.handle(it)) }
            for (index in corners.indices) {
                drawLine(
                    Color.White.copy(alpha = 0.9f),
                    corners[index],
                    corners[(index + 1) % corners.size],
                    1.5.dp.toPx(),
                )
                drawLine(
                    Guide,
                    corners[index],
                    corners[(index + 1) % corners.size],
                    1.dp.toPx(),
                )
            }
        }
        for (handle in model.handles(mark)) drawHandle(viewport.toStage(mark.handle(handle)))
    }
}

private val Annotation.outlined: Boolean
    get() =
        type == AnnotationType.TEXT ||
            type == AnnotationType.DRAW ||
            type == AnnotationType.HIGHLIGHT ||
            type == AnnotationType.MASK ||
            type == AnnotationType.SPOTLIGHT

private fun DrawScope.drawHandle(at: Offset, small: Boolean = false) {
    val radius = (if (small) 5.dp else 7.dp).toPx()
    drawCircle(Color.Black.copy(alpha = 0.18f), radius + 2.dp.toPx(), at + Offset(0f, 1.dp.toPx()))
    drawCircle(Color.White, radius, at)
    drawCircle(Guide, radius - 1.dp.toPx(), at, style = Stroke(1.5.dp.toPx()))
}

/** The space a mark takes on the stage, turned or not. */
fun ScreenshotViewport.space(mark: Annotation): Rect {
    val box = mark.bounds
    val corners =
        if (mark.type.linear) listOf(mark.start, mark.middle, mark.end)
        else if (mark.type.round)
            listOf(AnnotationPoint(box.x, box.y), AnnotationPoint(box.right, box.bottom))
        else BoxHandle.CORNERS.map { mark.handle(it) }
    val points = corners.map { toStage(it) }
    val ink =
        if (box.width == 0.0 && box.height == 0.0) 0f else (mark.strokeWidth * scale).toFloat()
    return Rect(
            points.minOf { it.x },
            points.minOf { it.y },
            points.maxOf { it.x },
            points.maxOf { it.y },
        )
        .inflate(ink / 2)
}

// Appears only when the finger slows down to place something, so quick marks stay unobstructed.
@Composable
fun BoxScope.Loupe(
    hand: Hand,
    model: ScreenshotEditorModel,
    viewport: ScreenshotViewport,
    draw: DrawScope.() -> Unit,
) {
    val wanted = hand.at != null && hand.steady && model.aiming
    val shown by animateFloatAsState(if (wanted) 1f else 0f, CapMotion.snappy(), label = "loupe")
    var last by remember { mutableStateOf(Offset.Zero) }
    hand.at?.let { last = it }
    if (shown == 0f) return
    val diameter = 124.dp
    val stage = CapTheme.colors.viewer
    Canvas(
        Modifier.align(Alignment.TopStart)
            .offset {
                val half = diameter.toPx() / 2
                val lift = 104.dp.toPx()
                val room = viewport.stage
                val aside = last.y - lift - half < 0f
                val x =
                    if (!aside) last.x
                    else if (last.x > room.width / 2) last.x - lift else last.x + lift
                val y = if (aside) last.y else last.y - lift
                IntOffset(
                    (x.coerceIn(half, max(half, room.width - half)) - half).roundToInt(),
                    (y.coerceIn(half, max(half, room.height - half)) - half).roundToInt(),
                )
            }
            .size(diameter)
            .graphicsLayer {
                alpha = shown
                scaleX = 0.6f + 0.4f * shown
                scaleY = scaleX
                transformOrigin = TransformOrigin(0.5f, 1f)
                shape = CircleShape
                clip = true
                shadowElevation = 8.dp.toPx()
                compositingStrategy = CompositingStrategy.Offscreen
            }
    ) {
        drawRect(stage)
        translate(center.x - last.x, center.y - last.y) { scale(LOUPE_ZOOM, last) { draw() } }
        val arm = 5.dp.toPx()
        drawCircle(Color.Black.copy(alpha = 0.4f), arm, center, style = Stroke(3.dp.toPx()))
        drawCircle(Color.White, arm, center, style = Stroke(1.5.dp.toPx()))
        drawCircle(
            Color.White,
            size.minDimension / 2 - 1.dp.toPx(),
            center,
            style = Stroke(2.dp.toPx()),
        )
    }
}

/** Says at the finger what letting go will do, from the moment it would. */
@Composable
fun LetGo(model: ScreenshotEditorModel, hand: Hand) {
    AnimatedVisibility(
        model.leaving,
        Modifier.layout { measurable, constraints ->
            val cue = measurable.measure(Constraints())
            layout(constraints.maxWidth, constraints.maxHeight) {
                val lift = CUE_LIFT.roundToPx()
                val edge = 8.dp.roundToPx()
                val finger = hand.finger
                val x = finger.x.roundToInt() - cue.width / 2
                val over = finger.y.roundToInt() - lift - cue.height
                val room = max(edge, constraints.maxWidth - cue.width - edge)
                cue.place(
                    x.coerceIn(edge, room),
                    if (over >= edge) over else finger.y.roundToInt() + lift,
                )
            }
        },
        enter = scaleIn(CapMotion.snappy(), 0.8f),
        exit = fadeOut(CapMotion.fade()) + scaleOut(CapMotion.snappy(), 0.8f),
    ) {
        Row(
            Modifier.background(CapTheme.colors.tray, CircleShape)
                .border(1.dp, CapTheme.colors.hairline, CircleShape)
                .padding(start = 12.dp, end = 16.dp, top = 10.dp, bottom = 10.dp)
                .semantics { liveRegion = LiveRegionMode.Polite },
            Arrangement.spacedBy(6.dp),
            Alignment.CenterVertically,
        ) {
            Icon(painterResource(CapIcons.Delete), null, Modifier.size(20.dp), Color.White)
            Text(
                stringResource(R.string.screenshot_let_go),
                color = Color.White,
                style = CapType.secondary,
            )
        }
    }
}

// Typed where it will be, at the size it will be. The field is laid out in picture pixels and
// scaled like the picture, so nothing moves when typing ends.
@Composable
fun WordsField(model: ScreenshotEditorModel, mark: Annotation, viewport: ScreenshotViewport) {
    val focus = remember { FocusRequester() }
    var layout by remember { mutableStateOf<() -> TextLayoutResult?>({ null }) }
    val typed = remember(mark.id) { TextFieldState(mark.text.orEmpty()) }
    val ink = Color(mark.strokeColor.argb)
    val label = stringResource(R.string.screenshot_text_field)
    // Only the cursor and the selection handles read this. The words are sized in picture pixels.
    val density = (model.unit * CARET).toFloat()
    LaunchedEffect(mark.id) {
        focus.requestFocus()
        snapshotFlow { typed.text.toString() }.drop(1).collect { model.type(it) }
    }
    // Putting the keyboard away is how people say they are done.
    val keyboard = WindowInsets.ime
    val screen = LocalDensity.current
    LaunchedEffect(mark.id) {
        snapshotFlow { keyboard.getBottom(screen) > 0 }.dropWhile { !it }.first { !it }
        model.finishText()
    }
    CompositionLocalProvider(
        LocalDensity provides Density(density),
        LocalTextSelectionColors provides TextSelectionColors(ink, ink.copy(alpha = 0.3f)),
    ) {
        BasicTextField(
            state = typed,
            textStyle = wordsStyle(mark, density).copy(color = ink),
            cursorBrush = SolidColor(ink),
            onTextLayout = { layout = it },
            modifier =
                Modifier.layout { measurable, constraints ->
                        val field =
                            measurable.measure(Constraints(maxWidth = wordsWidth(model.project)))
                        layout(constraints.maxWidth, constraints.maxHeight) {
                            field.placeWithLayer(0, 0) {
                                val held = model.selectedAnnotation ?: mark
                                val centre = viewport.toStage(held.bounds.centre)
                                val scale = viewport.scale
                                translationX = centre.x - field.width / 2f
                                translationY = centre.y - field.height / 2f
                                scaleX = scale
                                scaleY = scale
                                rotationZ = held.rotation.toFloat()
                                transformOrigin = TransformOrigin.Center
                            }
                        }
                    }
                    .focusRequester(focus)
                    .testTag("screenshot-text-field")
                    .semantics { contentDescription = label }
                    .drawBehind {
                        val drawn = layout() ?: return@drawBehind
                        drawWordsRim(drawn, Offset.Zero, mark)
                    },
        )
    }
}

@Composable
fun CropOverlay(model: ScreenshotEditorModel, viewport: ScreenshotViewport) {
    val lines by animateFloatAsState(if (model.busy) 1f else 0f, CapMotion.fade(), label = "grid")
    val shade = CapTheme.colors.viewer.copy(alpha = 0.72f)
    Canvas(
        Modifier.fillMaxSize().graphicsLayer {
            compositingStrategy = CompositingStrategy.ModulateAlpha
        }
    ) {
        val rect = model.project.visible
        val from = viewport.toStage(rect.x, rect.y)
        val to = viewport.toStage(rect.right, rect.bottom)
        val area = Rect(from, to)
        drawRect(shade, Offset.Zero, Size(size.width, max(0f, area.top)))
        drawRect(
            shade,
            Offset(0f, area.bottom),
            Size(size.width, max(0f, size.height - area.bottom)),
        )
        drawRect(shade, Offset(0f, area.top), Size(max(0f, area.left), area.height))
        drawRect(
            shade,
            Offset(area.right, area.top),
            Size(max(0f, size.width - area.right), area.height),
        )
        val white = Color.White
        for (part in 1..2) {
            val x = area.left + area.width * part / 3
            val y = area.top + area.height * part / 3
            val faint = white.copy(alpha = 0.5f * lines)
            drawLine(faint, Offset(x, area.top), Offset(x, area.bottom), 1.dp.toPx())
            drawLine(faint, Offset(area.left, y), Offset(area.right, y), 1.dp.toPx())
        }
        drawRect(
            white.copy(alpha = 0.8f),
            area.topLeft,
            area.size,
            style = Stroke(1.dp.toPx()),
        )
        val thick = 4.dp.toPx()
        val out = area.inflate(thick / 2)
        val arm = minOf(22.dp.toPx(), area.width / 3, area.height / 3)
        fun bar(a: Offset, b: Offset) = drawLine(white, a, b, thick, StrokeCap.Round)
        for (handle in BoxHandle.CORNERS) {
            val at =
                Offset(
                    if (handle.x < 0) out.left else out.right,
                    if (handle.y < 0) out.top else out.bottom,
                )
            bar(at, Offset(at.x - handle.x * arm, at.y))
            bar(at, Offset(at.x, at.y - handle.y * arm))
        }
        val half = arm / 2
        if (area.width > arm * 5) {
            bar(Offset(area.center.x - half, out.top), Offset(area.center.x + half, out.top))
            bar(Offset(area.center.x - half, out.bottom), Offset(area.center.x + half, out.bottom))
        }
        if (area.height > arm * 5) {
            bar(Offset(out.left, area.center.y - half), Offset(out.left, area.center.y + half))
            bar(Offset(out.right, area.center.y - half), Offset(out.right, area.center.y + half))
        }
    }
}

// The picture and every mark on it, for people who can't see or can't point. They take no touches.
@Composable
fun MarkNodes(
    model: ScreenshotEditorModel,
    images: ScreenshotImages,
    viewport: ScreenshotViewport,
    content: Rect,
    hidden: Boolean,
) {
    val finished = model.finished
    val marks = if (hidden) emptyList() else finished.annotations
    val kind = model.tool?.let(model.taste::kind)
    val name = kind?.let { stringResource(it.label).lowercase() }
    val actions: List<Pair<String, () -> Unit>> =
        when {
            name != null ->
                listOf(stringResource(R.string.screenshot_add_middle, name) to model::addInMiddle)
            model.tool == Tool.CROP ->
                Trims.map { (label, edge) -> stringResource(label) to { model.trim(edge) } }
            else -> emptyList()
        }
    val described =
        pluralStringResource(
            R.plurals.screenshot_described,
            marks.size,
            images.width,
            images.height,
            marks.size,
        )
    Layout(
        content = {
            Box(
                Modifier.testTag("screenshot-canvas").semantics {
                    contentDescription = described
                    customActions = actions.map { (label, act) -> action(label, act) }
                }
            )
            for (mark in marks) key(mark.id) { MarkNode(model, mark, finished.step(mark.id)) }
        }
    ) { measurables, constraints ->
        val scale = viewport.scale
        val least = 24.dp.toPx()
        val sizes =
            listOf(content.size) +
                marks.map { mark ->
                    val box = mark.bounds
                    val turned = hypot(box.width, box.height).toFloat()
                    if (mark.rotation == 0.0) Size(box.width.toFloat(), box.height.toFloat())
                    else Size(turned, turned)
                }
        val placeables = measurables.mapIndexed { index, measurable ->
            val size = sizes[index]
            measurable.measure(
                Constraints.fixed(
                    max(least, size.width * scale).roundToInt().coerceAtMost(LARGEST),
                    max(least, size.height * scale).roundToInt().coerceAtMost(LARGEST),
                )
            )
        }
        layout(constraints.maxWidth, constraints.maxHeight) {
            placeables.forEachIndexed { index, placeable ->
                if (index == 0) {
                    val at = viewport.toStage(content.left.toDouble(), content.top.toDouble())
                    placeable.place(at.x.roundToInt(), at.y.roundToInt())
                } else {
                    val centre = viewport.toStage(marks[index - 1].bounds.centre)
                    placeable.place(
                        (centre.x - placeable.width / 2f).roundToInt(),
                        (centre.y - placeable.height / 2f).roundToInt(),
                    )
                }
            }
        }
    }
}

@Composable
private fun MarkNode(model: ScreenshotEditorModel, mark: Annotation, step: Int) {
    val name = stringResource(mark.kind.label)
    val lower = name.lowercase()
    val described =
        when (mark.type) {
            AnnotationType.TEXT ->
                stringResource(R.string.screenshot_mark_text, mark.text.orEmpty())
            AnnotationType.STEP -> stringResource(R.string.screenshot_mark_step, step)
            else -> name
        }
    val far = model.unit * NUDGE
    val actions =
        listOf(
            stringResource(R.string.screenshot_action_edit).takeIf {
                mark.type == AnnotationType.TEXT
            } to { model.edit(mark.id) },
            stringResource(R.string.screenshot_action_left) to { model.nudge(mark.id, -far, 0.0) },
            stringResource(R.string.screenshot_action_right) to { model.nudge(mark.id, far, 0.0) },
            stringResource(R.string.screenshot_action_up) to { model.nudge(mark.id, 0.0, -far) },
            stringResource(R.string.screenshot_action_down) to { model.nudge(mark.id, 0.0, far) },
            stringResource(R.string.screenshot_action_bigger) to { model.grow(mark.id, 1.25) },
            stringResource(R.string.screenshot_action_smaller) to { model.grow(mark.id, 0.8) },
            stringResource(R.string.screenshot_duplicate, lower) to { model.duplicate(mark.id) },
            stringResource(R.string.screenshot_delete_annotation, lower) to
                {
                    model.delete(mark.id)
                },
        )
    Box(
        Modifier.semantics {
            contentDescription = described
            selected = model.selected == mark.id
            onClick {
                model.select(mark.id)
                true
            }
            customActions = actions.mapNotNull { (label, act) ->
                label?.let {
                    CustomAccessibilityAction(it) {
                        act()
                        true
                    }
                }
            }
        }
    )
}

private fun action(label: String, act: () -> Unit) =
    CustomAccessibilityAction(label) {
        act()
        true
    }

private val Trims =
    listOf(
        R.string.screenshot_trim_left to BoxHandle(-1, 0),
        R.string.screenshot_trim_right to BoxHandle(1, 0),
        R.string.screenshot_trim_top to BoxHandle(0, -1),
        R.string.screenshot_trim_bottom to BoxHandle(0, 1),
    )

// A long page is far taller than the screen, so its edge carries a grip to run along it.
@Composable
fun BoxScope.PictureRail(viewport: ScreenshotViewport) {
    val long by remember { derivedStateOf { viewport.portion in 0f..0.5f && viewport.hidden > 0f } }
    if (!long) return
    val density = LocalDensity.current
    var held by remember { mutableStateOf(false) }
    val width by animateDpAsState(if (held) 9.dp else 5.dp, CapMotion.snappy(), label = "rail")
    fun length(): Float =
        with(density) { max(48.dp.toPx(), viewport.stage.height * viewport.portion) }
    Box(
        Modifier.align(Alignment.TopEnd)
            .offset {
                IntOffset(
                    0,
                    (viewport.scrolled * (viewport.stage.height - length())).roundToInt(),
                )
            }
            .size(width = 36.dp, height = with(density) { length().toDp() })
            .systemGestureExclusion()
            .testTag("screenshot-rail")
            // Taken from the first touch, so the tool in hand never gets to draw here.
            .pointerInput(viewport) {
                coroutineScope {
                    awaitEachGesture {
                        val down = awaitFirstDown()
                        down.consume()
                        held = true
                        try {
                            verticalDrag(down.id) {
                                val moved = it.positionChange().y
                                it.consume()
                                val room = viewport.stage.height - length()
                                if (room > 0f)
                                    launch(start = CoroutineStart.UNDISPATCHED) {
                                        viewport.scrollTo(viewport.scrolled + moved / room)
                                    }
                            }
                        } finally {
                            held = false
                        }
                    }
                }
            }
    ) {
        Box(
            Modifier.align(Alignment.CenterEnd)
                .padding(end = 4.dp, top = 6.dp, bottom = 6.dp)
                .width(width)
                .fillMaxSize()
                .background(Color.Black.copy(alpha = 0.35f), CircleShape)
                .padding(1.dp)
                .background(Color.White.copy(alpha = 0.85f), CircleShape)
        )
    }
}

private val Guide = Color(0xFF4785FF)
private val CUE_LIFT = 44.dp
private const val LOUPE_ZOOM = 2f
private const val CARET = 1.3
private const val NUDGE = 12.0
private const val LARGEST = 20_000
