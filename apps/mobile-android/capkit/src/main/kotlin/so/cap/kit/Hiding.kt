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
        get() = right > 0 && bottom > 0 && x < 1 && y < 1 && width > THINNEST && height > THINNEST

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
        // Less than a pixel of a phone's picture, which is what rounding can leave of nothing.
        private const val THINNEST = 0.0004

        fun of(left: Double, top: Double, right: Double, bottom: Double): HideBox =
            HideBox(left, top, right - left, bottom - top)

        fun between(ax: Double, ay: Double, bx: Double, by: Double): HideBox =
            of(min(ax, bx), min(ay, by), max(ax, bx), max(ay, by))
    }
}

data class HideInsets(val left: Double, val top: Double, val right: Double, val bottom: Double)

/**
 * Where a hidden area is at one moment of the recording. [placed] keys were put there by hand. Only
 * what lies between [above] and [below] is covered, because a header or a keyboard is over the
 * rest.
 */
@Serializable
data class HideKey(
    val time: Double,
    val box: HideBox,
    val placed: Boolean = false,
    val above: Double = 0.0,
    val below: Double = 1.0,
) {
    val limits: HideLimits
        get() = HideLimits(above, below)
}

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

    /** Where the hidden thing is, also while something lies over it. */
    fun boxAt(time: Double): HideBox = keyAt(time).box

    private fun keyAt(time: Double): HideKey {
        val next = firstKeyAfter(time)
        if (next == 0) return keys.first()
        if (next == keys.size) return keys.last()
        return keys[next - 1].towards(keys[next], time)
    }

    /** Everything that is covered between two moments, or null when nothing is. */
    fun coverOver(from: Double, to: Double): HideBox? {
        if (to < start || from > end) return null
        var cover = keyAt(from).cover
        fun add(more: HideBox?) {
            cover = cover?.let { if (more == null) it else it.union(more) } ?: more
        }
        add(keyAt(to).cover)
        var index = firstKeyAfter(from)
        while (index < keys.size && keys[index].time < to) add(keys[index++].cover)
        return cover
    }

    /** What moving the cover seen at [time] to [box] by hand does to the whole of the area. */
    fun moving(time: Double, box: HideBox): HiddenArea {
        val whole = boxAt(time)
        val seen = coverOver(time, time) ?: whole
        return placing(time, whole.copy(x = whole.x + box.x - seen.x, y = whole.y + box.y - seen.y))
    }

    /** Puts the box somewhere by hand. What following found after it no longer applies. */
    fun placing(time: Double, box: HideBox): HiddenArea {
        val next = keys.firstOrNull { it.placed && it.time > time + Hiding.SAME_MOMENT }
        val kept = keys.filterNot {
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
        val now = coverOver(time, time) ?: boxAt(time)
        val change =
            HideInsets(now.x - box.x, now.y - box.y, box.right - now.right, box.bottom - now.bottom)
        return copy(
            keys = keys.map { HideKey(it.time, it.box.grown(change), it.placed) },
            followed = null,
        )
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
    fun matches(asked: HiddenArea): Boolean = id == asked.id && placedKeys == asked.placedKeys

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

internal fun HideKey.towards(next: HideKey, at: Double): HideKey {
    val fraction = (at - time) / (next.time - time)
    return HideKey(
        at,
        box.towards(next.box, fraction),
        above = above + (next.above - above) * fraction,
        below = below + (next.below - below) * fraction,
    )
}

private val HideKey.cover: HideBox?
    get() {
        if (above <= 0 && below >= 1) return box
        val top = max(box.y, above)
        val bottom = min(box.bottom, below)
        return if (bottom > top) HideBox.of(box.x, top, box.right, bottom) else null
    }

data class HidePath(val keys: List<HideKey>, val lost: List<EditRange> = emptyList())

data class HideCover(val area: HiddenArea, val box: HideBox)

object Hiding {
    const val MIN_LENGTH = 0.2
    const val MIN_SIZE = 0.02
    const val SAME_MOMENT = 0.012

    fun covers(areas: List<HiddenArea>, from: Double, to: Double): List<HideCover> =
        areas.mapNotNull { area ->
            area.coverOver(from, to)?.takeIf { it.visible }?.let { HideCover(area, it) }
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
