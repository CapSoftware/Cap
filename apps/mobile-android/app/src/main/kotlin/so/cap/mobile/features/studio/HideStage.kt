package so.cap.mobile.features.studio

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.AnimationVector4D
import androidx.compose.animation.core.TwoWayConverter
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.awaitTouchSlopOrCancellation
import androidx.compose.foundation.gestures.drag
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.requiredSize
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.wrapContentWidth
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import so.cap.kit.CapFormat
import so.cap.kit.HiddenArea
import so.cap.kit.HideBox
import so.cap.kit.HideGrip
import so.cap.kit.HideInsets
import so.cap.kit.HideSnapping
import so.cap.kit.StudioFrame
import so.cap.kit.StudioRect
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit
import so.cap.mobile.designsystem.rememberCapHaptics

/**
 * A finger on a hidden area. The box follows the finger exactly, and a spring pulls it the last bit
 * to the text or edge it is about to line up with.
 */
private class HideDrag(
    private val hide: HideModel,
    private val scope: CoroutineScope,
    private val reach: Offset,
    private val onSnap: () -> Unit,
) {
    private var id: String? = null
    private var grip: HideGrip? = null
    private var from = HideBox(0.0, 0.0, 0.0, 0.0)
    private var pull = Animatable(HideInsets(0.0, 0.0, 0.0, 0.0), InsetsConverter)
    private var settling: Job? = null
    private var following: Job? = null
    private var raw by mutableStateOf<HideBox?>(null)
    private var target: HideBox? = null

    val box: HideBox?
        get() = raw?.grown(pull.value)

    val holding: String?
        get() = if (raw == null) null else id

    fun begin(area: HiddenArea?, held: HideGrip?, start: HideBox) {
        finish()
        id = area?.id
        grip = held
        from = start
        pull = Animatable(HideInsets(0.0, 0.0, 0.0, 0.0), InsetsConverter)
        raw = start
        target = start
        following = scope.launch { snapshotFlow { box }.collect { it?.let(::apply) } }
    }

    fun moveBy(dx: Double, dy: Double) {
        val held = grip
        val next =
            held?.dragged(from, dx, dy)
                ?: HideBox.between(from.x, from.y, from.x + dx, from.y + dy).clipped()
        val snapped =
            HideSnapping.snap(
                if (held == null) HideSnapping.swiped(next, hide.lines, reach.y * THINNEST)
                else next,
                hide.lines,
                reach.x.toDouble(),
                reach.y.toDouble(),
                moving = held == HideGrip.INSIDE,
            )
        val before = target
        val was = raw
        if (before != null && was != null && caught(was, before) < caught(next, snapped)) onSnap()
        raw = next
        target = snapped
        val wanted =
            HideInsets(
                next.x - snapped.x,
                next.y - snapped.y,
                snapped.right - next.right,
                snapped.bottom - next.bottom,
            )
        scope.launch { pull.animateTo(wanted, CapMotion.snappy()) }
    }

    private fun caught(free: HideBox, snapped: HideBox): Int =
        listOf(
                free.x != snapped.x,
                free.y != snapped.y,
                free.right != snapped.right,
                free.bottom != snapped.bottom,
            )
            .count { it }

    fun release() {
        val free = raw ?: return
        val end = target ?: return
        val wanted =
            HideInsets(
                free.x - end.x,
                free.y - end.y,
                end.right - free.right,
                end.bottom - free.bottom,
            )
        settling = scope.launch {
            pull.animateTo(wanted, CapMotion.snappy())
            finish()
        }
    }

    /** Leaves the box exactly where it was headed. */
    fun finish() {
        val end = target ?: return
        target = null
        following?.cancel()
        apply(end)
        raw = null
        hide.finish()
        settling?.cancel()
    }

    private fun apply(box: HideBox) {
        val area = id
        when {
            area == null -> hide.draw(box)
            grip == HideGrip.INSIDE -> hide.move(area, box)
            else -> hide.resize(area, box)
        }
    }

    private companion object {
        // Times the snapping distance: 24 dp, about a line of body text.
        const val THINNEST = 3.0

        val InsetsConverter =
            TwoWayConverter<HideInsets, AnimationVector4D>(
                {
                    AnimationVector4D(
                        it.left.toFloat(),
                        it.top.toFloat(),
                        it.right.toFloat(),
                        it.bottom.toFloat(),
                    )
                },
                {
                    HideInsets(
                        it.v1.toDouble(),
                        it.v2.toDouble(),
                        it.v3.toDouble(),
                        it.v4.toDouble(),
                    )
                },
            )
    }
}

/** The hidden areas on the video itself, for drawing, moving, resizing and removing them. */
@Composable
internal fun HideStage(
    editor: StudioEditorModel,
    hide: HideModel,
    frame: StudioFrame,
    modifier: Modifier = Modifier,
) {
    val density = LocalDensity.current
    val haptics = rememberCapHaptics()
    val scope = rememberCoroutineScope()
    val display = frame.display
    val snap = with(density) { SNAP.toPx() }
    val drag =
        remember(hide, display) {
            HideDrag(
                hide,
                scope,
                Offset((snap / display.width).toFloat(), (snap / display.height).toFloat()),
            ) {
                haptics.detent()
            }
        }
    val visible = hide.areas.mapNotNull { area -> hide.shown(area)?.let { area to it } }
    val latest by rememberUpdatedState(visible)
    val middle = stringResource(R.string.hide_middle)
    Box(
        modifier
            .fillMaxSize()
            .testTag("hide-stage")
            .semantics {
                onClick(middle) {
                    hide.hide(MIDDLE)
                    true
                }
            }
            .pointerInput(drag, display) {
                val reach = GRIP.toPx().toDouble()
                awaitEachGesture {
                    val down = awaitFirstDown()
                    down.consume()
                    if (editor.isPlaying) editor.pause()
                    drag.finish()
                    val point = down.position
                    val x = (point.x - display.x) / display.width
                    val y = (point.y - display.y) / display.height
                    fun grip(box: HideBox): HideGrip? =
                        display.placed(box).let {
                            HideGrip.at(
                                point.x.toDouble(),
                                point.y.toDouble(),
                                it.left.toDouble(),
                                it.top.toDouble(),
                                it.right.toDouble(),
                                it.bottom.toDouble(),
                                reach,
                            )
                        }
                    val held =
                        latest
                            .sortedByDescending { (area, _) -> area.id == hide.selected }
                            .firstNotNullOfOrNull { (area, box) ->
                                grip(box)?.let { Triple(area, box, it) }
                            }
                    val moved =
                        awaitTouchSlopOrCancellation(down.id) { change, _ -> change.consume() }
                    if (moved == null) {
                        if (currentEvent.changes.any { it.pressed }) return@awaitEachGesture
                        haptics.detent()
                        val line = HideSnapping.line(x, y, hide.lines, TAP.toPx() / display.height)
                        when {
                            held != null -> hide.select(held.first.id)
                            hide.selected != null -> hide.select(null)
                            line != null -> hide.hide(line)
                        }
                        return@awaitEachGesture
                    }
                    if (held == null) {
                        val start = HideBox(x.coerceIn(0.0, 1.0), y.coerceIn(0.0, 1.0), 0.0, 0.0)
                        drag.begin(null, null, start)
                    } else {
                        hide.select(held.first.id)
                        drag.begin(held.first, held.third, held.second)
                    }
                    fun follow(position: Offset) =
                        drag.moveBy(
                            (position.x - point.x) / display.width,
                            (position.y - point.y) / display.height,
                        )
                    follow(moved.position)
                    drag(moved.id) {
                        it.consume()
                        follow(it.position)
                    }
                    drag.release()
                }
            }
    ) {
        TextHints(hide, display, hide.areas.isEmpty() && !editor.isPlaying)
        visible.forEachIndexed { index, (area, box) ->
            val held = drag.holding == area.id || (drag.box != null && area.id == hide.selected)
            HiddenOutline(
                hide = hide,
                area = area,
                place = display.placed(if (held) drag.box ?: box else box),
                selected = area.id == hide.selected && !editor.isPlaying,
                held = held,
                quiet = editor.isPlaying,
                number = index + 1,
                output = Size(frame.output.width.toFloat(), frame.output.height.toFloat()),
            )
        }
        if (!editor.isPlaying) HideStatus(editor, hide)
    }
    LaunchedEffect(editor.isPlaying) { if (editor.isPlaying) drag.finish() }
}

private fun StudioRect.placed(box: HideBox): Rect =
    Rect(
        (x + box.x * width).toFloat(),
        (y + box.y * height).toFloat(),
        (x + box.right * width).toFloat(),
        (y + box.bottom * height).toFloat(),
    )

/** Until something is hidden, the text that one tap would hide is faintly marked. */
@Composable
private fun TextHints(hide: HideModel, display: StudioRect, shown: Boolean) {
    val strength by
        animateFloatAsState(
            if (shown) 1f else 0f,
            CapMotion.fade(),
            label = "text that can be hidden",
        )
    val colour = CapTheme.colors.focus
    Canvas(Modifier.fillMaxSize()) {
        if (strength == 0f) return@Canvas
        for (line in hide.lines) {
            val place = display.placed(line)
            drawRoundRect(
                colour.copy(alpha = 0.2f * strength),
                place.topLeft,
                place.size,
                CornerRadius(4.dp.toPx()),
            )
        }
    }
}

@Composable
private fun HiddenOutline(
    hide: HideModel,
    area: HiddenArea,
    place: Rect,
    selected: Boolean,
    held: Boolean,
    quiet: Boolean,
    number: Int,
    output: Size,
) {
    val density = LocalDensity.current
    val handles by
        animateFloatAsState(
            if (selected) 1f else 0f,
            CapMotion.bouncy(),
            label = "corner handles",
        )
    val line by
        animateFloatAsState(
            if (quiet) 0f else if (selected) 1f else 0.6f,
            CapMotion.fade(),
            label = "outline",
        )
    val colour = CapTheme.colors.focus
    Canvas(Modifier.fillMaxSize()) {
        // A line of text is not much taller than a full handle, which would hide what it holds.
        val handle = (place.height * 0.5f).coerceIn(SMALLEST_HANDLE.toPx(), HANDLE.toPx())
        if (line > 0f)
            outline(place, colour.copy(alpha = line), if (selected) 2.dp.toPx() else 1.dp.toPx())
        if (handles > 0f)
            for (corner in
                listOf(place.topLeft, place.topRight, place.bottomLeft, place.bottomRight)) {
                drawCircle(Color.White, handle / 2 * handles, corner)
                drawCircle(
                    colour,
                    (handle / 2 - 0.75.dp.toPx()) * handles,
                    corner,
                    style = Stroke(1.5.dp.toPx() * handles),
                )
            }
    }
    HiddenSemantics(hide, area, place, selected, number)
    if (selected && !held) RemoveButton(hide, area, place, output, with(density) { REMOVE.toPx() })
}

private fun DrawScope.outline(place: Rect, colour: Color, width: Float) =
    drawRoundRect(colour, place.topLeft, place.size, CornerRadius(4.dp.toPx()), Stroke(width))

@Composable
private fun RemoveButton(
    hide: HideModel,
    area: HiddenArea,
    place: Rect,
    output: Size,
    side: Float,
) {
    val label = stringResource(R.string.hide_remove)
    val gap = with(LocalDensity.current) { 4.dp.toPx() }
    val beside = with(LocalDensity.current) { 8.dp.toPx() }
    val (x, y) =
        when {
            place.right + beside + side <= output.width ->
                place.right + beside to place.center.y - side / 2
            place.top - gap - side >= 0 -> place.center.x - side / 2 to place.top - gap - side
            place.bottom + gap + side <= output.height ->
                place.center.x - side / 2 to place.bottom + gap
            else -> place.center.x - side / 2 to place.center.y - side / 2
        }.let { (x, y) ->
            x.coerceIn(0f, (output.width - side).coerceAtLeast(0f)) to
                y.coerceIn(0f, (output.height - side).coerceAtLeast(0f))
        }
    Box(
        Modifier.offset { IntOffset(x.roundToInt(), y.roundToInt()) }
            .size(REMOVE)
            .clip(CircleShape)
            .clickable(role = Role.Button) { hide.remove(area.id) }
            .semantics { contentDescription = label }
            .testTag("hide-remove"),
        contentAlignment = Alignment.Center,
    ) {
        Box(
            Modifier.size(34.dp).background(CapTheme.colors.tray, CircleShape),
            contentAlignment = Alignment.Center,
        ) {
            Icon(painterResource(CapIcons.Delete), null, Modifier.size(18.dp), Color.White)
        }
    }
}

@Composable
private fun HiddenSemantics(
    hide: HideModel,
    area: HiddenArea,
    place: Rect,
    chosen: Boolean,
    number: Int,
) {
    val density = LocalDensity.current
    val label = stringResource(R.string.hide_area_label, number, hideStyleLabel(area.style))
    val nudges =
        listOf(
            stringResource(R.string.hide_move_up) to HideInsets(0.0, NUDGE, 0.0, -NUDGE),
            stringResource(R.string.hide_move_down) to HideInsets(0.0, -NUDGE, 0.0, NUDGE),
            stringResource(R.string.hide_move_left) to HideInsets(NUDGE, 0.0, -NUDGE, 0.0),
            stringResource(R.string.hide_move_right) to HideInsets(-NUDGE, 0.0, NUDGE, 0.0),
        )
    val larger = stringResource(R.string.hide_larger)
    val smaller = stringResource(R.string.hide_smaller)
    val remove = stringResource(R.string.hide_remove)
    fun box() = hide.shown(area)
    val actions = buildList {
        for ((name, by) in nudges) add(
            CustomAccessibilityAction(name) {
                box()?.let {
                    hide.move(area.id, it.grown(by).inside())
                    hide.finish()
                }
                true
            }
        )
        for ((name, by) in listOf(larger to NUDGE / 2, smaller to -NUDGE / 2)) add(
            CustomAccessibilityAction(name) {
                box()
                    ?.grown(HideInsets(by, by, by, by))
                    ?.takeIf {
                        it.width > 0.02 && it.height > 0.02
                    }
                    ?.let {
                        hide.resize(area.id, it)
                        hide.finish()
                    }
                true
            }
        )
        add(
            CustomAccessibilityAction(remove) {
                hide.remove(area.id)
                true
            }
        )
    }
    Box(
        Modifier.offset { IntOffset(place.left.roundToInt(), place.top.roundToInt()) }
            .requiredSize(
                with(density) { place.width.toDp() },
                with(density) { place.height.toDp() },
            )
            .testTag("hidden-area-$number")
            .semantics {
                contentDescription = label
                selected = chosen
                customActions = actions
                onClick {
                    hide.select(area.id)
                    true
                }
            }
    )
}

private sealed interface HideNotice {
    data class Following(val percent: Int) : HideNotice

    data class Lost(val at: Double) : HideNotice

    data class Earlier(val at: Double) : HideNotice

    data object NotFollowed : HideNotice
}

private fun notice(hide: HideModel): HideNotice? {
    hide.progress?.let {
        return HideNotice.Following((it.second * 100).roundToInt())
    }
    val area = hide.current ?: return null
    if (hide.couldNotFollow(area)) return HideNotice.NotFollowed
    hide.lostAt(area)?.let {
        return HideNotice.Lost(it)
    }
    return hide.earlierStart(area)?.let { HideNotice.Earlier(it) }
}

/** What following is doing and where a person should look, over the top of the picture. */
@Composable
private fun BoxScope.HideStatus(editor: StudioEditorModel, hide: HideModel) {
    val high = hide.current?.let(hide::shown)?.let { it.y < 0.3 } ?: false
    AnimatedContent(
        notice(hide),
        Modifier.align(if (high) Alignment.BottomCenter else Alignment.TopCenter)
            .wrapContentWidth(unbounded = true)
            .padding(4.dp),
        transitionSpec = {
            fadeIn(CapMotion.fade()) togetherWith fadeOut(CapMotion.fade())
        },
        contentAlignment = Alignment.Center,
        contentKey = { it?.javaClass },
        label = "following",
    ) { shown ->
        val text =
            when (shown) {
                null -> return@AnimatedContent
                is HideNotice.Following -> stringResource(R.string.hide_following, shown.percent)
                is HideNotice.Lost ->
                    stringResource(R.string.hide_lost, CapFormat.timestamp(shown.at))
                is HideNotice.Earlier ->
                    stringResource(R.string.hide_earlier, CapFormat.timestamp(shown.at))
                HideNotice.NotFollowed -> stringResource(R.string.hide_not_followed)
            }
        val act: (() -> Unit)? =
            when (shown) {
                is HideNotice.Lost -> {
                    { editor.seek(shown.at) }
                }
                is HideNotice.Earlier -> {
                    { hide.selected?.let(hide::startEarlier) }
                }
                else -> null
            }
        Box(
            Modifier.heightIn(min = 48.dp)
                .clip(RoundedCornerShape(CapTheme.pillRadius))
                .then(
                    if (act == null) Modifier
                    else Modifier.clickable(role = Role.Button, onClick = act)
                )
                .testTag("hide-status"),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                text,
                Modifier.background(CapTheme.colors.tray, RoundedCornerShape(CapTheme.pillRadius))
                    .padding(horizontal = 14.dp, vertical = 8.dp),
                style = CapType.secondary.monospacedDigit(),
                maxLines = 1,
                color = if (act == null) Color.White else CapTheme.colors.link,
            )
        }
    }
}

private val SNAP = 8.dp
private val GRIP = 28.dp
private val TAP = 12.dp
private val HANDLE = 14.dp
private val SMALLEST_HANDLE = 8.dp
private val REMOVE = 48.dp
private const val NUDGE = 0.02
private val MIDDLE = HideBox(0.25, 0.45, 0.5, 0.1)
