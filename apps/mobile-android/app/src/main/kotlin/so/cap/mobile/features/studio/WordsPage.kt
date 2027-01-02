package so.cap.mobile.features.studio

import android.content.Context
import android.graphics.Paint
import android.graphics.Typeface
import android.text.TextPaint
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.tween
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.scrollBy
import androidx.compose.foundation.gestures.snapping.SnapLayoutInfoProvider
import androidx.compose.foundation.gestures.snapping.rememberSnapFlingBehavior
import androidx.compose.foundation.interaction.DragInteraction
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.State
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.geometry.lerp
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.input.pointer.AwaitPointerEventScope
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.PointerId
import androidx.compose.ui.input.pointer.PointerInputChange
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.res.ResourcesCompat
import kotlin.math.abs
import kotlin.math.ceil
import kotlin.math.roundToInt
import kotlinx.coroutines.flow.collectLatest
import so.cap.kit.FlowBand
import so.cap.kit.FlowBox
import so.cap.kit.FlowMetrics
import so.cap.kit.FoldedBox
import so.cap.kit.PageToken
import so.cap.kit.Script
import so.cap.kit.SpokenPage
import so.cap.kit.WordFlow
import so.cap.kit.WordFold
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.drawCapHand
import so.cap.mobile.designsystem.rememberCapHaptics

/**
 * How the words are set: one size, one line height, everything measured once and off the screen.
 */
@Immutable
internal class WordsStyle(
    private val context: Context,
    density: Density,
    val width: Float,
) {
    private val typeface: Typeface =
        ResourcesCompat.getFont(context, R.font.geist_regular) ?: Typeface.DEFAULT
    private val medium: Typeface =
        ResourcesCompat.getFont(context, R.font.geist_medium) ?: Typeface.DEFAULT_BOLD
    val line = with(density) { 36.sp.toPx() }
    private val size = with(density) { 22.sp.toPx() }
    private val small = with(density) { 14.sp.toPx() }
    private val restWidth = small * 0.18f
    private val restGap = small * 0.2f

    /** The two bars before the length of a pause, and the room around both. */
    val rest = Size(restWidth * 2 + restGap, small * 0.62f)
    val restSpace = small * 0.4f
    val pauseRoom = rest.width + restSpace + small / 2
    val fold = Size(size * 1.1f, size * 0.7f)
    val middle = size * 0.25f
    private val second = with(density) { 118.dp.toPx() } * density.fontScale
    private val shortest = with(density) { 8.dp.toPx() }
    val spacing = with(density) { 20.dp.toPx() }
    private val besideFold = with(density) { 5.dp.toPx() }
    val metrics = FlowMetrics(width, words().measureText(" "), fold.width + besideFold * 2)

    /** Where the hand rests at a cut: between its mark and the next word, clear of the dots. */
    val restsBeside = besideFold / 2
    val baseline = words().run { (line - fontMetrics.descent - fontMetrics.ascent) / 2 }

    fun words() =
        TextPaint(Paint.ANTI_ALIAS_FLAG or Paint.SUBPIXEL_TEXT_FLAG).apply {
            textSize = size
            typeface = this@WordsStyle.typeface
            letterSpacing = -0.015f
        }

    fun pauses() =
        TextPaint(Paint.ANTI_ALIAS_FLAG or Paint.SUBPIXEL_TEXT_FLAG).apply {
            textSize = small
            typeface = medium
            fontFeatureSettings = "tnum"
        }

    fun label(token: PageToken): String =
        if (token.kind == PageToken.Kind.PAUSE)
            context.getString(R.string.words_pause, token.duration)
        else token.text

    fun widths(page: SpokenPage, labels: List<String>): FloatArray {
        val words = words()
        val pauses = pauses()
        return FloatArray(page.tokens.size) { index ->
            val token = page.tokens[index]
            when (token.kind) {
                PageToken.Kind.WORD -> words.measureText(labels[index])
                PageToken.Kind.PAUSE -> pauses.measureText(labels[index]) + pauseRoom
                PageToken.Kind.SPEECH -> (token.duration * second).toFloat().coerceAtLeast(shortest)
            }
        }
    }
}

/** The page as it is laid out for one width and one set of cuts. */
@Immutable
internal class WordsView(
    val page: SpokenPage,
    val gone: BooleanArray,
    val style: WordsStyle,
    val labels: List<String>,
    private val widths: FloatArray,
    previous: WordsView?,
) {
    val flows: List<WordFlow> =
        page.paragraphs.mapIndexed { index, paragraph ->
            previous
                ?.takeIf { it.page === page && it.style === style }
                ?.takeIf { before -> paragraph.all { before.gone[it] == gone[it] } }
                ?.flows
                ?.get(index) ?: WordFlow.lay(page.tokens, paragraph, gone, widths, style.metrics)
        }

    /** How wide the text of a token is, without measuring it again for every frame. */
    fun natural(token: Int) =
        if (page.tokens[token].kind == PageToken.Kind.PAUSE) widths[token] - style.pauseRoom
        else widths[token]

    fun with(gone: BooleanArray) = WordsView(page, gone, style, labels, widths, this)

    companion object {
        fun of(page: SpokenPage, gone: BooleanArray, style: WordsStyle): WordsView {
            val labels = page.tokens.map(style::label)
            return WordsView(page, gone, style, labels, style.widths(page, labels), null)
        }
    }
}

@Immutable
internal class WordsColors(
    val text: Color,
    val quiet: Color,
    val bar: Color,
    val mark: Color,
    val fold: Color,
    val now: Color,
    val picked: Color,
    val found: Color,
    val hand: Color,
    val canvas: Color,
)

@Composable
internal fun wordsColors() =
    with(CapTheme.colors) {
        WordsColors(
            text = Color.White,
            quiet = onCanvasSecondary,
            bar = Color(0xFF36558A),
            mark = link,
            fold = link.copy(alpha = 0.2f),
            now = selectedTray,
            picked = action,
            found = link.copy(alpha = 0.28f),
            hand = playhead,
            canvas = canvas,
        )
    }

/** Finds words under a finger and keeps the hand in sight while the video plays. */
@Stable
internal class WordsPageState(
    val list: LazyListState,
    val words: WordsModel,
    view: WordsView,
) {
    var view by mutableStateOf(view)
    var margin by mutableFloatStateOf(0f)
    var pull by mutableFloatStateOf(0f)
    var following by mutableStateOf(true)
    private var anchor: IntRange? = null
    private var finger = Offset.Zero

    val current: Boolean
        get() = view.page === words.page

    private class Spot(val paragraph: Int, val flow: WordFlow, val line: Int, val x: Float)

    private fun spot(at: Offset, near: Boolean): Spot? {
        val items = list.layoutInfo.visibleItemsInfo.filter { it.key is Int }
        val start = list.layoutInfo.viewportStartOffset
        val y = at.y + start
        val item =
            items.firstOrNull { y >= it.offset && y < it.offset + it.size }
                ?: items
                    .takeIf { near }
                    ?.minByOrNull {
                        minOf(abs(y - it.offset), abs(y - it.offset - it.size))
                    }
                ?: return null
        val paragraph = item.key as Int
        val flow = view.flows.getOrNull(paragraph) ?: return null
        val line = ((y - item.offset) / view.style.line).toInt().coerceIn(0, flow.lines - 1)
        return Spot(paragraph, flow, line, at.x - margin)
    }

    fun mark(at: Offset, reach: Float): IntRange? =
        spot(at, near = false)?.let { it.flow.mark(it.line, it.x, reach)?.tokens }

    fun word(at: Offset, near: Boolean = false): FlowBox? =
        spot(at, near)?.let { it.flow.nearest(it.line, it.x) }

    fun end(at: Offset, reach: Float): IntRange? {
        val picked = words.selection ?: return null
        val spot = spot(at, near = true) ?: return null
        val bands = spot.flow.bands(picked)
        val y = at.y + list.layoutInfo.viewportStartOffset
        val item = list.layoutInfo.visibleItemsInfo.firstOrNull { it.key == spot.paragraph }
        val top = item?.offset ?: return null
        val paragraph = view.page.paragraphs[spot.paragraph]
        fun close(x: Float, line: Float) =
            abs(spot.x - x) <= reach && abs(y - top - line * view.style.line) <= reach
        val first = bands.firstOrNull()?.takeIf { picked.first in paragraph }
        val last = bands.lastOrNull()?.takeIf { picked.last in paragraph }
        return when {
            last != null && close(last.right, last.line + 0.9f) -> picked.first..picked.first
            first != null && close(first.left, first.line + 0.1f) -> picked.last..picked.last
            else -> null
        }
    }

    fun begin(from: IntRange, at: Offset) {
        anchor = from
        following = false
        drag(at)
    }

    fun drag(to: Offset): Boolean {
        finger = to
        val height = list.layoutInfo.viewportSize.height
        val edge = view.style.line * 1.4f
        pull =
            when {
                to.y < edge -> (to.y - edge) / edge
                to.y > height - edge -> (to.y - height + edge) / edge
                else -> 0f
            }.coerceIn(-1.5f, 1.5f)
        return reselect()
    }

    fun reselect(): Boolean {
        val from = anchor ?: return false
        val box = word(finger, near = true) ?: return false
        val next = minOf(from.first, box.tokens.first)..maxOf(from.last, box.tokens.last)
        if (next == words.selection) return false
        words.select(next)
        return true
    }

    fun finish() {
        anchor = null
        pull = 0f
    }

    /** The two ends of what is picked by hand, each with the top of the line it is on. */
    fun Density.ends(): List<Pair<Offset, Float>> {
        val picked = words.selection?.takeIf { words.fixing == null } ?: return emptyList()
        val out = HANDLE_OUT.toPx()
        return listOfNotNull(
            at(picked.first)?.let { (band, top) ->
                Offset(margin + band.left - out, top) to top
            },
            at(picked.last, last = true)?.let { (band, top) ->
                Offset(margin + band.right + out, top + view.style.line) to top
            },
        )
    }

    private fun at(token: Int, last: Boolean = false): Pair<FlowBand, Float>? {
        val picked = words.selection ?: return null
        val paragraph = view.page.paragraphOf(token)
        val item = list.layoutInfo.visibleItemsInfo.firstOrNull { it.key == paragraph }
        val bands = view.flows.getOrNull(paragraph)?.bands(picked).orEmpty()
        val band = (if (last) bands.lastOrNull() else bands.firstOrNull()) ?: return null
        val top = item?.let { it.offset - list.layoutInfo.viewportStartOffset } ?: return null
        return band to top + band.line * view.style.line
    }

    /** How far the page is from having a whole line at its top. */
    fun toWholeLine(): Float {
        val flow = view.flows.getOrNull(list.firstVisibleItemIndex) ?: return 0f
        val line = view.style.line
        val at = list.firstVisibleItemScrollOffset
        val next = (at / line).roundToInt()
        val rest = if (next < flow.lines) next * line else flow.lines * line + view.style.spacing
        return rest - at
    }

    suspend fun reveal(token: Int) {
        val paragraph = view.page.paragraphOf(token)
        if (paragraph < 0) return
        val line = view.flows[paragraph].box(token)?.line ?: return
        val info = list.layoutInfo
        val height = info.viewportSize.height - info.beforeContentPadding - info.afterContentPadding
        val item = info.visibleItemsInfo.firstOrNull { it.key == paragraph }
        val top = item?.let { it.offset + line * view.style.line }
        val comfortable = top != null && top >= 0f && top + view.style.line <= height * 0.66f
        if (comfortable) return
        var first = paragraph
        var above = line
        repeat((height * 0.24f / view.style.line).toInt()) {
            if (above > 0) above-- else if (first > 0) above = view.flows[--first].lines - 1
        }
        list.animateScrollToItem(first, (above * view.style.line).roundToInt())
    }
}

@Composable
internal fun WordsPage(
    state: WordsPageState,
    editor: StudioEditorModel,
    padding: PaddingValues,
    /** What the bar covers at the foot of the page, in pixels. */
    covered: () -> Int,
    modifier: Modifier = Modifier,
) {
    val words = state.words
    val view = state.view
    val colors = wordsColors()
    val haptics = rememberCapHaptics()
    val now = remember(state) { derivedStateOf { state.view.page.at(editor.playheadSource) } }
    LaunchedEffect(state) {
        snapshotFlow { state.pull }
            .collect { pull ->
                if (pull == 0f) return@collect
                var last = withFrameNanos { it }
                while (state.pull != 0f) {
                    val frame = withFrameNanos { it }
                    val seconds = (frame - last) / 1e9f
                    last = frame
                    state.list.scrollBy(state.pull * state.view.style.line * SCROLL_LINES * seconds)
                    if (state.reselect()) haptics.tick()
                }
            }
    }
    LaunchedEffect(state) {
        state.list.interactionSource.interactions.collect {
            if (it is DragInteraction.Start) state.following = false
        }
    }
    LaunchedEffect(state, editor.isPlaying) {
        if (!editor.isPlaying) return@LaunchedEffect
        state.following = true
        snapshotFlow { now.value.takeIf { state.following } }
            .collect { token -> if (token != null) state.reveal(token) }
    }
    LaunchedEffect(words.found) { words.found?.let { state.reveal(it.first) } }
    LaunchedEffect(state) {
        snapshotFlow {
            words.fixing to state.list.layoutInfo.run { viewportSize to afterContentPadding }
        }
            .collectLatest { (token) -> if (token != null) state.reveal(token) }
    }
    LaunchedEffect(words.suggestion) {
        if (words.suggestion != null) words.picked.firstOrNull()?.let { state.reveal(it.first) }
    }
    LazyColumn(
        modifier.testTag("studio-words-page").wholeLines(state, covered, colors).pointerInput(
            state
        ) {
            awaitEachGesture {
                pickWords(state, editor) {
                    haptics.tick()
                }
            }
        },
        state = state.list,
        contentPadding = padding,
        flingBehavior = rememberSnapFlingBehavior(remember(state) { WholeLines(state) }),
    ) {
        items(view.flows.size, key = { it }, contentType = { "words" }) { index ->
            Paragraph(index, view, words, editor, now, colors, state.margin)
        }
    }
}

/** Scrolling comes to rest with a whole line at the top. */
private class WholeLines(private val state: WordsPageState) : SnapLayoutInfoProvider {
    override fun calculateApproachOffset(velocity: Float, decayOffset: Float) = decayOffset

    override fun calculateSnapOffset(velocity: Float): Float {
        return if (state.list.canScrollForward) state.toWholeLine() else 0f
    }
}

/**
 * Every line is shown or hidden whole, with its marking, so none is ever cut through. The last one
 * that fits is faint while there is more below it.
 */
private fun Modifier.wholeLines(
    state: WordsPageState,
    covered: () -> Int,
    colors: WordsColors,
): Modifier = drawWithContent {
    drawContent()
    val info = state.list.layoutInfo
    val line = state.view.style.line
    val foot = size.height - covered()
    val last = info.visibleItemsInfo.lastOrNull() ?: return@drawWithContent
    val more =
        if (last.index < info.totalItemsCount - 1) 1f
        else {
            val end = last.offset + last.size - state.view.style.spacing - info.viewportStartOffset
            (1 - (foot - end) / (line * LAST_CLEAR)).coerceIn(0f, 1f)
        }
    fun shown(top: Float) =
        minOf(1 + (top / line - CLEAR_TOP) / SOFT, atFoot(foot - top - line, line, more))
            .coerceIn(0f, 1f)
    for (item in info.visibleItemsInfo) {
        val start = (item.offset - info.viewportStartOffset).toFloat()
        for (row in 0 until ceil(item.size / line).toInt()) {
            val top = start + row * line
            if (top + line <= 0f || top >= foot) continue
            val hidden = 1 - shown(top)
            if (hidden > 0f) {
                val from = maxOf(0f, top)
                val end =
                    minOf(top + line, item.offset - info.viewportStartOffset + item.size.toFloat())
                drawRect(
                    colors.canvas,
                    Offset(0f, from),
                    Size(size.width, (end - from).coerceAtLeast(0f)),
                    alpha = hidden,
                )
            }
        }
    }
    drawRect(colors.canvas, Offset(0f, foot), Size(size.width, size.height - foot))
    with(state) { ends() }.forEach { (at, top) -> handle(at, colors, shown(top)) }
}

private fun atFoot(room: Float, line: Float, more: Float): Float {
    val faint =
        if (room < 0f) FAINT_LINE * (1 + room / line / SOFT)
        else FAINT_LINE + (1 - FAINT_LINE) * ((room / line - CLEAR) / SOFT_CLEAR).coerceIn(0f, 1f)
    return 1 - more * (1 - faint.coerceAtLeast(0f))
}

/** Sideways picks words and up or down scrolls, so neither has to wait for the other. */
private suspend fun AwaitPointerEventScope.pickWords(
    state: WordsPageState,
    editor: StudioEditorModel,
    onWord: () -> Unit,
) {
    val words = state.words
    val down = awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
    val wasScrolling = state.list.isScrollInProgress
    if (!state.current) return
    val handle = state.end(down.position, HANDLE_REACH.toPx())
    if (handle != null) {
        down.consume()
        editor.pause()
        state.begin(handle, down.position)
        follow(down.id, state, onWord)
        return
    }
    val start = state.word(down.position) ?: return
    val touch = withTimeoutOrNull(viewConfiguration.longPressTimeoutMillis) { touch(down) }
    if (wasScrolling || touch == Touch.SCROLL) return
    if (touch != Touch.TAP) {
        editor.pause()
        state.begin(start.tokens, down.position)
        onWord()
        follow(down.id, state, onWord)
        return
    }
    val mark = state.mark(down.position, MARK_REACH.toPx())
    when {
        mark != null -> {
            onWord()
            words.restore(mark.first)
        }
        words.toggle(start.tokens.first) -> onWord()
        else -> {
            words.clear()
            state.following = true
            editor.seekSource(words.page.tokens[start.tokens.first].start)
        }
    }
}

private enum class Touch {
    TAP,
    PICK,
    SCROLL,
}

private suspend fun AwaitPointerEventScope.touch(down: PointerInputChange): Touch {
    while (true) {
        val change =
            awaitPointerEvent(PointerEventPass.Initial).changes.firstOrNull { it.id == down.id }
        if (change == null) return Touch.SCROLL
        if (!change.pressed) return Touch.TAP
        val moved = change.position - down.position
        val across = abs(moved.x)
        val along = abs(moved.y)
        if (maxOf(across, along) > viewConfiguration.touchSlop) {
            return if (across > along) Touch.PICK else Touch.SCROLL
        }
    }
}

private suspend fun AwaitPointerEventScope.follow(
    pointer: PointerId,
    state: WordsPageState,
    onWord: () -> Unit,
) {
    try {
        while (true) {
            val event = awaitPointerEvent(PointerEventPass.Initial)
            val change = event.changes.firstOrNull { it.id == pointer } ?: break
            event.changes.forEach { it.consume() }
            if (!change.pressed) break
            if (state.drag(change.position)) onWord()
        }
    } finally {
        state.finish()
    }
}

/** Where every word of a paragraph is, at rest and while it closes over a cut. */
@Stable
private class ParagraphMotion(view: WordsView, flow: WordFlow) {
    private class Fold(val from: WordFlow, val steps: WordFold)

    private val time = Animatable(1f)
    private var fold: Fold? by mutableStateOf(null)

    var view by mutableStateOf(view)
        private set

    var flow by mutableStateOf(flow)
        private set

    val isMoving: Boolean
        get() = fold != null

    val lines: Float
        get() = fold?.steps?.lines(time.value) ?: flow.lines.toFloat()

    /** The marking goes with the words that are being cut. */
    fun marking(picked: List<FlowBand>): List<FlowBand> = fold?.steps?.cutting(time.value) ?: picked

    fun boxes(): List<FoldedBox> =
        fold?.steps?.at(time.value) ?: flow.boxes.map { FoldedBox(it, 1f) }

    /** Where the hand is on [token]: it travels with the words, so it is never out of sight. */
    fun hand(token: Int, through: Float): Offset? {
        val to = flow.box(token)?.let { place(it, through) }
        val fold = fold ?: return to
        val from = fold.from.box(token)?.let { place(it, through) } ?: return to
        return lerp(from, to ?: return from, fold.steps.slide(time.value))
    }

    private fun place(box: FlowBox, through: Float): Offset {
        val along = if (box.cut) box.width - view.style.restsBeside else box.width * through
        val x = if (flow.rightToLeft) box.right - along else box.left + along
        return Offset(x, box.line.toFloat())
    }

    suspend fun move(view: WordsView, flow: WordFlow) {
        if (this.flow === flow) {
            this.view = view
            return
        }
        if (fold != null) time.animateTo(1f, tween(HURRY_MILLIS, easing = LinearEasing))
        val folds = this.view.page.tokens.size == view.page.tokens.size
        val from = this.flow
        if (folds) time.snapTo(0f)
        Snapshot.withMutableSnapshot {
            fold = if (folds) Fold(from, WordFold(from, flow)) else null
            this.view = view
            this.flow = flow
        }
        if (folds) time.animateTo(1f, tween(WordFold.MILLIS, easing = LinearEasing))
        fold = null
    }
}

@Composable
private fun Paragraph(
    index: Int,
    view: WordsView,
    words: WordsModel,
    editor: StudioEditorModel,
    now: State<Int?>,
    colors: WordsColors,
    margin: Float,
) {
    val flow = view.flows[index]
    val paragraph = view.page.paragraphs[index]
    val style = view.style
    val motion = remember { ParagraphMotion(view, flow) }
    LaunchedEffect(view, flow) { motion.move(view, flow) }
    val picked by
        remember(flow) { derivedStateOf { words.picked.flatMap { flow.bandsIn(paragraph, it) } } }
    val found by
        remember(flow) {
            derivedStateOf {
                words.matches.flatMap { run ->
                    flow.bandsIn(paragraph, run).map { it to (run == words.found) }
                }
            }
        }
    val here by remember(paragraph) { derivedStateOf { now.value?.takeIf { it in paragraph } } }
    val lastPicked = remember { mutableStateOf(emptyList<FlowBand>()) }
    if (picked.isNotEmpty()) SideEffect { lastPicked.value = picked }
    // Words that are being cut keep their marking until the page is laid out without them, so both
    // go together.
    val going by
        remember(view) { derivedStateOf { words.page === view.page && words.gone !== view.gone } }
    val isMarked = picked.isNotEmpty() || (going && lastPicked.value.isNotEmpty())
    val marked by
        animateFloatAsState(
            if (isMarked) 1f else 0f,
            if (isMarked) snap() else CapMotion.fade(),
            label = "words picked",
        ) {
            if (it == 0f) lastPicked.value = emptyList()
        }
    val ink = remember(style) { WordsInk(style) }
    val text = remember(view.page, paragraph) { view.page.text(paragraph) }
    val cutLabel = stringResource(R.string.words_cut_paragraph)
    val restoreLabel = stringResource(R.string.words_restore)
    val playLabel = stringResource(R.string.words_go_here)
    Spacer(
        Modifier.fillMaxWidth()
            .testTag("words-paragraph-$index")
            .semantics {
                contentDescription = text
                onClick(playLabel) {
                    editor.seekSource(view.page.tokens[paragraph.first].start)
                    true
                }
                customActions = buildList {
                    add(
                        CustomAccessibilityAction(cutLabel) {
                            words.select(paragraph)
                            words.cut()
                            true
                        }
                    )
                    paragraph
                        .firstOrNull { view.gone[it] }
                        ?.let { gone ->
                            add(
                                CustomAccessibilityAction(restoreLabel) {
                                    words.restore(gone)
                                    true
                                }
                            )
                        }
                }
            }
            .layout { measurable, constraints ->
                val height = (motion.lines * style.line + style.spacing).roundToInt()
                val placeable = measurable.measure(Constraints.fixed(constraints.maxWidth, height))
                layout(placeable.width, height) { placeable.place(0, 0) }
            }
            .drawWithContent {
                translate(margin) {
                    val token = here
                    val box = token?.let { now ->
                        motion.boxes().firstOrNull { !it.box.cut && now in it.box.tokens }
                    }
                    if (
                        box != null &&
                            picked.isEmpty() &&
                            motion.view.page.tokens[token].kind != PageToken.Kind.SPEECH
                    ) {
                        val place = box.box
                        band(
                            FlowBand(place.line, place.left, place.right),
                            style.line,
                            colors.now,
                            box.alpha,
                        )
                    }
                    if (!motion.isMoving) {
                        found.forEach { (band, strong) ->
                            band(band, style.line, if (strong) colors.mark else colors.found)
                        }
                    }
                    val bands = picked.ifEmpty { lastPicked.value }
                    if (bands.isNotEmpty())
                        motion.marking(bands).forEach {
                            band(
                                it,
                                style.line,
                                colors.picked,
                                if (picked.isEmpty()) marked else 1f,
                            )
                        }
                }
                drawContent()
                translate(margin) {
                    here?.let { hand(it, motion, editor, style, colors) }
                }
            }
            // The words have a layer of their own, so the hand moves over them without them being
            // drawn again.
            .graphicsLayer {}
            .drawBehind {
                translate(margin) {
                    val strong = found.filter { it.second }.map { it.first }
                    for (place in motion.boxes()) {
                        val box = place.box
                        if (box.cut) fold(box, style, colors, place.alpha)
                        else
                            word(
                                motion.view,
                                place,
                                ink,
                                colors,
                                when {
                                    motion.isMoving -> null
                                    strong.any { it.covers(box) } -> DARK_ON_FOUND
                                    picked.any { it.covers(box) } -> colors.text
                                    else -> null
                                },
                            )
                    }
                }
            }
    )
}

private fun FlowBand.covers(box: FlowBox) =
    line == box.line && box.left >= left - 0.5f && box.right <= right + 0.5f

private fun WordFlow.bandsIn(paragraph: IntRange, run: IntRange): List<FlowBand> =
    if (run.last < paragraph.first || run.first > paragraph.last) emptyList() else bands(run)

private fun DrawScope.band(band: FlowBand, line: Float, color: Color, alpha: Float = 1f) {
    if (alpha <= 0f) return
    val reach = BAND_REACH.toPx()
    val inset = 2.dp.toPx()
    drawRoundRect(
        color,
        Offset(band.left - reach, band.line * line + inset),
        Size(band.right - band.left + reach * 2, line - inset * 2),
        CornerRadius(7.dp.toPx()),
        alpha = alpha,
    )
}

/** On the corner of the marking, clear of the first and last letters. */
private fun DrawScope.handle(at: Offset, colors: WordsColors, alpha: Float) {
    drawCircle(Color.White, 6.5.dp.toPx(), at, alpha)
    drawCircle(colors.picked, 4.dp.toPx(), at, alpha)
}

private fun DrawScope.hand(
    token: Int,
    motion: ParagraphMotion,
    editor: StudioEditorModel,
    style: WordsStyle,
    colors: WordsColors,
) {
    val word = motion.view.page.tokens[token]
    val through =
        if (!word.timed) 0.5f
        else ((editor.playheadSource - word.start) / word.duration).coerceIn(0.0, 1.0).toFloat()
    val at = motion.hand(token, through) ?: return
    drawCapHand(
        tip = Offset(at.x, (at.y + 1) * style.line - 1.dp.toPx()),
        length = style.line + 1.dp.toPx(),
        color = colors.hand,
        headWidth = 9.dp,
    )
}

private class WordsInk(val style: WordsStyle) {
    private val words = style.words()
    private val pauses = style.pauses()

    fun paint(token: PageToken) = if (token.kind == PageToken.Kind.PAUSE) pauses else words
}

/** Three dots in a pill: something is folded away here. */
private fun DrawScope.fold(box: FlowBox, style: WordsStyle, colors: WordsColors, alpha: Float) {
    val width = minOf(style.fold.width, box.width)
    val height = style.fold.height
    val middle = Offset(box.middle, box.line * style.line + style.baseline - style.middle)
    drawRoundRect(
        colors.fold,
        middle - Offset(width / 2, height / 2),
        Size(width, height),
        CornerRadius(height / 2),
        alpha = alpha,
    )
    val dot = height * 0.1f
    for (step in -1..1) {
        drawCircle(colors.mark, dot, middle + Offset(step * width * 0.22f, 0f), alpha = alpha)
    }
}

private fun DrawScope.word(
    view: WordsView,
    place: FoldedBox,
    ink: WordsInk,
    colors: WordsColors,
    tint: Color?,
) {
    val style = ink.style
    val box = place.box
    val index = box.tokens.first
    val token = view.page.tokens[index]
    val top = box.line * style.line
    if (token.kind == PageToken.Kind.SPEECH) {
        val height = style.line * 0.28f
        drawRoundRect(
            colors.bar,
            Offset(box.left, top + (style.line - height) / 2),
            Size(box.width, height),
            CornerRadius(height / 2),
        )
        return
    }
    val pause = token.kind == PageToken.Kind.PAUSE
    val text = view.labels[index]
    val paint = ink.paint(token)
    val color = (tint ?: if (pause) colors.quiet else colors.text).copy(alpha = place.alpha)
    paint.color = color.toArgb()
    val natural = view.natural(index)
    var left = box.left
    var baseline = top + style.baseline
    var room = box.width
    if (pause) {
        baseline -= 1.dp.toPx()
        val before = (style.rest.width + style.restSpace) * place.squeeze
        val start = box.left + (box.width - before - natural * place.squeeze) / 2
        val bar = style.rest.width * 0.32f * place.squeeze
        for (edge in listOf(start, start + style.rest.width * place.squeeze - bar)) {
            drawRoundRect(
                color,
                Offset(edge, baseline - style.rest.height - 1.dp.toPx()),
                Size(bar, style.rest.height),
                CornerRadius(bar / 2),
            )
        }
        left = start + before
        room = natural * place.squeeze
    }
    paint.textScaleX = if (natural > room && natural > 0f) (room / natural) else 1f
    drawContext.canvas.nativeCanvas.drawTextRun(
        text,
        0,
        text.length,
        0,
        text.length,
        left,
        baseline,
        Script.direction(text) == Script.Direction.RIGHT_TO_LEFT,
        paint,
    )
    paint.textScaleX = 1f
}

private const val SCROLL_LINES = 9f
private const val HURRY_MILLIS = 90
private val BAND_REACH = 2.5.dp
private val HANDLE_OUT = 4.5.dp
private const val FAINT_LINE = 0.38f

// In lines: how far a line goes while it appears, and how much room below it means it isn't the
// last one that fits.
private const val SOFT = 0.12f
private const val CLEAR = 0.85f
private const val LAST_CLEAR = 0.25f
private const val SOFT_CLEAR = 0.3f
private const val CLEAR_TOP = 0.02f
private val DARK_ON_FOUND = Color(0xFF081A3D)
private val HANDLE_REACH = 24.dp
private val MARK_REACH = 14.dp
