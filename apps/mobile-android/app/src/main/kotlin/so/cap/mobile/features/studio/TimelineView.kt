package so.cap.mobile.features.studio

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.AnimationState
import androidx.compose.animation.core.DecayAnimationSpec
import androidx.compose.animation.core.animate
import androidx.compose.animation.core.animateDecay
import androidx.compose.animation.core.withInfiniteAnimationFrameNanos
import androidx.compose.runtime.MutableDoubleState
import androidx.compose.runtime.Stable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableDoubleStateOf
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.geometry.Offset
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min
import kotlin.math.sign
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.launch
import so.cap.kit.AudioPeaks
import so.cap.kit.BlockDrag
import so.cap.kit.CapFormat
import so.cap.kit.ClipShuffle
import so.cap.kit.ClipSpan
import so.cap.kit.EditRange
import so.cap.kit.FilmstripPlan
import so.cap.kit.PlaybackClock
import so.cap.kit.TimelineScale
import so.cap.kit.TimelineSnap
import so.cap.kit.TimelineTargets
import so.cap.kit.TrimDrag
import so.cap.kit.TrimEdge
import so.cap.kit.spans
import so.cap.mobile.designsystem.CapHaptics
import so.cap.mobile.designsystem.CapMotion

/**
 * Where the timeline is looking and what a finger is doing to it. The hand stands still in the
 * middle and the film moves under it, so [time] is the moment under the hand. Everything here is
 * read while drawing or placing, never while composing.
 */
@Stable
internal class TimelineView(
    val model: StudioEditorModel,
    private val scope: CoroutineScope,
    private val decay: DecayAnimationSpec<Float>,
    private val haptics: CapHaptics,
    private val length: (Double) -> String,
    val density: Float,
    /** The widest a picture on the film gets, for a film [REFERENCE_FILM] high. */
    val tile: Float,
    zoom: MutableDoubleState,
) {
    sealed interface Hit {
        data object Ruler : Hit

        data object Empty : Hit

        data class Clip(val index: Int) : Hit

        data class Handle(val clip: Int, val edge: TrimEdge) : Hit

        data class Block(val lane: Int, val index: Int, val part: BlockDrag.Part) : Hit
    }

    var time by mutableDoubleStateOf(model.outputTime)
        private set

    var scale by zoom
        private set

    /** [time] once nothing moves any more; what TalkBack's targets are placed by. */
    var restedAt by mutableDoubleStateOf(model.outputTime)
        private set

    var width by mutableIntStateOf(0)
        private set

    private var height by mutableIntStateOf(0)

    var lanes: List<TimelineLane> by mutableStateOf(emptyList())

    var sound: AudioPeaks? = null

    val spans: List<ClipSpan> by derivedStateOf { model.displayedTimeline.spans }

    private val duration: Double
        get() = spans.lastOrNull()?.end ?: 0.0

    val centre: Double
        get() = width / 2.0

    private val limits by derivedStateOf {
        TimelineScale(model.timeline.outputDuration, width.toDouble(), tile.toDouble())
    }

    fun position(of: Double): Float = (centre + (of - time) * scale).toFloat()

    fun timeAt(x: Float): Double = if (scale > 0) time + (x - centre) / scale else time

    private val shownLanes by derivedStateOf {
        var room = height - ruler - MARGIN * density - SMALLEST_FILM * density
        lanes.takeWhile { lane ->
            room -= (lane.height.value + LANE_GAP) * density
            room >= 0
        }
    }

    val visibleLanes: List<TimelineLane>
        get() = shownLanes

    val ruler = RULER * density

    val filmTarget: Float by derivedStateOf {
        val taken = shownLanes.sumOf { (it.height.value + LANE_GAP).toDouble() }.toFloat()
        (height - ruler - (MARGIN + taken) * density).coerceIn(
            min(SMALLEST_FILM * density, max(0f, height - ruler)),
            LARGEST_FILM * density,
        )
    }

    private val film = Animatable(0f)

    val filmHeight: Float
        get() = if (film.value == 0f) filmTarget else film.value

    suspend fun settleFilm(target: Float) {
        if (film.value == 0f) film.snapTo(target) else film.animateTo(target, CapMotion.smooth())
    }

    fun laneTop(index: Int): Float {
        var top = ruler + filmHeight + LANE_GAP * density
        for (at in 0 until min(index, lanes.size)) top +=
            (lanes[at].height.value + LANE_GAP) * density
        return top
    }

    fun resized(width: Int, height: Int) {
        if (width == this.width && height == this.height) return
        this.width = width
        this.height = height
        scale = if (scale == 0.0) limits.initial else limits.clamp(scale)
    }

    /** The level of the filmstrip to draw a clip playing at [rate] with. */
    fun step(rate: Double): Int =
        if (scale > 0) FilmstripPlan.step(tile / scale * rate) else FilmstripPlan.COARSEST

    var grip: Grip? by mutableStateOf(null)
        private set

    var touched by mutableStateOf(false)

    /** From 0 to 1 while the hand's head is grown into the time under it. */
    val clock = Animatable(0f)

    /** From 0 to 1 while a clip is lifted and every clip is an equal tile. */
    var lift by mutableFloatStateOf(0f)
        private set

    var lifted by mutableIntStateOf(-1)
        private set

    private var tiles = FloatArray(0)

    fun tileLeft(index: Int): Float = tiles.getOrElse(index) { 0f }

    val tileWidth: Float
        get() = min(TILE * density, (width - TILE_GAP * density * 2) / 3)

    private var motion: Job? = null
    private var finger = 0f

    /** Stops the film where it is. True when it was moving, so that touch was only to stop it. */
    fun halt(): Boolean {
        val moving = motion?.isActive == true
        motion?.cancel()
        motion = null
        return moving
    }

    fun hit(at: Offset): Hit {
        if (at.y < ruler) return Hit.Ruler
        val filmBottom = ruler + filmHeight
        if (at.y <= filmBottom + LANE_GAP * density / 2 || shownLanes.isEmpty()) {
            handleAt(at.x)?.let {
                return it
            }
            val under = timeAt(at.x)
            return spans
                .firstOrNull { under >= it.start && under < it.end }
                ?.let { Hit.Clip(it.index) } ?: Hit.Empty
        }
        val lane =
            shownLanes.indices.minByOrNull {
                abs(at.y - laneTop(it) - shownLanes[it].height.value * density / 2)
            } ?: return Hit.Empty
        return blockAt(lane, at.x) ?: Hit.Empty
    }

    /** Whether a drag starting at [hit] moves it, rather than the film. */
    fun holds(hit: Hit): Boolean =
        when (hit) {
            is Hit.Handle -> true
            is Hit.Block ->
                shownLanes.getOrNull(hit.lane)?.let {
                    it.editing != null &&
                        it.selection(hit.index) == model.selection &&
                        hit.part in it.blocks[hit.index].parts
                } == true
            else -> false
        }

    private fun handleAt(x: Float): Hit? {
        val span = model.activeClip?.let { spans.getOrNull(it) } ?: return null
        val start = position(span.start)
        val end = position(span.end)
        val inside = min(REACH_IN * density, (end - start) / 3)
        val outside = REACH_OUT * density
        val fromStart = x in start - outside..start + inside
        val fromEnd = x in end - inside..end + outside
        return when {
            fromStart -> Hit.Handle(span.index, TrimEdge.START)
            fromEnd -> Hit.Handle(span.index, TrimEdge.END)
            else -> null
        }
    }

    private fun blockAt(laneAt: Int, x: Float): Hit? {
        val lane = shownLanes[laneAt]
        for (held in lane.blocks.indices) {
            if (lane.editing == null || lane.selection(held) != model.selection) continue
            if (lane.blocks[held].onTap != null) continue
            val start = position(lane.blocks[held].start)
            val end = position(lane.blocks[held].end)
            val inside = min(BLOCK_REACH_IN * density, (end - start) / 3)
            val part =
                when {
                    x < start - REACH_OUT * density || x > end + REACH_OUT * density -> null
                    x < start + inside -> BlockDrag.Part.START
                    x > end - inside -> BlockDrag.Part.END
                    else -> BlockDrag.Part.BODY
                }
            if (part != null) return Hit.Block(laneAt, held, part)
        }
        val nearest =
            lane.blocks.indices.minByOrNull { distance(lane.blocks[it], x) } ?: return null
        val narrow = position(lane.blocks[nearest].end) - position(lane.blocks[nearest].start)
        val spare = max(0f, 48 * density - narrow) / 2
        return if (distance(lane.blocks[nearest], x) <= spare)
            Hit.Block(laneAt, nearest, BlockDrag.Part.BODY)
        else null
    }

    private fun distance(block: TimelineBlock, x: Float): Float {
        val start = position(block.start)
        val end = position(block.end)
        return if (x < start) start - x else if (x > end) x - end else 0f
    }

    fun tap(hit: Hit, x: Float) {
        when (hit) {
            Hit.Ruler -> {
                if (model.isPlaying) model.pause()
                model.seek(timeAt(x))
            }
            Hit.Empty -> model.select(TimelineSelection.Nothing)
            is Hit.Handle -> Unit
            is Hit.Clip -> pick(TimelineSelection.Clip(hit.index))
            is Hit.Block -> {
                val lane = shownLanes.getOrNull(hit.lane) ?: return
                val block = lane.blocks.getOrNull(hit.index) ?: return
                block.onTap?.let {
                    haptics.detent()
                    it()
                    return
                }
                val next = lane.selection(hit.index)
                pick(next)
                val doubt = block.doubts.firstOrNull { timeAt(x) in it.start..it.end }
                if (model.selection == next && doubt != null) {
                    model.seek(doubt.start)
                    return
                }
                if (model.selection == next && block.end - block.start < duration - EPSILON)
                    show(block)
            }
        }
    }

    private fun pick(next: TimelineSelection) {
        haptics.tick()
        model.select(if (model.selection == next) TimelineSelection.Nothing else next)
    }

    private fun show(block: TimelineBlock) {
        if (model.outputTime in block.start..block.end) return
        model.seek(block.start + min((block.end - block.start) / 2, INTO_BLOCK))
    }

    /** The moment a second tap at [x] would cut at. The hand is easier to hit than to miss. */
    fun cutAt(x: Float): Double =
        if (abs(x - centre) < SPLIT_REACH * density) model.outputTime else timeAt(x)

    fun split(at: Double) {
        if (model.splitAt(at)) haptics.confirm() else haptics.reject()
    }

    /**
     * Moves the film by hand. [from] is the time that was under the hand when the finger took it.
     */
    fun pan(from: Double, moved: Float) {
        moveTo(stretched(from - moved / scale))
    }

    private fun moveTo(next: Double) {
        val before = time
        time = next
        val all = spans
        for (index in 1 until all.size) {
            val cut = all[index].start
            if ((before < cut) != (next < cut)) {
                haptics.tick()
                break
            }
        }
        model.scrub(next)
    }

    private fun stretched(wanted: Double): Double {
        val end = duration
        val past = if (wanted < 0) wanted else if (wanted > end) wanted - end else return wanted
        val pixels = abs(past) * scale
        val room = STRETCH * density
        val given = pixels * room / (pixels + room) / scale * past.sign
        return if (wanted < 0) given else end + given
    }

    /** [velocity] is the finger's, in pixels a second. */
    fun fling(velocity: Float) {
        motion = scope.launch {
            try {
                var left = -velocity
                if (time in 0.0..duration) {
                    var before = 0f
                    AnimationState(0f, -velocity).animateDecay(decay) {
                        val next = time + (value - before) / scale
                        before = value
                        left = this.velocity
                        moveTo(next)
                        if (next < 0 || next > duration) cancelAnimation()
                    }
                }
                val home = time.coerceIn(0.0, duration)
                if (home != time) {
                    animate(
                        ((time - home) * scale).toFloat(),
                        0f,
                        left.coerceIn(-MOST_BOUNCE * density, MOST_BOUNCE * density),
                        CapMotion.gentle(0.5f),
                    ) { value, _ ->
                        time = home + value / scale
                        model.scrub(time)
                    }
                    time = home
                }
            } finally {
                model.endScrub()
            }
            restedAt = time
        }
    }

    /** Zooms so that the moment [anchor] stays at [x]. */
    fun pinch(to: Double, anchor: Double, x: Float) {
        val next = limits.clamp(to)
        if (next == scale && to != next && !atLimit) {
            atLimit = true
            haptics.detent()
        }
        if (next == to) atLimit = false
        scale = next
        time = (anchor - (x - centre) / next).coerceIn(0.0, duration)
    }

    private var atLimit = false

    /** Follows playback, and glides to wherever else the model goes. */
    suspend fun follow() {
        snapshotFlow {
            when {
                model.isPlaying && !touched -> PLAYING
                touched || grip != null || model.isScrubbing || model.isTrimming -> HELD
                else -> model.outputTime
            }
        }
            .collectLatest { target ->
                when (target) {
                    HELD -> Unit
                    PLAYING -> play()
                    else -> glide(target)
                }
            }
    }

    private suspend fun play() {
        val running = PlaybackClock(time)
        var last = withInfiniteAnimationFrameNanos { it }
        while (true) {
            withInfiniteAnimationFrameNanos { now ->
                time = running.advance((now - last) / 1e9, model.outputTime, duration)
                last = now
            }
        }
    }

    private suspend fun glide(to: Double) {
        if (abs(to - time) * scale > 0.5) {
            val from = time
            animate(0f, 1f, animationSpec = CapMotion.smooth(0.0005f)) { value, _ ->
                time = from + (to - from) * value
            }
        }
        time = to
        restedAt = to
    }

    fun hold(hit: Hit.Handle, x: Float) = take(TrimGrip(hit.clip, hit.edge, x), x)

    fun hold(hit: Hit.Block, x: Float): Boolean {
        val lane = shownLanes[hit.lane]
        val editing = lane.editing ?: return false
        if (hit.part !in lane.blocks[hit.index].parts) return false
        val picked = lane.selection(hit.index)
        if (model.selection != picked) model.select(picked)
        haptics.detent()
        take(BlockGrip(lane, editing, hit.index, hit.part, x), x)
        return true
    }

    fun lift(clip: Int, x: Float): Boolean {
        if (spans.size < 2) return false
        if (model.isPlaying) model.pause()
        model.hold(clip)
        haptics.detent()
        take(LiftGrip(clip, x), x)
        return true
    }

    private fun take(next: Grip, x: Float) {
        halt()
        finger = x
        grip = next
        next.move(x)
        motion = scope.launch {
            var last = withFrameNanos { it }
            while (true) {
                withFrameNanos { now ->
                    val seconds = min((now - last) / 1e9, LONGEST_FRAME)
                    last = now
                    next.frame(seconds, push(finger) * seconds)
                }
            }
        }
    }

    fun drag(x: Float) {
        finger = x
        grip?.move(x)
    }

    fun letGo() {
        val held = grip ?: return
        halt()
        held.end()
        grip = null
    }

    /** How fast a finger near an edge pulls the film along, in pixels a second. */
    private fun push(x: Float): Double {
        val zone = EDGE_ZONE * density
        val into =
            when {
                x < zone -> x / zone - 1
                x > width - zone -> 1 - (width - x) / zone
                else -> return 0.0
            }
        val depth = into.coerceIn(-1f, 1f)
        return depth * abs(depth).toDouble() * EDGE_SPEED * density
    }

    /** Something under a finger. [label] and [labelAt] are the time bubble above it. */
    abstract inner class Grip {
        var label by mutableStateOf<String?>(null)
            protected set

        private var labelled = -1L

        abstract val labelAt: Float

        abstract fun move(x: Float)

        abstract fun frame(seconds: Double, pushed: Double)

        abstract fun end()

        protected fun say(seconds: Double, how: (Double) -> String) {
            val tenths = Math.round(seconds * 10)
            if (tenths == labelled) return
            labelled = tenths
            label = how(tenths / 10.0)
        }
    }

    private inner class TrimGrip(val clip: Int, val edge: TrimEdge, x: Float) : Grip() {
        private val before = model.timeline
        private var origin = time
        private val drag = TrimDrag(before, clip, edge, timeAt(x))
        private val limitLow = if (edge == TrimEdge.START) before.earliestStart(clip) else 0.0
        private val limitHigh =
            if (edge == TrimEdge.START) before.sourceDuration else before.latestEnd(clip)
        private val snap =
            TimelineSnap(
                TimelineTargets.trim(
                    before,
                    clip,
                    edge,
                    model.outputTime,
                    model.project.zoomSegments,
                    sound?.pauses.orEmpty(),
                ),
                before.clips[clip].let { if (edge == TrimEdge.START) it.start else it.end },
            )

        init {
            model.beginTrim()
        }

        override val labelAt: Float
            get() {
                val span = spans.getOrNull(clip) ?: return 0f
                return position(if (edge == TrimEdge.START) span.start else span.end)
            }

        private fun source(x: Float) = drag.source(origin + (x - centre) / scale)

        override fun move(x: Float) {
            val rate = before.clips[clip].speed
            val at = snap.snap(source(x), SNAP * density / scale * rate)
            if (snap.landed) haptics.detent()
            model.trim(clip, edge, at)
            time = origin + drag.shift(model.displayedTimeline)
            say(spans[clip].duration, length)
        }

        override fun frame(seconds: Double, pushed: Double) {
            if (pushed == 0.0) return
            val at = source(finger)
            if (pushed < 0 && at <= limitLow || pushed > 0 && at >= limitHigh) return
            origin += pushed / scale
            move(finger)
        }

        override fun end() = model.endTrim(clip, edge)
    }

    private inner class BlockGrip(
        lane: TimelineLane,
        private val editing: LaneEditing,
        private val index: Int,
        private val part: BlockDrag.Part,
        x: Float,
    ) : Grip() {
        private val earliest = editing.earliest(index)
        private val latest = editing.latest(index)
        private var now: EditRange = lane.ranges[index]
        private val drag = BlockDrag(part, now, earliest, latest, editing.minimum, timeAt(x))
        private val snap =
            TimelineSnap(
                TimelineTargets.block(
                    model.timeline,
                    lane.ranges,
                    index,
                    model.outputTime,
                    sound?.pauses.orEmpty(),
                ),
                if (part == BlockDrag.Part.END) now.end else now.start,
            )

        override val labelAt: Float
            get() = position(if (part == BlockDrag.Part.END) now.end else now.start)

        override fun move(x: Float) {
            val next =
                drag.moved(timeAt(x)) {
                    val at = snap.snap(it, SNAP * density / scale)
                    if (snap.landed) haptics.detent()
                    at
                }
            if (next != now) {
                now = next
                editing.drag(index, next.start, next.end)
                model.peek(if (part == BlockDrag.Part.END) next.end else next.start)
            }
            if (part == BlockDrag.Part.BODY) say(now.start, CapFormat::precise)
            else say(now.end - now.start, length)
        }

        override fun frame(seconds: Double, pushed: Double) {
            if (pushed == 0.0) return
            time = (time + pushed / scale).coerceIn(0.0, duration)
            move(finger)
        }

        override fun end() {
            editing.finish()
            model.endPeek()
        }
    }

    private inner class LiftGrip(private val clip: Int, x: Float) : Grip() {
        private val pitch = tileWidth + TILE_GAP * density
        private val shuffle = ClipShuffle(spans.size, clip, pitch.toDouble())
        private var home = x - clip * pitch - tileWidth / 2

        init {
            tiles = FloatArray(spans.size) { home + it * pitch }
            lifted = clip
        }

        override val labelAt = 0f

        override fun move(x: Float) {
            if (shuffle.drag((x - tileWidth / 2 - clip * pitch - home).toDouble())) haptics.detent()
            tiles[clip] = x - tileWidth / 2
        }

        override fun frame(seconds: Double, pushed: Double) {
            val ease = (1 - Math.exp(-seconds * TILE_EASE)).toFloat()
            lift = min(1f, lift + (1.02f - lift) * ease)
            if (pushed != 0.0) {
                val first = MARGIN_TILES * density
                val last = width - spans.size * pitch - first
                home = (home - pushed.toFloat()).coerceIn(min(home, last), max(home, first))
                move(finger)
            }
            val order = shuffle.slots
            for (slot in order.indices) {
                val index = order[slot]
                if (index != clip) tiles[index] += (home + slot * pitch - tiles[index]) * ease
            }
            shifted++
        }

        override fun end() {
            val slot = shuffle.slot
            val order = shuffle.slots.toList()
            if (slot != clip) {
                model.moveClip(clip, slot)
                tiles = FloatArray(order.size) { tiles[order[it]] }
                lifted = slot
                time = model.outputTime
                haptics.confirm()
            }
            motion = scope.launch {
                animate(lift, 0f, animationSpec = CapMotion.smooth()) { value, _ ->
                    lift = value
                }
                lifted = -1
            }
        }
    }

    /** Goes up as the tiles move, so that drawing them follows. */
    var shifted by mutableIntStateOf(0)
        private set

    /** What the film should be fetching pictures for. */
    fun look(): FilmFrames.View? {
        if (width == 0 || scale <= 0) return null
        val screen = width / scale
        val middle = Math.round(time / screen * 4) * screen / 4
        val from = middle - screen * 0.625
        val to = middle + screen * 0.625
        val visible = ArrayList<EditRange>()
        for (span in spans) {
            if (span.end < from || span.start > to) continue
            visible +=
                EditRange(
                    span.sourceAt(max(from, span.start)),
                    span.sourceAt(min(to, span.end)),
                )
        }
        return FilmFrames.View(
            visible,
            step(visible.firstOrNull()?.let { rateAt(time) } ?: 1.0),
            spans.map { it.source },
            model.isPlaying || touched || model.isScrubbing,
        )
    }

    private fun rateAt(output: Double): Double =
        spans.firstOrNull { output >= it.start && output < it.end }?.rate ?: 1.0

    companion object {
        const val RULER = 28f
        const val LANE_GAP = 6f
        const val MARGIN = 10f
        const val SMALLEST_FILM = 40f
        const val LARGEST_FILM = 92f
        const val REFERENCE_FILM = 64f
        const val HANDLE = 14f
        const val BLOCK_HANDLE = 10f
        const val REACH_IN = 20f
        const val REACH_OUT = 28f
        const val BLOCK_REACH_IN = 14f
        private const val TILE = 72f
        private const val TILE_GAP = 8f
        private const val MARGIN_TILES = 20f
        private const val TILE_EASE = 18.0
        private const val SPLIT_REACH = 16f
        private const val SNAP = 9f
        private const val STRETCH = 72f
        private const val MOST_BOUNCE = 1600f
        private const val EDGE_ZONE = 52f
        private const val EDGE_SPEED = 900.0
        private const val LONGEST_FRAME = 0.05
        private const val INTO_BLOCK = 0.6
        private const val EPSILON = 0.01
        private const val PLAYING = -1.0
        private const val HELD = -2.0
    }
}
