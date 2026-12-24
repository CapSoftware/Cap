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
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.graphics.toArgb
import androidx.core.graphics.withClip
import kotlin.math.abs
import kotlin.math.ceil
import kotlin.math.floor
import kotlin.math.max
import kotlin.math.min
import kotlin.math.pow
import kotlin.math.roundToInt
import so.cap.kit.AudioPeaks
import so.cap.kit.BlockDrag
import so.cap.kit.CapFormat
import so.cap.kit.ClipSpan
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
    private val picked = colors.action.toArgb()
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
    private var clockAt = -1L
    private var clock = ""

    /** How far a picked clip has grown its handles, and how far everything else has faded back. */
    var emphasis = { 1f }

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
        val chosen = view.model.activeClip ?: -1
        val top = view.ruler
        val bottom = top + view.filmHeight
        if (lift < 1f) {
            drawRuler(canvas, 1 - lift)
            drawLanes(canvas, 1 - lift * 0.9f)
        }
        for (index in spans.indices) {
            if (index != chosen && index != view.lifted)
                drawClip(canvas, spans[index], top, bottom, chosen)
        }
        if (chosen in spans.indices && chosen != view.lifted)
            drawClip(canvas, spans[chosen], top, bottom, chosen)
        if (view.lifted in spans.indices) drawClip(canvas, spans[view.lifted], top, bottom, chosen)
        drawHand(canvas, 1 - lift)
        drawBubble(canvas)
    }

    private fun drawRuler(canvas: Canvas, shown: Float) {
        if (view.scale != ruled) {
            ruled = view.scale
            ruler = TimelineRuler(ruled, LABEL_SPACING * d.toDouble())
        }
        val end = view.spans.lastOrNull()?.end ?: return
        val step = ruler.step
        val middle = RULER_MIDDLE * d
        val hand = (HEAD + HEAD_GROWN * view.clock.value) * d
        var index = ruler.first(view.timeAt(0f))
        while (true) {
            val at = index * step
            if (at > end + 1e-6) break
            val x = view.position(at)
            if (x > view.width + LABEL_SPACING * d) break
            val label = timeLabel(at, step)
            val half = small.measureText(label) / 2
            small.color = dim
            small.alpha = (255 * shown * besideHand(x, half, hand)).toInt()
            canvas.drawText(label, x - half, middle + smallDrop, small)
            fill.color = dim
            for (mark in 1 until ruler.marks) {
                val between = at + step * mark / ruler.marks
                if (between > end) break
                val spot = view.position(between)
                fill.alpha = (110 * shown * besideHand(spot, d, hand)).toInt()
                canvas.drawCircle(spot, middle, d, fill)
            }
            index++
        }
    }

    /** Nothing on the ruler is cut in half by the hand: it fades out as the head reaches it. */
    private fun besideHand(x: Float, half: Float, hand: Float): Float =
        ((abs(x - view.centre.toFloat()) - half - hand) / (HEAD_ROOM * d)).coerceIn(0f, 1f)

    private fun timeLabel(at: Double, step: Double): String {
        val tenths = (at * 10).roundToInt()
        val key = if (step < 1) -tenths - 1 else tenths
        return times.getOrPut(key) {
            if (step < 1) CapFormat.precise(tenths / 10.0) else CapFormat.timestamp(at + 1e-6)
        }
    }

    private fun drawClip(canvas: Canvas, span: ClipSpan, top: Float, bottom: Float, chosen: Int) {
        val lift = view.lift
        val gap = GAP * d / 2
        val start = view.position(span.start)
        var left = start + if (span.index > 0) gap else 0f
        var right = view.position(span.end) - if (span.index < view.spans.lastIndex) gap else 0f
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
        val picks = if (span.index == chosen) emphasis() * (1 - lift) else 0f
        val radius = min((RADIUS - (RADIUS - PICKED_RADIUS) * picks) * d, (right - left) / 2)
        to.set(left, high, right, low)
        path.rewind()
        path.addRoundRect(to, radius, radius, Path.Direction.CW)
        canvas.withClip(path) {
            fill.color = quiet
            canvas.drawRect(to, fill)
            val peaks = sound?.peaks
            val rise = if (peaks == null) 0f else soundRise()
            val split = low - (low - high) * WAVE * rise
            drawPictures(canvas, span, left, right, high, split, origin, pixels)
            if (peaks != null && rise > 0)
                drawWave(canvas, span, peaks, left, right, split, low, origin, pixels)
            if (chosen >= 0 && span.index != chosen) {
                fill.color = ground
                fill.alpha = (FADED * emphasis() * (1 - lift)).toInt()
                canvas.drawRect(left, high, right, low, fill)
            }
            if (span.rate != 1.0) drawSpeed(canvas, span, left, right, high)
        }
        if (picks > 0) drawFrame(canvas, left, right, high, low, picks)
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
    ) {
        val film = film ?: return
        val step = FilmstripPlan.step(view.tile / pixels)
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
                    drawPicture(canvas, it.image.asAndroidBitmap(), x, pitch, top, bottom, 1f)
                }
            if (exact != null)
                drawPicture(
                    canvas,
                    exact.image.asAndroidBitmap(),
                    x,
                    pitch,
                    top,
                    bottom,
                    min(1f, age),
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
    ) {
        fill.color = empty
        canvas.drawRect(left, top, right, bottom, fill)
        val moment = 1.0 / AudioPeaks.RATE
        val seconds = moment * 2.0.pow(ceil(kotlin.math.ln(BAR * d / pixels / moment) / LN2))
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
        bars.alpha = 190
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
        val lanes = view.visibleLanes
        val zero = view.position(0.0)
        for (index in lanes.indices) {
            val lane = lanes[index]
            val top = view.laneTop(index)
            val bottom = top + lane.height.value * d
            if (zero > 0) {
                small.color = dim
                small.alpha = (255 * shown).toInt()
                canvas.drawText(
                    lane.name,
                    zero - small.measureText(lane.name) - 12 * d,
                    (top + bottom) / 2 + smallDrop,
                    small,
                )
            }
            val blocks = lane.blocks
            val selection = view.model.selection
            for (at in blocks.indices) {
                if (lane.selection(at) != selection || blocks[at].onTap != null)
                    drawBlock(canvas, blocks[at], top, bottom, shown, false)
            }
            if (selection == TimelineSelection.Nothing) continue
            for (at in blocks.indices) {
                if (lane.selection(at) == selection && blocks[at].onTap == null)
                    drawBlock(canvas, blocks[at], top, bottom, shown, true)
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
    ) {
        val left = view.position(block.start) + d
        val right = max(left + 4 * d, view.position(block.end) - d)
        if (right < -HANDLE_ROOM * d || left > view.width + HANDLE_ROOM * d) return
        val radius = min(6 * d, (right - left) / 2)
        val label = block.label
        val isLine = block.look == TimelineBlock.Look.LINE
        val inset = if (isLine) (bottom - top) / 2 - 1.5f * d else 0f
        to.set(left, top + inset, right, bottom - inset)
        val outlined = block.look == TimelineBlock.Look.OUTLINE && !held
        if (outlined) {
            line.color = light
            line.alpha = (150 * shown).toInt()
            line.strokeWidth = 1.25f * d
            to.inset(0.625f * d, 0.625f * d)
            canvas.drawRoundRect(to, radius, radius, line)
        } else {
            val ready = block.ready()
            fill.color = if (held) picked else if (isLine) light else quiet
            val strength =
                shown *
                    if (held) 255
                    else if (isLine) 130
                    else if (block.look == TimelineBlock.Look.QUIET) 140 else 255
            fill.alpha = (if (ready == null) strength else strength * WAITING).toInt()
            canvas.drawRoundRect(to, radius, radius, fill)
            if (ready != null) {
                fill.alpha = strength.toInt()
                for (part in ready) {
                    canvas.withClip(
                        view.position(part.start),
                        top,
                        view.position(part.end),
                        bottom,
                    ) {
                        canvas.drawRoundRect(to, radius, radius, fill)
                    }
                }
            }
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
        if (label != null) {
            val x = max(left, 0f) + 8 * d
            val width = right - 6 * d - x
            val full = small.measureText(label)
            if (width > 0 && (block.look == TimelineBlock.Look.QUIET || full <= width)) {
                small.color = if (held) WHITE else light
                small.alpha = (255 * shown).toInt()
                canvas.withClip(x, top, x + width, bottom) {
                    canvas.drawText(label, x, (top + bottom) / 2 + smallDrop, small)
                }
            }
        }
        if (held && !isLine && block.look != TimelineBlock.Look.QUIET) {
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

    private fun drawHand(canvas: Canvas, shown: Float) {
        if (shown <= 0) return
        val grown = view.clock.value
        val x = view.centre.toFloat()
        val lanes = view.visibleLanes
        val bottom =
            if (lanes.isEmpty()) view.ruler + view.filmHeight + 6 * d
            else view.laneTop(lanes.size) - 1 * d
        val aside = if (view.grip != null) 0.4f else 1f
        fill.color = red
        fill.alpha = (255 * shown * aside).toInt()
        to.set(x - d, HAND_TOP * d + 14 * d, x + d, bottom)
        canvas.drawRoundRect(to, d, d, fill)
        val tenths = Math.round(max(0.0, view.model.outputTime) * 10)
        if (grown > 0 && tenths != clockAt) {
            clockAt = tenths
            clock = CapFormat.precise(tenths / 10.0)
        }
        flag(canvas, x, grown, if (grown > 0) clock else "")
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
        val grip = view.grip ?: return
        val label = grip.label ?: return
        val half = strong.measureText(label) / 2 + 9 * d
        val x = grip.labelAt.coerceIn(half, max(half, view.width - half))
        fill.color = WHITE
        fill.alpha = 255
        flag(canvas, x, 1f, label)
        strong.color = ground
        strong.alpha = 255
        canvas.drawText(
            label,
            x - strong.measureText(label) / 2,
            (HAND_TOP + 10) * d + strongDrop,
            strong,
        )
    }

    /** The hand's head: a flag that comes to a point, and widens until a time fits in it. */
    private fun flag(canvas: Canvas, x: Float, grown: Float, label: String) {
        val wide = if (grown > 0) strong.measureText(label) + 18 * d else 0f
        val half = max(7 * d, (14 * d + (wide - 14 * d) * grown) / 2)
        val top = HAND_TOP * d
        val side = top + (11 + 9 * grown) * d
        val tip = top + (17.5f + 7.5f * grown) * d
        val corner = (2.5f + 4.5f * grown) * d
        val foot = corner * grown
        path.rewind()
        path.moveTo(x - half, top + corner)
        path.quadTo(x - half, top, x - half + corner, top)
        path.lineTo(x + half - corner, top)
        path.quadTo(x + half, top, x + half, top + corner)
        path.lineTo(x + half, side - foot)
        path.quadTo(x + half, side, x + max(6 * d, half - foot), side)
        path.lineTo(x, tip)
        path.lineTo(x - max(6 * d, half - foot), side)
        path.quadTo(x - half, side, x - half, side - foot)
        path.close()
        canvas.drawPath(path, fill)
    }

    private companion object {
        const val WHITE = -1
        const val WAITING = 0.35f
        const val GAP = 2f
        const val RADIUS = 8f
        const val PICKED_RADIUS = 3f
        const val HANDLE_ROOM = 24f
        const val LIFTED = 5f
        const val WAVE = 0.3f
        const val BAR = 3.2f
        const val LN2 = 0.6931471805599453
        const val MOST_BARS = 1024
        const val FADED = 130f
        const val DOUBT = 150f
        const val FADE_MILLIS = 160f
        const val LABEL_SPACING = 72f
        const val RULER_MIDDLE = 11f
        const val HAND_TOP = 1f
        const val HEAD = 7f
        const val HEAD_GROWN = 18f
        const val HEAD_ROOM = 8f
    }
}
