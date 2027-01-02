package so.cap.mobile.features.studio

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Path
import android.graphics.Rect
import android.graphics.RectF
import android.graphics.Typeface
import android.os.SystemClock
import android.text.TextPaint
import androidx.collection.MutableIntObjectMap
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.graphics.toArgb
import androidx.core.graphics.ColorUtils
import androidx.core.graphics.createBitmap
import androidx.core.graphics.withClip
import androidx.core.graphics.withRotation
import kotlin.math.abs
import kotlin.math.floor
import kotlin.math.max
import kotlin.math.min
import kotlin.math.round
import kotlin.math.roundToInt
import kotlin.math.sqrt
import so.cap.kit.AudioPeaks
import so.cap.kit.BlockDrag
import so.cap.kit.CapFormat
import so.cap.kit.ClipSpan
import so.cap.kit.EditRange
import so.cap.kit.FilmstripPlan
import so.cap.kit.TimelineRuler
import so.cap.mobile.designsystem.CapColors

/**
 * Draws the whole timeline on one canvas. Every paint, path and rectangle is made once: this runs
 * for each frame of a scroll, a pinch and playback.
 */
internal class TimelinePainter(
    private val view: TimelineView,
    private val film: FilmFrames?,
    private val sound: FilmSound?,
    colors: CapColors,
    labelFace: Typeface,
    strongFace: Typeface,
    scaled: Float,
) {
    private val d = view.density
    private val ground = colors.viewer.toArgb()
    private val quiet = colors.selectedTray.toArgb()
    private val empty = colors.tray.toArgb()
    private val light = colors.link.toArgb()
    private val dim = colors.onCanvasSecondary.toArgb()
    private val blue = colors.action.toArgb()
    private val red = colors.playhead.toArgb()

    private val fill = Paint(Paint.ANTI_ALIAS_FLAG)
    private val line = Paint(Paint.ANTI_ALIAS_FLAG).apply { style = Paint.Style.STROKE }
    private val bars = Paint().apply { color = light }
    private val picture = Paint(Paint.FILTER_BITMAP_FLAG)
    private val small =
        TextPaint(Paint.ANTI_ALIAS_FLAG).apply {
            typeface = labelFace
            textSize = 11f * scaled
            fontFeatureSettings = "tnum"
        }
    private val strong =
        TextPaint(Paint.ANTI_ALIAS_FLAG).apply {
            typeface = strongFace
            textSize = 13f * scaled
            fontFeatureSettings = "tnum"
        }
    private val smallDrop = -(small.ascent() + small.descent()) / 2
    private val strongDrop = -(strong.ascent() + strong.descent()) / 2

    private val path = Path()
    private val from = Rect()
    private val to = RectF()
    private val inner = RectF()
    private val outerRadii = FloatArray(8)
    private val innerRadii = FloatArray(8)
    private val waves = FloatArray(MOST_BARS * 4)
    private val times = MutableIntObjectMap<String>()
    private var ruler = TimelineRuler(1.0, 1.0)
    private var ruled = 0.0
    private var wasRuler = ruler
    private var wasRuled = 0.0
    private var clockAt = -1L
    private var clock = ""
    private var bubble = ""
    private var bubbleX = 0f
    private var bubbleHalf = 0f
    private var handHalf = 0f
    private var lanesEnd = 0f

    /** How far the picked clip has grown its handles, and the one before it has lost them. */
    var emphasis = { 1f }

    private var picked by mutableIntStateOf(-1)
    private var pickedClip: EditRange? = null
    private var leftClip: EditRange? = null

    /** Whether the handles were already there, round the clip this one was just cut from. */
    private var kept = false

    /** Moves the handles to [clip], or takes them away. False when it is the clip that had them. */
    fun pick(clip: Int): Boolean {
        val source = view.spans.getOrNull(clip)?.source
        val before = pickedClip
        kept =
            source != null &&
                before != null &&
                source.start > before.start &&
                source.end == before.end
        val same = source != null && source == before || kept
        if (!same) leftClip = pickedClip
        pickedClip = source
        picked = clip
        return !same
    }

    /** How much of the handles a clip has. */
    private fun held(span: ClipSpan): Float =
        if (span.index == picked) emphasis()
        else if (span.source == leftClip) 1 - emphasis() else 0f

    /** How far the waveform has risen, once there is one. */
    var soundRise = { 1f }

    /** Read while drawing, so that a picture that has just arrived fades in. */
    var arriving = { 1f }

    fun draw(canvas: Canvas) {
        if (view.width == 0 || view.scale <= 0) return
        film?.revision
        arriving()
        view.shifted
        val spans = view.spans
        val lift = view.lift
        if (view.model.activeClip == picked)
            view.spans.getOrNull(picked)?.let { pickedClip = it.source }
        val top = view.ruler
        val bottom = top + view.filmHeight
        placeHeads()
        if (lift < 1f) {
            drawRuler(canvas, 1 - lift)
            drawLanes(canvas, 1 - lift * 0.9f)
        }
        for (span in spans) {
            if (span.index != view.lifted && held(span) == 0f) drawClip(canvas, span, top, bottom)
        }
        for (span in spans) {
            if (span.index != view.lifted && held(span) > 0f) drawClip(canvas, span, top, bottom)
        }
        if (view.lifted in spans.indices) drawClip(canvas, spans[view.lifted], top, bottom)
        drawHand(canvas, 1 - lift)
        drawBubble(canvas)
    }

    /** Finds out where the hand's head and the bubble are, for the ruler to keep clear of them. */
    private fun placeHeads() {
        val grown = view.clock.value
        val tenths = floor(max(0.0, view.model.outputTime) * 10 + 1e-6).toLong()
        if (grown > 0 && tenths != clockAt) {
            clockAt = tenths
            clock = CapFormat.precise(tenths / 10.0)
        }
        handHalf = headHalf(grown, clock)
        val held = view.bubble.value
        val grip = view.grip
        val label = grip?.label
        if (label != null) {
            bubble = label
            val most = headHalf(1f, bubble)
            bubbleX = grip.labelAt.coerceIn(most, max(most, view.width - most))
        }
        bubbleHalf = if (held > 0) headHalf(held, bubble) else 0f
    }

    private fun drawRuler(canvas: Canvas, shown: Float) {
        if (view.scale != ruled) {
            ruled = view.scale
            ruler = view.rulerAt(ruled)
        }
        val new = view.regrained
        if (new == 1f) {
            drawMarks(canvas, ruler, null, shown)
            return
        }
        if (view.regrainedFrom != wasRuled) {
            wasRuled = view.regrainedFrom
            wasRuler = view.rulerAt(wasRuled)
        }
        drawMarks(canvas, ruler, wasRuler, shown, new)
        if (wasRuler.step != ruler.step) drawMarks(canvas, wasRuler, ruler, shown, 1 - new, true)
    }

    /**
     * The times and dots of [ruler], as strong as [part] says. The times that are also on [other]
     * stay as they are, and are left out here when [going].
     */
    private fun drawMarks(
        canvas: Canvas,
        ruler: TimelineRuler,
        other: TimelineRuler?,
        shown: Float,
        part: Float = 1f,
        going: Boolean = false,
    ) {
        val end = view.spans.lastOrNull()?.end ?: return
        val step = ruler.step
        val middle = RULER_MIDDLE * d
        val dots = if (other?.step == step) 1f else part
        var index = ruler.first(view.timeAt(0f))
        while (true) {
            val at = index * step
            if (at > end + 1e-6) break
            val x = view.position(at)
            if (x > view.width + TimelineView.LABEL_SPACING * d) break
            val shared = other != null && abs(at / other.step - round(at / other.step)) < 1e-6
            if (!(shared && going)) {
                val label = timeLabel(at, step)
                val half = small.measureText(label) / 2
                val strength = if (shared) 1f else part
                small.color = dim
                small.alpha = (255 * shown * strength * clear(x, half)).toInt()
                canvas.drawText(label, x - half, middle + smallDrop, small)
            }
            fill.color = dim
            for (mark in 1 until ruler.marks) {
                val between = at + step * mark / ruler.marks
                if (between > end) break
                val spot = view.position(between)
                fill.alpha = (110 * shown * dots * clear(spot, d)).toInt()
                canvas.drawCircle(spot, middle, d, fill)
            }
            index++
        }
    }

    /**
     * Nothing on the ruler is cut by a head: it is gone before the hand or the bubble gets there.
     */
    private fun clear(x: Float, half: Float): Float {
        val hand = clear(x, half, view.centre.toFloat(), handHalf)
        return if (bubbleHalf == 0f) hand else min(hand, clear(x, half, bubbleX, bubbleHalf))
    }

    private fun clear(x: Float, half: Float, head: Float, headHalf: Float): Float =
        ((abs(x - head) - half - headHalf) / d - HEAD_GAP).coerceIn(0f, HEAD_ROOM) / HEAD_ROOM

    private fun timeLabel(at: Double, step: Double): String {
        val tenths = (at * 10).roundToInt()
        val key = if (step < 1) -tenths - 1 else tenths
        return times.getOrPut(key) {
            if (step < 1) CapFormat.precise(tenths / 10.0) else CapFormat.timestamp(at + 1e-6)
        }
    }

    private fun drawClip(canvas: Canvas, span: ClipSpan, top: Float, bottom: Float) {
        val lift = view.lift
        val gap = GAP * d / 2
        val start = view.position(span.start)
        val opensLeft = view.opened(span.index)
        val opensRight = view.opened(span.index + 1)
        var left = start + if (span.index > 0) gap * opensLeft else 0f
        var right =
            view.position(span.end) -
                if (span.index < view.spans.lastIndex) gap * opensRight else 0f
        var pixels = view.scale / span.rate
        var origin = start
        var high = top
        var low = bottom
        if (lift > 0) {
            val tile = view.tileLeft(span.index)
            left += (tile - left) * lift
            right += (tile + view.tileWidth - right) * lift
            origin = left
            pixels = max(pixels, (view.tileWidth / span.source.duration) * lift)
            if (span.index == view.lifted) {
                val grown = LIFTED * lift
                left -= grown * d
                right += grown * d
                high -= grown * d
                low += grown * d
            }
        }
        if (right < -HANDLE_ROOM * d || left > view.width + HANDLE_ROOM * d || right <= left) return
        val held = held(span)
        val picks = held * (1 - lift)
        val radius = min((RADIUS - (RADIUS - PICKED_RADIUS) * picks) * d, (right - left) / 2)
        to.set(left, high, right, low)
        path.rewind()
        for (corner in outerRadii.indices) outerRadii[corner] =
            radius * if (corner in 2..5) opensRight else opensLeft
        path.addRoundRect(to, outerRadii, Path.Direction.CW)
        canvas.withClip(path) {
            fill.color = quiet
            canvas.drawRect(to, fill)
            val peaks = sound?.peaks
            val rise = if (peaks == null) 0f else soundRise()
            val split = low - (low - high) * WAVE * rise
            val new = view.regrained
            val was = view.regrainedFrom / span.rate
            val step = FilmstripPlan.step(view.tile / pixels)
            val wasStep = if (new < 1f) FilmstripPlan.step(view.tile / was) else step
            if (wasStep != step)
                drawPictures(canvas, span, left, right, high, split, origin, pixels, wasStep, 1f)
            val fresh = if (wasStep != step) new else 1f
            drawPictures(canvas, span, left, right, high, split, origin, pixels, step, fresh)
            if (peaks != null && rise > 0) {
                fill.color = empty
                drawRect(left, split, right, low, fill)
                val bar = view.barSeconds(pixels)
                val wasBar = if (new < 1f) view.barSeconds(was) else bar
                if (wasBar != bar)
                    drawWave(
                        canvas,
                        span,
                        peaks,
                        left,
                        right,
                        split,
                        low,
                        origin,
                        pixels,
                        wasBar,
                        1 - new,
                    )
                val part = if (wasBar != bar) new else 1f
                drawWave(canvas, span, peaks, left, right, split, low, origin, pixels, bar, part)
            }
            val others =
                (if (picked >= 0) emphasis() else 0f) + if (leftClip != null) 1 - emphasis() else 0f
            if (others > held) {
                val freed = if (kept && span.index == picked - 1) opensRight else 1f
                fill.color = ground
                fill.alpha = (FADED * (others - held) * (1 - lift) * freed).toInt()
                canvas.drawRect(left, high, right, low, fill)
            }
            if (span.rate != 1.0) drawSpeed(canvas, span, left, right, high)
        }
        if (picks > 0) {
            val whole = if (kept && span.index == picked) view.spans.getOrNull(picked - 1) else null
            val from = if (whole == null) left else view.position(whole.start)
            drawFrame(canvas, from + (left - from) * opensLeft, right, high, low, picks)
        }
        if (span.index == view.lifted && lift > 0) {
            line.color = WHITE
            line.alpha = (255 * lift).toInt()
            line.strokeWidth = 2 * d
            to.set(left, high, right, low)
            canvas.drawRoundRect(to, radius, radius, line)
        }
    }

    private fun drawPictures(
        canvas: Canvas,
        span: ClipSpan,
        left: Float,
        right: Float,
        top: Float,
        bottom: Float,
        origin: Float,
        pixels: Double,
        step: Int,
        shown: Float,
    ) {
        val film = film ?: return
        val pitch = FilmstripPlan.time(step) * pixels
        val firstTime = span.source.start + (max(0f, left) - origin) / pixels
        val end = min(right, view.width.toFloat())
        var slot = floor(max(0.0, firstTime) / FilmstripPlan.time(step)).toInt() * step
        val now = SystemClock.uptimeMillis()
        while (true) {
            val x = (origin + (FilmstripPlan.time(slot) - span.source.start) * pixels).toFloat()
            if (x >= end) break
            val exact = film.exact(slot)
            val age = if (exact == null) 0f else (now - exact.arrived) / FADE_MILLIS
            if (age < 1f)
                film.coarser(slot, step)?.let {
                    drawPicture(canvas, it.image.asAndroidBitmap(), x, pitch, top, bottom, shown)
                }
            if (exact != null)
                drawPicture(
                    canvas,
                    exact.image.asAndroidBitmap(),
                    x,
                    pitch,
                    top,
                    bottom,
                    shown * min(1f, age),
                )
            slot += step
        }
    }

    private fun drawPicture(
        canvas: Canvas,
        image: Bitmap,
        x: Float,
        pitch: Double,
        top: Float,
        bottom: Float,
        shown: Float,
    ) {
        val wide = pitch / (bottom - top)
        val has = image.width.toDouble() / image.height
        if (has > wide) {
            val cut = ((image.width - image.height * wide) / 2).toInt()
            from.set(cut, 0, image.width - cut, image.height)
        } else {
            val cut = ((image.height - image.width / wide) / 2).toInt()
            from.set(0, cut, image.width, image.height - cut)
        }
        to.set(x, top, (x + pitch).toFloat() + 0.5f, bottom)
        picture.alpha = (255 * shown).toInt()
        canvas.drawBitmap(image, from, to, picture)
    }

    private fun drawWave(
        canvas: Canvas,
        span: ClipSpan,
        peaks: AudioPeaks,
        left: Float,
        right: Float,
        top: Float,
        bottom: Float,
        origin: Float,
        pixels: Double,
        seconds: Double,
        shown: Float,
    ) {
        val moment = 1.0 / AudioPeaks.RATE
        val pitch = seconds * pixels
        val room = bottom - top - 5 * d
        val base = bottom - 2 * d
        val end = min(right, view.width.toFloat())
        var index = floor((span.source.start + (max(0f, left) - origin) / pixels) / seconds).toInt()
        var used = 0
        while (used < MOST_BARS) {
            val at = index * seconds
            val x = (origin + (at - span.source.start + seconds / 2) * pixels).toFloat()
            if (x - pitch > end) break
            val level =
                if (seconds >= moment) peaks.peak(at, at + seconds)
                else peaks.level(at + seconds / 2)
            waves[used * 4] = x
            waves[used * 4 + 1] = base
            waves[used * 4 + 2] = x
            waves[used * 4 + 3] = base - max(d, room * level)
            used++
            index++
        }
        bars.strokeWidth = (pitch * 0.58).toFloat()
        bars.alpha = (190 * shown).toInt()
        canvas.drawLines(waves, 0, used * 4, bars)
    }

    private fun drawSpeed(canvas: Canvas, span: ClipSpan, left: Float, right: Float, top: Float) {
        val label = times(span.rate)
        val width = small.measureText(label) + 10 * d
        val x = max(left, 0f) + 5 * d
        if (x + width > right) return
        to.set(x, top + 5 * d, x + width, top + 21 * d)
        fill.color = ground
        fill.alpha = 205
        canvas.drawRoundRect(to, 5 * d, 5 * d, fill)
        small.color = WHITE
        canvas.drawText(label, x + 5 * d, to.centerY() + smallDrop, small)
    }

    /** The frame of a picked clip, with a handle outside either end. */
    private fun drawFrame(
        canvas: Canvas,
        left: Float,
        right: Float,
        top: Float,
        bottom: Float,
        shown: Float,
    ) {
        val handle = TimelineView.HANDLE * d * shown
        val edge = 2.5f * d
        to.set(left - handle, top - edge, right + handle, bottom + edge)
        inner.set(left, top, right, bottom)
        outerRadii.fill(8 * d)
        innerRadii.fill(min(PICKED_RADIUS * d, (right - left) / 2))
        fill.color = WHITE
        fill.alpha = (255 * shown).toInt()
        canvas.drawDoubleRoundRect(to, outerRadii, inner, innerRadii, fill)
        line.color = ground
        line.alpha = (255 * shown).toInt()
        line.strokeWidth = d
        inner.inset(d / 2, d / 2)
        canvas.drawRoundRect(inner, innerRadii[0], innerRadii[0], line)
        val middle = (top + bottom) / 2
        fill.color = ground
        fill.alpha = (255 * shown).toInt()
        grip(canvas, left - handle / 2, middle, 8 * d)
        grip(canvas, right + handle / 2, middle, 8 * d)
    }

    private fun grip(canvas: Canvas, x: Float, y: Float, half: Float) {
        to.set(x - 1.25f * d, y - half, x + 1.25f * d, y + half)
        canvas.drawRoundRect(to, 1.25f * d, 1.25f * d, fill)
    }

    private fun drawLanes(canvas: Canvas, shown: Float) {
        val rows = view.drawnRows
        val zero = view.position(0.0)
        var next = view.ruler + view.filmHeight + TimelineView.LANE_GAP * d
        for (row in rows) {
            val lane = row.lane
            val slim = row.slim
            val there = view.presence(row)
            val top = next
            val bottom = top + row.height * there
            next = bottom + with(view) { row.gap } * there
            val shown = shown * there
            if (!slim) drawName(canvas, lane, zero, (top + bottom) / 2, shown)
            val blocks = lane.blocks
            val selection = view.model.selection
            for (at in blocks.indices) {
                if (lane.selection(at) != selection || blocks[at].onTap != null)
                    drawBlock(canvas, blocks[at], top, bottom, shown, false, slim)
            }
            if (selection == TimelineSelection.Nothing) continue
            for (at in blocks.indices) {
                if (lane.selection(at) == selection && blocks[at].onTap == null)
                    drawBlock(canvas, blocks[at], top, bottom, shown, true, slim)
            }
        }
        lanesEnd = next
    }

    /**
     * What a lane is called, in front of the video and then at the edge of the screen, for as long
     * as nothing on the lane needs the room.
     */
    private fun drawName(canvas: Canvas, lane: TimelineLane, zero: Float, y: Float, shown: Float) {
        val half = small.measureText(lane.name) / 2
        val left = max(zero - 2 * half - NAME_GAP * d, NAME_SIDE * d)
        val right = left + 2 * half
        var room = NAME_GAP * d
        for (block in lane.blocks) {
            if (block.label == lane.name) {
                val from = max(0f, view.position(block.start))
                val to = min(view.width.toFloat(), view.position(block.end))
                if (to - from > 2 * half + 15 * d) return
            }
            val apart = max(view.position(block.start) - right, left - view.position(block.end))
            room = min(room, apart)
        }
        val clear =
            min(
                clear(left + half, half, view.centre.toFloat(), 0f),
                ((room / d - HEAD_GAP) / (NAME_GAP - HEAD_GAP)).coerceIn(0f, 1f),
            )
        if (clear == 0f) return
        small.color = dim
        small.alpha = (255 * shown * clear).toInt()
        canvas.drawText(lane.name, left, y + smallDrop, small)
    }

    /** The block, faint where work on it is still going on. */
    private fun drawReady(
        canvas: Canvas,
        block: TimelineBlock,
        top: Float,
        bottom: Float,
        radius: Float,
        strength: Float,
    ) {
        val ready = block.ready()
        fill.alpha = (if (ready == null) strength else strength * WAITING).toInt()
        canvas.drawRoundRect(to, radius, radius, fill)
        if (ready == null) return
        fill.alpha = strength.toInt()
        for (part in ready) {
            canvas.withClip(view.position(part.start), top, view.position(part.end), bottom) {
                canvas.drawRoundRect(to, radius, radius, fill)
            }
        }
    }

    private fun drawBlock(
        canvas: Canvas,
        block: TimelineBlock,
        top: Float,
        bottom: Float,
        shown: Float,
        held: Boolean,
        slim: Boolean,
    ) {
        val left = view.position(block.start) + d
        val right = max(left + 4 * d, view.position(block.end) - d)
        if (right < -HANDLE_ROOM * d || left > view.width + HANDLE_ROOM * d) return
        val radius = min(if (slim) (bottom - top) / 2 else 6 * d, (right - left) / 2)
        to.set(left, top, right, bottom)
        if (slim) {
            fill.color = if (held) WHITE else light
            val strength =
                if (block.look == TimelineBlock.Look.OUTLINE) 60
                else if (held || block.look != TimelineBlock.Look.QUIET) 230 else 110
            drawReady(canvas, block, top, bottom, radius, strength * shown)
            return
        }
        val outlined = block.look == TimelineBlock.Look.OUTLINE && !held
        if (outlined) {
            line.color = light
            line.alpha = (150 * shown).toInt()
            line.strokeWidth = 1.25f * d
            to.inset(0.625f * d, 0.625f * d)
            canvas.drawRoundRect(to, radius, radius, line)
        } else {
            fill.color = if (held) blue else quiet
            val strength = if (held || block.look != TimelineBlock.Look.QUIET) 255 else QUIET
            drawReady(canvas, block, top, bottom, radius, strength * shown)
        }
        for (doubt in block.doubts) {
            fill.color = ground
            fill.alpha = (DOUBT * shown).toInt()
            canvas.drawRect(
                max(left, view.position(doubt.start)),
                to.top,
                min(right, max(view.position(doubt.end), view.position(doubt.start) + 3 * d)),
                to.bottom,
                fill,
            )
        }
        val x = max(left, 0f) + 8 * d
        val width = right - 6 * d - x
        val label =
            block.label?.let { words ->
                if (block.short != null && small.measureText(words) > width) block.short else words
            }
        if (label != null) {
            val fits = small.measureText(label) <= width
            if (fits || block.look == TimelineBlock.Look.QUIET && width >= LEAST_WORDS * d) {
                small.color = if (held) WHITE else light
                small.alpha = (255 * shown).toInt()
                canvas.withClip(x, top, right - 6 * d, bottom) {
                    drawText(label, x, (top + bottom) / 2 + smallDrop, small)
                    if (!fits) drawFade(canvas, right - 6 * d, top, bottom, held, shown)
                }
            }
        }
        if (held && block.look != TimelineBlock.Look.QUIET) {
            val handle = TimelineView.BLOCK_HANDLE * d
            val starts = BlockDrag.Part.START in block.parts
            val ends = BlockDrag.Part.END in block.parts
            val plain = 1.5f * d
            fill.color = WHITE
            fill.alpha = (255 * shown).toInt()
            to.set(
                left - if (starts) handle else plain,
                top,
                right + if (ends) handle else plain,
                bottom,
            )
            inner.set(left, top + 1.5f * d, right, bottom - 1.5f * d)
            outerRadii.fill(6 * d)
            innerRadii.fill(2 * d)
            canvas.drawDoubleRoundRect(to, outerRadii, inner, innerRadii, fill)
            fill.color = ground
            if (starts) grip(canvas, left - handle / 2, (top + bottom) / 2, 5 * d)
            if (ends) grip(canvas, right + handle / 2, (top + bottom) / 2, 5 * d)
        }
    }

    /** Words that are cut go away over the last of their block, in strips of its own colour. */
    private fun drawFade(
        canvas: Canvas,
        right: Float,
        top: Float,
        bottom: Float,
        held: Boolean,
        shown: Float,
    ) {
        fill.color = if (held) blue else ColorUtils.blendARGB(ground, quiet, QUIET / 255f)
        val wide = FADE_WIDE * d / FADE_STRIPS
        for (strip in 0 until FADE_STRIPS) {
            fill.alpha = (255 * shown * (strip + 1) / FADE_STRIPS).toInt()
            val left = right - wide * (FADE_STRIPS - strip)
            canvas.drawRect(left, top, left + wide, bottom, fill)
        }
    }

    private fun drawHand(canvas: Canvas, shown: Float) {
        if (shown <= 0) return
        val grown = view.clock.value
        val x = view.centre.toFloat()
        val bottom = lanesEnd - if (view.drawnRows.isEmpty()) 0f else d
        val aside = 1 - 0.6f * view.bubble.value
        fill.color = red
        fill.alpha = (255 * shown * aside).toInt()
        to.set(x - d, view.ruler - 4 * d, x + d, bottom)
        canvas.drawRoundRect(to, d, d, fill)
        head(canvas, x, grown, handHalf, ColorUtils.blendARGB(ground, red, shown * aside))
        if (grown > 0.4f) {
            strong.color = WHITE
            strong.alpha = (255 * (grown - 0.4f) / 0.6f * aside).toInt()
            canvas.drawText(
                clock,
                x - strong.measureText(clock) / 2,
                (HAND_TOP + 10) * d + strongDrop,
                strong,
            )
        }
    }

    private fun drawBubble(canvas: Canvas) {
        val grown = view.bubble.value
        if (grown <= 0) return
        val shown = min(1f, grown * 3)
        head(canvas, bubbleX, grown, bubbleHalf, ColorUtils.blendARGB(ground, WHITE, shown))
        if (grown <= 0.4f) return
        strong.color = ground
        strong.alpha = (255 * min(1f, (grown - 0.4f) / 0.6f)).toInt()
        canvas.drawText(
            bubble,
            bubbleX - strong.measureText(bubble) / 2,
            (HAND_TOP + 10) * d + strongDrop,
            strong,
        )
    }

    private fun headHalf(grown: Float, label: String): Float {
        val wide = if (grown > 0) strong.measureText(label) + 18 * d else 0f
        return max(7 * d, (14 * d + (wide - 14 * d) * grown) / 2)
    }

    /**
     * The hand's head: a flag that comes to a point, and widens until a time fits in it. It is made
     * of two rounded rectangles, because a path has to be drawn anew by the processor for every
     * frame. They overlap, so [color] is never see-through.
     */
    private fun head(canvas: Canvas, x: Float, grown: Float, half: Float, color: Int) {
        val top = HAND_TOP * d
        val side = top + (11 + 9 * grown) * d
        val point = (6.5f - 1.5f * grown) * d
        val corner = (2.5f + 4.5f * grown) * d
        fill.color = color
        to.set(x - half, top, x + half, side)
        canvas.drawRoundRect(to, corner, corner, fill)
        val across = point / sqrt(2f)
        canvas.withRotation(45f, x, side) {
            to.set(x - across, side - across, x + across, side + across)
            drawRoundRect(to, d, d, fill)
        }
    }

    /** Draws one of everything small, so that the first drag doesn't wait for it to be built. */
    fun rehearse(canvas: Canvas, part: Int) {
        val wide = canvas.width.toFloat()
        val tall = canvas.height.toFloat()
        when (part) {
            0 -> {
                head(canvas, wide / 3, 1f, 24 * d, red)
                head(canvas, wide * 2 / 3, 0f, 7 * d, WHITE)
                fill.color = dim
                fill.alpha = 110
                canvas.drawCircle(wide / 2, tall / 2, d, fill)
                small.color = dim
                small.alpha = 200
                canvas.drawText(DIGITS, 0f, tall / 2, small)
                strong.color = WHITE
                strong.alpha = 200
                canvas.drawText(DIGITS, 0f, tall, strong)
            }
            1 -> {
                val picture = createBitmap(16, 16)
                to.set(0f, 0f, wide * 0.8f, tall * 0.8f)
                path.rewind()
                path.addRoundRect(to, 8 * d, 8 * d, Path.Direction.CW)
                canvas.withClip(path) {
                    fill.color = quiet
                    drawRect(to, fill)
                    drawPicture(canvas, picture, 0f, wide / 2.0, 0f, tall / 2, 1f)
                    drawPicture(canvas, picture, wide / 2, wide / 2.0, 0f, tall / 2, 0.5f)
                    fill.color = ground
                    fill.alpha = 130
                    drawRect(0f, 0f, wide, tall / 2, fill)
                    waves.fill(tall / 2, 0, 8)
                    bars.strokeWidth = 2 * d
                    bars.alpha = 190
                    drawLines(waves, 0, 8, bars)
                }
            }
            2 -> drawFrame(canvas, wide / 4, wide / 2, tall / 4, tall / 2, 0.9f)
            else -> {
                line.color = light
                line.alpha = 150
                line.strokeWidth = 1.25f * d
                to.set(d, d, wide / 2, tall / 2)
                canvas.drawRoundRect(to, 6 * d, 6 * d, line)
                fill.color = quiet
                fill.alpha = 140
                canvas.drawRoundRect(to, 6 * d, 6 * d, fill)
            }
        }
    }

    private companion object {
        const val WHITE = -1
        const val WAITING = 0.35f
        const val DIGITS = "0123456789:."
        const val GAP = 2f
        const val RADIUS = 8f
        const val PICKED_RADIUS = 3f
        const val HANDLE_ROOM = 24f
        const val LIFTED = 5f
        const val WAVE = 0.3f
        const val MOST_BARS = 1024
        const val FADED = 130f
        const val DOUBT = 150f
        const val QUIET = 140
        const val LEAST_WORDS = 26f
        const val FADE_WIDE = 16f
        const val FADE_STRIPS = 8
        const val FADE_MILLIS = 160f
        const val RULER_MIDDLE = 11f
        const val HAND_TOP = 1f
        const val HEAD_GAP = 4f
        const val HEAD_ROOM = 6f
        const val NAME_GAP = 20f
        const val NAME_SIDE = 16f
    }
}
