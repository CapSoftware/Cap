package so.cap.kit

import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable

@Serializable
enum class HideStyle {
    @SerialName("blur") BLUR,
    @SerialName("pixelate") PIXELATE,
    @SerialName("solid") SOLID,
}

/** A rectangle in fractions of the recorded picture. It may reach past the picture's edges. */
@Serializable
data class HideBox(val x: Double, val y: Double, val width: Double, val height: Double) {
    val right: Double
        get() = x + width

    val bottom: Double
        get() = y + height

    val visible: Boolean
        get() = right > 0 && bottom > 0 && x < 1 && y < 1

    fun contains(px: Double, py: Double): Boolean = px in x..right && py in y..bottom

    fun covers(other: HideBox, slack: Double = 1e-9): Boolean =
        x <= other.x + slack &&
            y <= other.y + slack &&
            right >= other.right - slack &&
            bottom >= other.bottom - slack

    fun union(other: HideBox): HideBox =
        of(min(x, other.x), min(y, other.y), max(right, other.right), max(bottom, other.bottom))

    fun grown(by: HideInsets): HideBox =
        of(x - by.left, y - by.top, right + by.right, bottom + by.bottom)

    /** The same size, moved the least needed to sit inside the picture. */
    fun inside(): HideBox =
        copy(x = x.coerceIn(0.0, max(0.0, 1 - width)), y = y.coerceIn(0.0, max(0.0, 1 - height)))

    fun clipped(): HideBox =
        of(
            x.coerceIn(0.0, 1.0),
            y.coerceIn(0.0, 1.0),
            right.coerceIn(0.0, 1.0),
            bottom.coerceIn(0.0, 1.0),
        )

    internal fun towards(other: HideBox, fraction: Double): HideBox =
        HideBox(
            x + (other.x - x) * fraction,
            y + (other.y - y) * fraction,
            width + (other.width - width) * fraction,
            height + (other.height - height) * fraction,
        )

    companion object {
        fun of(left: Double, top: Double, right: Double, bottom: Double): HideBox =
            HideBox(left, top, right - left, bottom - top)

        fun between(ax: Double, ay: Double, bx: Double, by: Double): HideBox =
            of(min(ax, bx), min(ay, by), max(ax, bx), max(ay, by))
    }
}

data class HideInsets(val left: Double, val top: Double, val right: Double, val bottom: Double)

/** Where a hidden area is at one moment of the recording. [placed] keys were put there by hand. */
@Serializable data class HideKey(val time: Double, val box: HideBox, val placed: Boolean = false)

/**
 * Something private, covered from [start] to [end]. All times are source seconds, so cutting the
 * recording or changing a clip's speed leaves the cover on the same recorded frames.
 */
@Serializable
data class HiddenArea(
    val id: String,
    val start: Double,
    val end: Double,
    val keys: List<HideKey>,
    val style: HideStyle = HideStyle.BLUR,
    val color: Rgb = Rgb(0, 0, 0),
    val colorChosen: Boolean = false,
    val followed: EditRange? = null,
    val lost: List<EditRange> = emptyList(),
) {
    val placedKeys: List<HideKey>
        get() = keys.filter { it.placed }

    val needsFollowing: Boolean
        get() =
            followed == null ||
                start < followed.start - Hiding.SAME_MOMENT ||
                end > followed.end + Hiding.SAME_MOMENT

    fun boxAt(time: Double): HideBox {
        val next = firstKeyAfter(time)
        if (next == 0) return keys.first().box
        if (next == keys.size) return keys.last().box
        val before = keys[next - 1]
        val after = keys[next]
        return before.box.towards(
            after.box,
            (time - before.time) / (after.time - before.time),
        )
    }

    /** Everything the area touches between two moments, or null while it is not hidden. */
    fun coverOver(from: Double, to: Double): HideBox? {
        if (to < start || from > end) return null
        var cover = boxAt(from).union(boxAt(to))
        var index = firstKeyAfter(from)
        while (index < keys.size && keys[index].time < to) cover = cover.union(keys[index++].box)
        return cover
    }

    /** Puts the box somewhere by hand. What following found after it no longer applies. */
    fun placing(time: Double, box: HideBox): HiddenArea {
        val next = keys.firstOrNull { it.placed && it.time > time + Hiding.SAME_MOMENT }
        val kept =
            keys.filterNot {
                abs(it.time - time) <= Hiding.SAME_MOMENT ||
                    (!it.placed && it.time > time && it.time < (next?.time ?: Double.MAX_VALUE))
            }
        return copy(
            keys = (kept + HideKey(time, box, placed = true)).sortedBy { it.time },
            followed = null,
            lost = emptyList(),
        )
    }

    /** Resizes the area everywhere by moving its edges the way they moved at [time]. */
    fun resizing(time: Double, box: HideBox): HiddenArea {
        val now = boxAt(time)
        val change =
            HideInsets(now.x - box.x, now.y - box.y, box.right - now.right, box.bottom - now.bottom)
        return copy(keys = keys.map { it.copy(box = it.box.grown(change)) })
    }

    fun following(range: EditRange, path: HidePath): HiddenArea =
        copy(
            keys =
                (path.keys.filterNot { found ->
                        keys.any { it.placed && abs(it.time - found.time) < Hiding.SAME_MOMENT }
                    } + placedKeys)
                    .sortedBy { it.time },
            followed = range,
            lost = path.lost,
        )

    /** Also hides what [found] saw on the way to where the area starts now. */
    fun startingEarlier(found: HideEarlier): HiddenArea =
        copy(
            start = min(start, found.from),
            keys = found.keys.filter { it.time < keys.first().time - Hiding.SAME_MOMENT } + keys,
            followed = followed?.let { EditRange(min(it.start, found.from), it.end) },
        )

    /** Whether a path found for [asked] still belongs to this area. */
    fun matches(asked: HiddenArea): Boolean =
        id == asked.id && placedKeys == asked.placedKeys

    private fun firstKeyAfter(time: Double): Int {
        var low = 0
        var high = keys.size
        while (low < high) {
            val middle = (low + high) ushr 1
            if (keys[middle].time <= time) low = middle + 1 else high = middle
        }
        return low
    }
}

data class HidePath(val keys: List<HideKey>, val lost: List<EditRange> = emptyList())

data class HideCover(val area: HiddenArea, val box: HideBox)

object Hiding {
    const val MIN_LENGTH = 0.2
    const val MIN_SIZE = 0.02
    const val SAME_MOMENT = 0.012

    // The exporter rounds every clip to whole milliseconds, so a frame's place in the edit can be
    // off by half a millisecond for each clip before it. A cover spans that doubt, which also
    // keeps both sides of a cut hidden on the frame where they meet.
    private const val SLACK = 0.004
    private const val SLACK_PER_CLIP = 0.0005

    fun covers(areas: List<HiddenArea>, from: Double, to: Double): List<HideCover> =
        areas.mapNotNull { area ->
            area.coverOver(from, to)?.takeIf { it.visible }?.let { HideCover(area, it) }
        }

    fun covers(project: StudioProject, output: Double): List<HideCover> {
        if (project.hidden.isEmpty()) return emptyList()
        val timeline = project.timeline
        val index = timeline.locate(output)?.index ?: return emptyList()
        val slack = SLACK + SLACK_PER_CLIP * index
        val before = output - slack
        val after = output + slack
        val from = timeline.sourceTime(before)
        val to = timeline.sourceTime(after)
        val whole = timeline.locate(before)?.index == timeline.locate(after)?.index
        return if (whole) covers(project.hidden, from, to)
        else (covers(project.hidden, from, from) + covers(project.hidden, to, to)).distinct()
    }
}

fun StudioProject.hiding(area: HiddenArea): StudioProject = copy(hidden = hidden + area)

fun StudioProject.unhiding(id: String): StudioProject =
    copy(hidden = hidden.filterNot { it.id == id })

fun StudioProject.changingHidden(
    id: String,
    change: (HiddenArea) -> HiddenArea,
): StudioProject = copy(hidden = hidden.map { if (it.id == id) change(it) else it })

fun StudioProject.trimmingHidden(id: String, start: Double, end: Double): StudioProject =
    changingHidden(id) { area ->
        val length = recording.duration
        val from = start.coerceIn(0.0, max(0.0, length - Hiding.MIN_LENGTH))
        val to = end.coerceIn(min(length, from + Hiding.MIN_LENGTH), length)
        area.copy(start = from, end = to)
    }

/**
 * A still screen is recorded as one long frame, so the picture an area was drawn over can be older
 * than the area. [shownAt] says when the frame on show at a time appeared.
 */
fun List<HiddenArea>.onWholeFrames(shownAt: (Double) -> Double): List<HiddenArea> = map {
    it.copy(start = min(it.start, shownAt(it.start)))
}
