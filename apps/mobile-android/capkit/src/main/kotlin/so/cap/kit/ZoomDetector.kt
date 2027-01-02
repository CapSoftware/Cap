package so.cap.kit

import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

class LumaFrame(val time: Double, val width: Int, val height: Int, val luma: ByteArray) {
    /** The frame as it is meant to be seen when it was stored [degrees] short of upright. */
    fun turned(degrees: Int): LumaFrame {
        val angle = degrees.mod(360)
        if (angle == 0) return this
        val sideways = angle != 180
        val across = if (sideways) height else width
        val down = if (sideways) width else height
        val result =
            ByteArray(luma.size) { index ->
                val x = index % across
                val y = index / across
                when (angle) {
                    90 -> luma[(height - 1 - x) * width + y]
                    180 -> luma[luma.size - 1 - index]
                    else -> luma[x * width + width - 1 - y]
                }
            }
        return LumaFrame(time, across, down, result)
    }
}

class ZoomDetector(
    private val cap: CapInPicture = CapInPicture(),
    private val duration: Double = 0.0,
) {
    private class Box(val left: Int, val top: Int, val right: Int, val bottom: Int)

    private data class Region(
        val left: Double,
        val top: Double,
        val right: Double,
        val bottom: Double,
    ) {
        val extent: Double
            get() = max(right - left, bottom - top)

        val fit: Double
            get() = 1 / (extent + MARGIN)

        val area: Double
            get() = (right - left) * (bottom - top)

        fun near(other: Region) =
            other.left - right <= NEAR &&
                left - other.right <= NEAR &&
                other.top - bottom <= NEAR &&
                top - other.bottom <= NEAR

        fun around(amount: Double): Region {
            val half = 1 / amount / 2 - MARGIN / 2
            val x = (left + right) / 2
            val y = (top + bottom) / 2
            return Region(x - half, y - half, x + half, y + half)
        }

        fun union(other: Region) =
            Region(
                min(left, other.left),
                min(top, other.top),
                max(right, other.right),
                max(bottom, other.bottom),
            )
    }

    private sealed interface Change {
        val from: Double
        val to: Double
    }

    private class Activity(
        override val from: Double,
        override val to: Double,
        val regions: List<Region>,
        val touched: List<Region>,
    ) : Change

    private class Break(
        override val from: Double,
        override val to: Double,
        val settling: Boolean = false,
        val scroll: Boolean = false,
        val keyboard: Double? = null,
    ) : Change

    private class Cluster(
        val floor: Double,
        val first: Activity,
        var last: Activity,
        var region: Region,
    ) {
        var count = 1
    }

    private class Press(val activity: Activity, val region: Region, val floor: Double)

    private data class Candidate(
        val count: Int,
        val region: Region,
        val start: Double,
        val end: Double,
        val tap: Boolean = false,
    )

    private var previous: LumaFrame? = null
    private var pending: LumaFrame? = null
    private val recent = ArrayDeque<LumaFrame>()
    private var keyboardTop: Int? = null
    private var inBand = false
    private var opening = false
    private val changes = mutableListOf<Change>()

    fun add(frame: LumaFrame) {
        val before = pending
        val after = previous
        pending = after
        previous = frame
        if (after != null && (after.width != frame.width || after.height != frame.height)) {
            if (before != null) compare(before, after, null)?.let { changes += it }
            keyboardTop = null
            changes += Break(after.time, frame.time)
            recent.clear()
            pending = null
            return
        }
        if (before != null && after != null) {
            compare(before, after, frame)?.let { changes += it }
        }
        if (before != null) {
            recent.addLast(before)
            while (recent.first().time < before.time - RECENT) recent.removeFirst()
        }
    }

    fun suggestions(duration: Double): List<ZoomSegment> {
        val before = pending
        val after = previous
        val all = changes + listOfNotNull(after?.let { before?.let { compare(it, after, null) } })
        val candidates = mutableListOf<Candidate>()
        val open = mutableListOf<Cluster>()
        var floor = 0.0
        var quietUntil = 0.0
        var tapQuietUntil = 0.0
        val touches = ArrayDeque<Activity>()
        var press: Press? = null
        fun pressed(change: Activity): Region? {
            val fresh =
                change.touched.filter { region ->
                    val before = touches.filter { earlier -> earlier.touched.any(region::near) }
                    before.size < REPEATS && before.none { change.from - it.from <= TICK }
                }
            val first = fresh.firstOrNull() ?: return null
            val row =
                fresh
                    .filter { it.top < first.bottom && it.bottom > first.top }
                    .reduce(Region::union)
            val atEdge = row.left <= EDGE || row.right >= 1 - EDGE
            return row.takeIf {
                it.extent >= MIN_TAP_EXTENT && !(atEdge && it.right - it.left < EDGE_GESTURE)
            }
        }
        fun tapped(press: Press, page: Break) {
            val start = maxOf(press.floor, press.activity.to - TAP_LEAD)
            val end = minOf(duration, maxOf(page.from + TAP_HOLD, start + MIN_LENGTH))
            val amount = press.region.fit.coerceIn(MIN_TAP_AMOUNT, MAX_TAP_AMOUNT)
            if (end - start >= MIN_LENGTH)
                candidates += Candidate(1, press.region.around(amount), start, end, tap = true)
        }
        fun close(closing: Cluster, limit: Double) {
            val active = closing.last.to - closing.first.from
            val rate = (closing.count - 1) / (closing.last.to - closing.first.to)
            if (active < MIN_ACTIVITY || closing.count < 3 || rate < MIN_RATE) return
            val region = closing.region
            if (region.extent < MIN_EXTENT || region.fit < MIN_AMOUNT) return
            val start = maxOf(closing.floor, closing.first.from - LEAD)
            val end = minOf(limit, duration, closing.last.to + HOLD)
            if (end - start >= MIN_LENGTH)
                candidates += Candidate(closing.count, region, start, end)
        }
        for (change in all) {
            when (change) {
                is Break -> {
                    open.forEach { close(it, change.from) }
                    open.clear()
                    val pending = press?.takeIf { change.from - it.activity.to <= TAP_WINDOW }
                    if (pending != null && !change.scroll) {
                        if (pending.region.bottom < (change.keyboard ?: 1.0))
                            tapped(pending, change)
                        press = null
                    } else if (pending == null) {
                        press = null
                    }
                    floor = change.to
                    tapQuietUntil = change.to + TAP_SETTLE
                    if (change.settling) quietUntil = change.to + SETTLE
                }
                is Activity -> {
                    while (touches.isNotEmpty() && change.from - touches.first().to > REPEAT) {
                        touches.removeFirst()
                    }
                    if (change.from >= tapQuietUntil) {
                        pressed(change)?.let { press = Press(change, it, floor) }
                    }
                    touches.addLast(change)
                    if (change.from < quietUntil || change.regions.isEmpty()) continue
                    val stale = open.filter { change.from - it.last.to > MERGE_GAP }
                    stale.forEach { close(it, duration) }
                    open -= stale.toSet()
                    val joined = mutableSetOf<Cluster>()
                    for (region in change.regions) {
                        val cluster =
                            open
                                .filter {
                                    it !in joined &&
                                        it.region.near(region) &&
                                        it.region.union(region).fit >= MIN_AMOUNT &&
                                        it.region.union(region).area <=
                                            (it.region.area + region.area) * SPARSE
                                }
                                .maxByOrNull { it.last.to }
                        if (cluster == null) {
                            open += Cluster(floor, change, change, region).also { joined += it }
                            continue
                        }
                        cluster.last = change
                        cluster.region = cluster.region.union(region)
                        cluster.count++
                        joined += cluster
                    }
                }
            }
        }
        open.forEach { close(it, duration) }
        val kept = mutableListOf<Candidate>()
        for (candidate in candidates.sortedByDescending { it.count }) {
            var start = candidate.start
            var end = candidate.end
            for (taken in kept.sortedBy { it.start }) {
                if (taken.end <= start || taken.start >= end) continue
                if (taken.start <= start) start = taken.end else end = taken.start
            }
            if (end - start >= MIN_LENGTH) kept += candidate.copy(start = start, end = end)
        }
        val merged = mutableListOf<Candidate>()
        for (candidate in kept.sortedBy { it.start }) {
            val last = merged.lastOrNull()
            val union = last?.region?.union(candidate.region)
            if (
                last != null &&
                    union != null &&
                    !last.tap &&
                    !candidate.tap &&
                    candidate.start - last.end <= MERGE_GAP &&
                    last.region.near(candidate.region) &&
                    union.fit >= MIN_AMOUNT
            ) {
                merged[merged.lastIndex] =
                    Candidate(last.count + candidate.count, union, last.start, candidate.end)
            } else {
                merged += candidate
            }
        }
        return merged.map {
            ZoomSegment(
                start = it.start,
                end = it.end,
                amount = (it.region.fit.coerceAtMost(MAX_AMOUNT) * 10).roundToInt() / 10.0,
                x = (it.region.left + it.region.right) / 2,
                y = (it.region.top + it.region.bottom) / 2,
                suggested = true,
                cause = if (it.tap) ZoomCause.TAP else ZoomCause.ACTIVITY,
            )
        }
    }

    private fun compare(
        before: LumaFrame,
        after: LumaFrame,
        later: LumaFrame?,
    ): Change? {
        val width = after.width
        val height = after.height
        val changed = BooleanArray(width * height)
        val rows = IntArray(height)
        var total = 0
        val covered = cap.covered(before.time, after.time, duration)
        if (PictureArea.WHOLE in covered) return Break(before.time, after.time)
        for (index in changed.indices) {
            if (covered.any { it.holds(index % width, index / width, width, height) }) continue
            val difference =
                abs((before.luma[index].toInt() and 0xFF) - (after.luma[index].toInt() and 0xFF))
            if (difference > PIXEL_THRESHOLD) {
                changed[index] = true
                rows[index / width]++
                total++
            }
        }
        if (total < MIN_PIXELS) {
            inBand = false
            return null
        }
        val band = bottomBand(changed, rows, width, height)
        if (band != null) {
            if (!inBand) opening = keyboardTop == null
            inBand = true
            keyboardTop = if (opening) min(keyboardTop ?: band, band) else null
            return Break(before.time, after.time, keyboard = band / height.toDouble())
        }
        inBand = false
        val limit = keyboardTop ?: height
        val box = bounds(changed, width, limit) ?: return null
        if (scrolled(before, after, box)) {
            return Break(before.time, after.time, scroll = true)
        }
        val visible = (0 until limit).sumOf { rows[it] }
        val spread =
            visible > width * limit * PAGE_SHARE &&
                box.bottom - box.top + 1 >= limit * PAGE_SPAN &&
                box.right - box.left + 1 >= width * PAGE_SPAN
        if (visible > width * limit * TRANSITION_SHARE || spread) {
            keyboardTop = null
            return Break(before.time, after.time, settling = true)
        }
        fun same(frame: LumaFrame?, index: Int) =
            frame != null &&
                abs((after.luma[index].toInt() and 0xFF) - (frame.luma[index].toInt() and 0xFF)) <=
                    PIXEL_THRESHOLD
        val kept =
            BooleanArray(changed.size) { index ->
                changed[index] &&
                    (later == null || same(later, index)) &&
                    !same(recent.lastOrNull(), index)
            }
        fun reverts(region: Region): Boolean {
            for (y in (region.top * height).toInt() until (region.bottom * height).roundToInt()) {
                for (x in (region.left * width).toInt() until (region.right * width).roundToInt()) {
                    val index = y * width + x
                    if (kept[index] && recent.none { same(it, index) }) return false
                }
            }
            return true
        }
        val regions = regionsOf(kept, width, height, limit).filterNot(::reverts)
        val touched = regionsOf(changed, width, height, limit).take(MAX_PLACES)
        if (regions.size > MAX_PLACES || touched.isEmpty()) return null
        return Activity(before.time, after.time, regions, touched)
    }

    private fun PictureArea.holds(x: Int, y: Int, width: Int, height: Int): Boolean {
        val across = (x + 0.5) / width
        val down = (y + 0.5) / height
        return across in left..right && down in top..bottom
    }

    private fun bottomBand(changed: BooleanArray, rows: IntArray, width: Int, height: Int): Int? {
        val allowedGap = (height * BAND_GAP).roundToInt()
        var top = height
        var gap = 0
        for (y in height - 1 downTo 0) {
            if (rows[y] > 0) {
                top = y
                gap = 0
            } else if (++gap > allowedGap) break
        }
        if (top >= height || height - top < height * MIN_BAND || top < height * MAX_BAND)
            return null
        val covered =
            (0 until width).count { x -> (top until height).any { y -> changed[y * width + x] } }
        return top.takeIf { covered >= width * BAND_COVERAGE }
    }

    private fun bounds(changed: BooleanArray, width: Int, limit: Int): Box? {
        var left = width
        var top = limit
        var right = -1
        var bottom = -1
        for (y in 0 until limit) {
            for (x in 0 until width) {
                if (!changed[y * width + x]) continue
                left = min(left, x)
                right = max(right, x)
                top = min(top, y)
                bottom = max(bottom, y)
            }
        }
        return if (right < 0) null else Box(left, top, right, bottom)
    }

    private fun scrolled(before: LumaFrame, after: LumaFrame, box: Box): Boolean {
        val rows = box.bottom - box.top + 1
        val columns = box.right - box.left + 1
        fun rowProfile(frame: LumaFrame) =
            DoubleArray(rows) { y ->
                (box.left..box.right).sumOf { x ->
                    frame.luma[(box.top + y) * frame.width + x].toInt() and 0xFF
                } / columns.toDouble()
            }
        fun columnProfile(frame: LumaFrame) =
            DoubleArray(columns) { x ->
                (box.top..box.bottom).sumOf { y ->
                    frame.luma[y * frame.width + box.left + x].toInt() and 0xFF
                } / rows.toDouble()
            }
        return (rows >= after.height * MIN_SCROLL &&
            shifted(rowProfile(before), rowProfile(after))) ||
            (columns >= after.width * MIN_SCROLL &&
                shifted(columnProfile(before), columnProfile(after)))
    }

    private fun shifted(before: DoubleArray, after: DoubleArray): Boolean {
        val still = mismatch(before, after, 0)
        if (still < MIN_PROFILE_ERROR) return false
        val best =
            (1..before.size / 2).minOf {
                min(mismatch(before, after, it), mismatch(before, after, -it))
            }
        return best < still * SCROLL_RATIO
    }

    private fun mismatch(before: DoubleArray, after: DoubleArray, shift: Int): Double {
        var sum = 0.0
        var count = 0
        for (index in after.indices) {
            val source = index + shift
            if (source !in before.indices) continue
            sum += abs(after[index] - before[source])
            count++
        }
        return if (count == 0) Double.MAX_VALUE else sum / count
    }

    private fun regionsOf(
        changed: BooleanArray,
        width: Int,
        height: Int,
        limit: Int,
    ): List<Region> {
        val cell = max(2, width / CELLS)
        val columns = (width + cell - 1) / cell
        val rows = (limit + cell - 1) / cell
        val weights = IntArray(columns * rows)
        for (y in 0 until limit) {
            for (x in 0 until width) {
                if (changed[y * width + x]) weights[(y / cell) * columns + x / cell]++
            }
        }
        val seen = BooleanArray(weights.size)
        val found = mutableListOf<Pair<Int, Region>>()
        for (start in weights.indices) {
            if (seen[start] || weights[start] < MIN_CELL) continue
            val queue = ArrayDeque(listOf(start))
            seen[start] = true
            var weight = 0
            var left = columns
            var top = rows
            var right = 0
            var bottom = 0
            while (queue.isNotEmpty()) {
                val index = queue.removeFirst()
                val cx = index % columns
                val cy = index / columns
                weight += weights[index]
                left = min(left, cx)
                right = max(right, cx)
                top = min(top, cy)
                bottom = max(bottom, cy)
                for (ny in max(0, cy - 1)..min(rows - 1, cy + 1)) {
                    for (nx in max(0, cx - 1)..min(columns - 1, cx + 1)) {
                        val next = ny * columns + nx
                        if (seen[next] || weights[next] < MIN_CELL) continue
                        seen[next] = true
                        queue.addLast(next)
                    }
                }
            }
            val region =
                Region(
                    left * cell / width.toDouble(),
                    top * cell / height.toDouble(),
                    min(width, (right + 1) * cell) / width.toDouble(),
                    min(limit, (bottom + 1) * cell) / height.toDouble(),
                )
            val inSystemBar = region.bottom <= SYSTEM_BAR || region.top >= 1 - SYSTEM_BAR
            if (weight >= MIN_PIXELS && !inSystemBar) found += weight to region
        }
        return found.sortedByDescending { it.first }.map { it.second }
    }

    private companion object {
        const val PIXEL_THRESHOLD = 24
        const val MIN_PIXELS = 12
        const val CELLS = 30
        const val MIN_CELL = 2
        const val BAND_GAP = 0.06
        const val MIN_BAND = 0.2
        const val MAX_BAND = 0.35
        const val BAND_COVERAGE = 0.8
        const val MIN_SCROLL = 0.15
        const val MIN_PROFILE_ERROR = 2.0
        const val SCROLL_RATIO = 0.3
        const val TRANSITION_SHARE = 0.4
        const val PAGE_SPAN = 0.75
        const val PAGE_SHARE = 0.08
        const val MERGE_GAP = 1.5
        const val NEAR = 0.05
        const val MAX_PLACES = 4
        const val SYSTEM_BAR = 0.05
        const val SETTLE = 1.5
        const val RECENT = 1.2
        const val SPARSE = 2.0
        const val MIN_EXTENT = 0.08
        const val MIN_ACTIVITY = 0.5
        const val MIN_RATE = 1.5
        const val LEAD = 0.4
        const val HOLD = 1.0
        const val MIN_LENGTH = 2 * StudioLayout.ZOOM_RAMP
        const val MARGIN = 0.1
        const val MIN_AMOUNT = 1.25
        const val MAX_AMOUNT = 2.5
        const val MIN_TAP_EXTENT = 0.05
        const val EDGE = 0.03
        const val EDGE_GESTURE = 0.15
        const val REPEAT = 3.5
        const val REPEATS = 2
        const val TICK = 1.7
        const val TAP_SETTLE = 0.4
        const val TAP_WINDOW = 1.2
        const val TAP_LEAD = 1.0
        const val TAP_HOLD = 0.6
        const val MIN_TAP_AMOUNT = 1.5
        const val MAX_TAP_AMOUNT = 2.0
    }
}
