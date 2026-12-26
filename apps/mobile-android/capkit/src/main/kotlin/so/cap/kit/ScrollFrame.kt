package so.cap.kit

import kotlin.math.abs

/** Reads one row of pixels, each packed so that red is the lowest byte and alpha the highest. */
fun interface PixelRows {
    fun read(row: Int, into: IntArray)
}

/**
 * A captured screen reduced to what finding its place on a page needs: for every row, a hash of its
 * exact pixels in each of [ZONES] columns, a coarse brightness profile, how much detail it holds
 * and how much of that is at the very sides, where a scroll bar would be.
 */
class ScrollFrame
internal constructor(
    val rows: Int,
    internal val cells: IntArray,
    internal val luma: ByteArray,
    internal val detail: IntArray,
    internal val sides: IntArray,
) {
    internal fun edge(row: Int, zone: Int): Boolean =
        row > 0 && cells[row * ZONES + zone] != cells[(row - 1) * ZONES + zone]

    internal fun isPlain(row: Int): Boolean {
        if (row == 0) return false
        for (zone in 0 until ZONES) if (edge(row, zone)) return false
        return true
    }

    companion object {
        const val ZONES = 4
        internal const val BINS_PER_ZONE = 8
        internal const val BINS = ZONES * BINS_PER_ZONE
        private const val STEP = 3
        // Scroll bars live at the edge and move at their own speed.
        private const val MARGIN_DIVISOR = 48

        private fun side(row: IntArray, from: Int, to: Int): Int {
            var sum = 0
            for (x in from + 1 until to) {
                sum += abs((row[x] shr 8 and 0xFF) - (row[x - 1] shr 8 and 0xFF))
            }
            return sum
        }

        fun of(width: Int, rows: Int, pixels: PixelRows): ScrollFrame {
            val margin = width / MARGIN_DIVISOR
            val perBin = maxOf(1, (width - 2 * margin) / BINS / STEP)
            val cells = IntArray(rows * ZONES)
            val luma = ByteArray(rows * BINS)
            val detail = IntArray(rows)
            val sides = IntArray(rows)
            val row = IntArray(width)
            for (y in 0 until rows) {
                pixels.read(y, row)
                var x = margin
                var bin = y * BINS
                var gradient = 0
                var last = -1
                for (zone in 0 until ZONES) {
                    var hash = 17
                    for (b in 0 until BINS_PER_ZONE) {
                        var sum = 0
                        for (sample in 0 until perBin) {
                            val pixel = if (x < width) row[x] and 0xFFFFFF else 0
                            hash = hash * 31 + pixel
                            val bright =
                                ((pixel and 0xFF) +
                                    ((pixel shr 8 and 0xFF) shl 1) +
                                    (pixel shr 16 and 0xFF)) shr 2
                            if (last >= 0) gradient += abs(bright - last)
                            last = bright
                            sum += bright
                            x += STEP
                        }
                        luma[bin++] = (sum / perBin).toByte()
                    }
                    cells[y * ZONES + zone] = hash
                }
                detail[y] = gradient
                sides[y] = side(row, 0, margin) + side(row, width - margin, width)
            }
            return ScrollFrame(rows, cells, luma, detail, sides)
        }
    }
}

/** What the page looks like so far, in page rows. Row 0 is where the first frame began. */
internal class PageRows(rows: Int) {
    var top = 0
        private set

    var end = 0
        private set

    private var base = 0
    private var cells = IntArray(rows * ScrollFrame.ZONES)
    private var luma = ByteArray(rows * ScrollFrame.BINS)
    private var detail = IntArray(rows)
    private var sides = IntArray(rows)

    fun cell(row: Int, zone: Int): Int = cells[(row - base) * ScrollFrame.ZONES + zone]

    fun edge(row: Int, zone: Int): Boolean = row > top && cell(row, zone) != cell(row - 1, zone)

    fun luma(row: Int, bin: Int): Int = luma[(row - base) * ScrollFrame.BINS + bin].toInt() and 0xFF

    fun detail(row: Int): Int = detail[row - base]

    fun sides(row: Int): Int = sides[row - base]

    fun clear() {
        top = 0
        end = 0
        base = 0
    }

    fun cutTo(row: Int) {
        end = row.coerceIn(top, end)
    }

    fun put(frame: ScrollFrame, copy: PageCopy) {
        val from = minOf(top, copy.pageTop)
        val to = maxOf(end, copy.pageTop + copy.rows)
        reserve(from, to)
        val at = copy.pageTop - base
        frame.cells.copyInto(
            cells,
            at * ScrollFrame.ZONES,
            copy.frameTop * ScrollFrame.ZONES,
            (copy.frameTop + copy.rows) * ScrollFrame.ZONES,
        )
        frame.luma.copyInto(
            luma,
            at * ScrollFrame.BINS,
            copy.frameTop * ScrollFrame.BINS,
            (copy.frameTop + copy.rows) * ScrollFrame.BINS,
        )
        frame.detail.copyInto(detail, at, copy.frameTop, copy.frameTop + copy.rows)
        frame.sides.copyInto(sides, at, copy.frameTop, copy.frameTop + copy.rows)
        top = from
        end = to
    }

    private fun reserve(from: Int, to: Int) {
        if (from >= base && to - base <= detail.size) return
        val head = if (from < base) detail.size / 2 else 0
        val nextBase = minOf(base, from) - head
        val size = maxOf(to - nextBase, detail.size + detail.size / 2)
        val kept = end - top
        val source = top - base
        val target = top - nextBase
        cells =
            IntArray(size * ScrollFrame.ZONES).also {
                cells.copyInto(
                    it,
                    target * ScrollFrame.ZONES,
                    source * ScrollFrame.ZONES,
                    (source + kept) * ScrollFrame.ZONES,
                )
            }
        luma =
            ByteArray(size * ScrollFrame.BINS).also {
                luma.copyInto(
                    it,
                    target * ScrollFrame.BINS,
                    source * ScrollFrame.BINS,
                    (source + kept) * ScrollFrame.BINS,
                )
            }
        detail = IntArray(size).also { detail.copyInto(it, target, source, source + kept) }
        sides = IntArray(size).also { sides.copyInto(it, target, source, source + kept) }
        base = nextBase
    }
}
