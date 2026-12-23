package so.cap.kit

import kotlin.math.abs
import kotlin.math.ceil
import kotlin.math.floor
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt
import kotlin.random.Random

class PictureScanner(val width: Int, val height: Int) {
    private val step = max(1, ceil(min(width, height) / DETAIL).toInt())
    private val columns = (width + step - 1) / step
    private val rows = (height + step - 1) / step
    private val cell = step * max(1, ceil(min(width, height) * COVER_SHARE / step).toInt())
    private val cellColumns = (width + cell - 1) / cell
    private val cellRows = (height + cell - 1) / cell
    private val luma = ByteArray(columns * rows)
    private val red = IntArray(columns)
    private val green = IntArray(columns)
    private val blue = IntArray(columns)
    private val cells = LongArray(cellColumns * cellRows * 4)
    private val bins = IntArray(BINS * 4)
    private var row = 0

    fun add(pixels: IntArray, count: Int) {
        for (line in 0 until count) {
            if (row >= height) return
            var index = line * width
            var column = 0
            while (column < columns) {
                val end = min(index + step, (line + 1) * width)
                var r = 0
                var g = 0
                var b = 0
                while (index < end) {
                    val pixel = pixels[index++]
                    r += pixel shr 16 and 0xFF
                    g += pixel shr 8 and 0xFF
                    b += pixel and 0xFF
                }
                red[column] += r
                green[column] += g
                blue[column] += b
                column++
            }
            row++
            if (row % step == 0 || row == height) flush()
        }
    }

    private fun flush() {
        val block = (row - 1) / step
        val tall = row - block * step
        val cellRow = block * step / cell
        for (column in 0 until columns) {
            val wide = min(step, width - column * step)
            val count = wide * tall
            val r = red[column] / count
            val g = green[column] / count
            val b = blue[column] / count
            luma[block * columns + column] = ((r * 54 + g * 183 + b * 19) shr 8).toByte()
            val at = (cellRow * cellColumns + column * step / cell) * 4
            cells[at] += red[column].toLong()
            cells[at + 1] += green[column].toLong()
            cells[at + 2] += blue[column].toLong()
            cells[at + 3] += count.toLong()
            val bin = ((r shr 4) * 256 + (g shr 4) * 16 + (b shr 4)) * 4
            bins[bin] += r
            bins[bin + 1] += g
            bins[bin + 2] += b
            bins[bin + 3]++
            red[column] = 0
            green[column] = 0
            blue[column] = 0
        }
    }

    fun finish(): PictureMap =
        PictureMap(width, height, step, columns, rows, luma, cell, averages(), palette())

    private fun averages(): IntArray =
        IntArray(cellColumns * cellRows) {
            val count = max(1L, cells[it * 4 + 3])
            Rgb(
                    (cells[it * 4] / count).toInt(),
                    (cells[it * 4 + 1] / count).toInt(),
                    (cells[it * 4 + 2] / count).toInt(),
                )
                .argb
        }

    private fun palette(): List<PictureColour> {
        val total = max(1, rows * columns).toDouble()
        val found = mutableListOf<PictureColour>()
        val common = (0 until BINS).filter { bins[it * 4 + 3] > 0 }
        for (bin in common.sortedByDescending { bins[it * 4 + 3] }.take(PALETTE_BINS)) {
            val count = bins[bin * 4 + 3]
            val colour =
                Rgb(bins[bin * 4] / count, bins[bin * 4 + 1] / count, bins[bin * 4 + 2] / count)
            val share = count / total
            val near = found.indexOfFirst { it.colour.distance(colour) < SAME_COLOUR }
            if (near < 0) found += PictureColour(colour, share)
            else found[near] = found[near].copy(share = found[near].share + share)
        }
        return found.sortedByDescending { it.share }
    }

    private companion object {
        const val DETAIL = 540.0
        const val COVER_SHARE = 0.09
        const val BINS = 4096
        const val PALETTE_BINS = 96
        const val SAME_COLOUR = 40
    }
}

data class PictureColour(val colour: Rgb, val share: Double)

fun Rgb.distance(other: Rgb): Int =
    max(abs(red - other.red), max(abs(green - other.green), abs(blue - other.blue)))

class Cover(val width: Int, val height: Int, val pixels: IntArray, val scale: Double)

class PictureMap(
    val width: Int,
    val height: Int,
    val step: Int,
    val columns: Int,
    val rows: Int,
    private val luma: ByteArray,
    val coverCell: Int,
    private val averages: IntArray,
    val palette: List<PictureColour>,
) {
    private val cellColumns = (width + coverCell - 1) / coverCell
    private val cellRows = averages.size / cellColumns

    fun luma(column: Int, row: Int): Int =
        luma[row.coerceIn(0, rows - 1) * columns + column.coerceIn(0, columns - 1)].toInt() and 0xFF

    fun brightness(box: ScreenshotRect): Double {
        val left = (box.x / step).toInt().coerceIn(0, columns - 1)
        val right = (box.right / step).toInt().coerceIn(left, columns - 1)
        val top = (box.y / step).toInt().coerceIn(0, rows - 1)
        val bottom = (box.bottom / step).toInt().coerceIn(top, rows - 1)
        val counts = IntArray(256)
        for (row in top..bottom) for (column in left..right) counts[luma(column, row)]++
        return median(counts, (bottom - top + 1) * (right - left + 1)) / 255.0
    }

    private fun median(counts: IntArray, total: Int): Int {
        var seen = 0
        for (value in counts.indices) {
            seen += counts[value]
            if (seen * 2 >= total) return value
        }
        return 0
    }

    // What is under a cover is only ever read as averages of areas 9% of the short side wide,
    // rounded to 16 levels after noise that is made on opening and never saved. A finer grid lets
    // short text be found again by drawing candidates and comparing averages.
    private fun hidden(random: Random): IntArray =
        IntArray(averages.size) {
            val pixel = averages[it]
            val noise = random.nextInt(-NOISE, NOISE + 1)
            fun level(shift: Int): Int {
                val noisy = (pixel shr shift and 0xFF) + noise
                return (noisy / LEVEL.toDouble()).roundToInt().coerceIn(0, 255 / LEVEL) * LEVEL
            }
            Rgb(level(16), level(8), level(0)).argb
        }

    fun covers(random: Random): Map<MaskType, Cover> {
        val base = hidden(random)
        return mapOf(MaskType.BLUR to blur(base), MaskType.PIXELATE to mosaic(base, random))
    }

    private fun base(base: IntArray, column: Int, row: Int, shift: Int): Int =
        base[row.coerceIn(0, cellRows - 1) * cellColumns + column.coerceIn(0, cellColumns - 1)] shr
            shift and
            0xFF

    private fun blur(base: IntArray): Cover {
        val wide = cellColumns * BLUR_PARTS
        val tall = cellRows * BLUR_PARTS
        val weights =
            Array(BLUR_PARTS) {
                val t = ((it + 0.5) / BLUR_PARTS + 0.5) % 1.0
                spline(t)
            }
        val pixels = IntArray(wide * tall)
        for (y in 0 until tall) for (x in 0 until wide) {
            val left = floor((x + 0.5) / BLUR_PARTS - 0.5).toInt() - 1
            val top = floor((y + 0.5) / BLUR_PARTS - 0.5).toInt() - 1
            val across = weights[x % BLUR_PARTS]
            val down = weights[y % BLUR_PARTS]
            fun channel(shift: Int): Int {
                var sum = 0.0
                for (j in 0..3) for (i in 0..3) {
                    sum += across[i] * down[j] * base(base, left + i, top + j, shift)
                }
                return sum.roundToInt().coerceIn(0, 255)
            }
            pixels[y * wide + x] = Rgb(channel(16), channel(8), channel(0)).argb
        }
        return Cover(wide, tall, pixels, coverCell.toDouble() / BLUR_PARTS)
    }

    private fun spline(t: Double): DoubleArray {
        val u = 1 - t
        return doubleArrayOf(
            u * u * u / 6,
            (3 * t * t * t - 6 * t * t + 4) / 6,
            (3 * u * u * u - 6 * u * u + 4) / 6,
            t * t * t / 6,
        )
    }

    private fun mosaic(base: IntArray, random: Random): Cover {
        val wide = cellColumns * MOSAIC_PARTS
        val tall = cellRows * MOSAIC_PARTS
        val pixels =
            IntArray(wide * tall) {
                val x = (it % wide + 0.5) / MOSAIC_PARTS - 0.5
                val y = (it / wide + 0.5) / MOSAIC_PARTS - 0.5
                val left = floor(x).toInt()
                val top = floor(y).toInt()
                val across = x - left
                val down = y - top
                val grain = random.nextInt(-GRAIN, GRAIN + 1)
                fun channel(shift: Int): Int {
                    val above =
                        base(base, left, top, shift) * (1 - across) +
                            base(base, left + 1, top, shift) * across
                    val below =
                        base(base, left, top + 1, shift) * (1 - across) +
                            base(base, left + 1, top + 1, shift) * across
                    return (above * (1 - down) + below * down + grain).roundToInt().coerceIn(0, 255)
                }
                Rgb(channel(16), channel(8), channel(0)).argb
            }
        return Cover(wide, tall, pixels, coverCell.toDouble() / MOSAIC_PARTS)
    }

    fun edges(box: ScreenshotRect, near: AnnotationPoint, reach: Double): SnapLines {
        val top = (box.y / step).toInt().coerceIn(0, rows - 1)
        val bottom = (box.bottom / step).toInt().coerceIn(top, rows - 1)
        val left = (box.x / step).toInt().coerceIn(0, columns - 1)
        val right = (box.right / step).toInt().coerceIn(left, columns - 1)
        val span = max(1, ceil(reach / step).toInt())
        val vertical =
            strongest((near.x / step).roundToInt(), span, columns, bottom - top) { at, along ->
                abs(luma(at, top + along) - luma(at - 1, top + along))
            }
        val horizontal =
            strongest((near.y / step).roundToInt(), span, rows, right - left) { at, along ->
                abs(luma(left + along, at) - luma(left + along, at - 1))
            }
        return SnapLines(
            listOfNotNull(vertical?.let { min(width.toDouble(), it * step.toDouble()) }),
            listOfNotNull(horizontal?.let { min(height.toDouble(), it * step.toDouble()) }),
        )
    }

    private inline fun strongest(
        centre: Int,
        span: Int,
        size: Int,
        length: Int,
        change: (Int, Int) -> Int,
    ): Int? {
        if (length < MIN_EDGE) return null
        val stride = max(1, length / EDGE_SAMPLES)
        var best: Int? = null
        var most = 0
        var needed = 0
        for (at in max(1, centre - span)..min(size - 1, centre + span)) {
            var changed = 0
            var samples = 0
            var along = 0
            while (along <= length) {
                if (change(at, along) >= EDGE_CHANGE) changed++
                samples++
                along += stride
            }
            if (changed > most) {
                most = changed
                needed = (samples * EDGE_SHARE).toInt()
                best = at
            }
        }
        return best.takeIf { most > needed }
    }

    fun textLine(from: Double, to: Double, y: Double): ScreenshotRect? {
        val reach = (min(width, height) * TEXT_MARGIN / step).toInt()
        val left = ((min(from, to) / step).toInt() - reach).coerceIn(0, columns - 1)
        val right = ((max(from, to) / step).toInt() + reach).coerceIn(left, columns - 1)
        val limit = (min(width, height) * TEXT_HEIGHT / step).toInt()
        val middle = (y / step).toInt().coerceIn(0, rows - 1)
        val first = max(0, middle - limit)
        val last = min(rows - 1, middle + limit)
        val counts = IntArray(256)
        for (row in first..last) for (column in left..right) counts[luma(column, row)]++
        val paper = counts.indices.maxBy { counts[it] }
        fun ink(row: Int): Boolean {
            var found = 0
            for (column in left..right) if (abs(luma(column, row) - paper) > INK) found++
            return found > 0 && found < (right - left + 1) * FULL_ROW
        }
        val nearest =
            (0..limit / 2)
                .asSequence()
                .flatMap { sequenceOf(middle - it, middle + it) }
                .firstOrNull { it in first..last && ink(it) } ?: return null
        val gap = max(1, (min(width, height) * TEXT_GAP / step).roundToInt())
        fun reachFrom(direction: Int): Int {
            var edge = nearest
            var blank = 0
            var row = nearest + direction
            while (row in first..last && blank < gap) {
                if (ink(row)) {
                    edge = row
                    blank = 0
                } else blank++
                row += direction
            }
            return edge
        }
        val top = reachFrom(-1)
        val bottom = reachFrom(1)
        val tall = bottom - top + 1
        if (tall > limit || tall * step < MIN_TEXT) return null
        val pad = tall * TEXT_PAD
        return ScreenshotRect(
            min(from, to),
            (top - pad) * step,
            abs(to - from),
            (tall + 2 * pad) * step,
        )
    }

    fun textRun(point: AnnotationPoint): ScreenshotRect? {
        val reach = min(width, height) * TEXT_REACH
        val line = textLine(point.x - reach, point.x + reach, point.y) ?: return null
        if (point.y !in line.y..line.bottom) return null
        val top = (line.y / step).toInt().coerceIn(0, rows - 1)
        val bottom = (line.bottom / step).toInt().coerceIn(top, rows - 1)
        val paper = luma((point.x / step).toInt(), top)
        fun ink(column: Int): Boolean = (top..bottom).any { abs(luma(column, it) - paper) > INK }
        val gap = max(2, ((bottom - top) * WORD_GAP).roundToInt())
        val middle = (point.x / step).toInt().coerceIn(0, columns - 1)
        val start =
            (0..gap)
                .asSequence()
                .flatMap { sequenceOf(middle - it, middle + it) }
                .firstOrNull { it in 0 until columns && ink(it) } ?: return null
        fun reachFrom(direction: Int): Int {
            var edge = start
            var blank = 0
            var column = start + direction
            while (column in 0 until columns && blank < gap) {
                if (ink(column)) {
                    edge = column
                    blank = 0
                } else blank++
                column += direction
            }
            return edge
        }
        val pad = (bottom - top) * TEXT_PAD
        val left = max(0.0, reachFrom(-1) - pad)
        val right = min(columns.toDouble(), reachFrom(1) + 1 + pad)
        return ScreenshotRect(left * step, line.y, (right - left) * step, line.height)
    }

    val statusBarBottom: Int?
        get() {
            if (height < width * PHONE) return null
            val limit = min(rows - 1, (columns * BAR_LIMIT).toInt())
            val paper = luma(columns / 2, 0)
            var first = -1
            var last = -1
            var leading = false
            var trailing = false
            for (row in 0..limit) {
                var ink = false
                for (column in 0 until columns) {
                    if (abs(luma(column, row) - paper) <= INK) continue
                    ink = true
                    val across = column.toDouble() / columns
                    if (across in 0.42..0.58) return null
                    if (across < 0.42) leading = true else trailing = true
                }
                if (ink) {
                    if (first < 0) first = row
                    last = row
                } else if (last >= 0 && row - last > columns * BAR_GAP) break
            }
            if (first <= 0 || !leading || !trailing || last >= limit) return null
            val bottom = first + last + 1
            return (bottom * step).takeIf {
                bottom < columns * BAR_LIMIT && bottom > columns * BAR_LEAST
            }
        }

    val navigationBarTop: Int?
        get() = if (height < width * PHONE) null else gestureHandleTop() ?: buttonBarTop()

    private fun gestureHandleTop(): Int? {
        val limit = (columns * HANDLE_REACH).toInt()
        val middle = columns / 2
        var first = -1
        var last = -1
        for (up in 1..limit) {
            val row = rows - up
            val colour = luma(middle, row)
            val side = luma(columns / 10, row)
            var left = middle
            while (left > 0 && abs(luma(left - 1, row) - colour) <= SAME) left--
            var right = middle
            while (right < columns - 1 && abs(luma(right + 1, row) - colour) <= SAME) right++
            val span = (right - left + 1).toDouble() / columns
            val even = abs((left + right) / 2.0 - middle) <= columns * 0.015
            val handle =
                abs(colour - side) > INK &&
                    abs(side - luma(columns * 9 / 10, row)) <= INK &&
                    even &&
                    span in HANDLE_WIDTH
            if (handle) {
                if (first < 0) first = row
                last = row
            } else if (first >= 0) break
        }
        if (first < 0 || first - last + 1 > columns * HANDLE_HEIGHT || first == rows - 1)
            return null
        val below = rows - (first + last + 1) / 2.0
        return ((rows - 2 * below) * step).roundToInt()
    }

    private fun buttonBarTop(): Int? {
        val limit = (columns * BUTTONS_REACH).toInt()
        val paper = luma(0, rows - 1)
        val inked = BooleanArray(columns)
        var first = -1
        var last = -1
        for (up in 1..limit) {
            val row = rows - up
            for (column in 0 until columns) {
                if (abs(luma(column, row) - paper) <= INK) continue
                inked[column] = true
                if (first < 0) first = row
                last = row
            }
        }
        if (first < 0) return null
        val clusters = mutableListOf<IntRange>()
        for (column in 0 until columns) {
            if (!inked[column]) continue
            val current = clusters.lastOrNull()
            if (current != null && column - current.last <= columns * 0.02) {
                clusters[clusters.lastIndex] = current.first..column
            } else clusters += column..column
        }
        if (clusters.size != 3 || clusters.any { it.last - it.first > columns * 0.09 }) return null
        val (left, middle, right) = clusters.map { (it.first + it.last) / 2.0 / columns }
        if (abs(middle - 0.5) > 0.02 || abs(left + right - 1) > 0.04 || left > 0.32) return null
        val below = rows - (first + last + 1) / 2.0
        return ((rows - 2 * below) * step).roundToInt()
    }

    fun evenBorders(within: ScreenshotRect): ScreenshotRect? {
        val left = ceil(within.x / step).toInt()
        val top = ceil(within.y / step).toInt()
        val right = floor(within.right / step).toInt() - 1
        val bottom = floor(within.bottom / step).toInt() - 1
        if (right - left < 8 || bottom - top < 8) return null
        val paper = luma(left, top)
        if (
            listOf(luma(right, top), luma(left, bottom), luma(right, bottom)).any {
                abs(it - paper) > SAME
            }
        )
            return null
        fun plainRow(row: Int): Boolean = (left..right).all { abs(luma(it, row) - paper) <= SAME }
        fun plainColumn(column: Int): Boolean =
            (top..bottom).all { abs(luma(column, it) - paper) <= SAME }
        val first = (top..bottom).firstOrNull { !plainRow(it) } ?: return null
        val last = (top..bottom).last { !plainRow(it) }
        val start = (left..right).first { !plainColumn(it) }
        val end = (left..right).last { !plainColumn(it) }
        val margins = listOf(first - top, bottom - last, start - left, right - end)
        val least = margins.min()
        if (least * step < min(width, height) * EVEN_LEAST) return null
        if (margins.max() - least < max(2.0, columns * EVEN_DIFFERENCE)) return null
        return ScreenshotRect(
            (start - least).toDouble() * step,
            (first - least).toDouble() * step,
            (end - start + 1 + 2 * least).toDouble() * step,
            (last - first + 1 + 2 * least).toDouble() * step,
        )
    }

    private companion object {
        const val NOISE = 9
        const val LEVEL = 17
        const val GRAIN = 11
        const val BLUR_PARTS = 4
        const val MOSAIC_PARTS = 3
        const val EDGE_CHANGE = 9
        const val EDGE_SHARE = 0.72
        const val EDGE_SAMPLES = 160
        const val MIN_EDGE = 8
        const val INK = 26
        const val SAME = 8
        const val FULL_ROW = 0.92
        const val TEXT_MARGIN = 0.02
        const val TEXT_HEIGHT = 0.12
        const val TEXT_REACH = 0.05
        const val WORD_GAP = 0.75
        const val TEXT_GAP = 0.0055
        const val TEXT_PAD = 0.2
        const val MIN_TEXT = 8
        const val PHONE = 1.6
        const val BAR_LIMIT = 0.13
        const val BAR_LEAST = 0.035
        const val BAR_GAP = 0.012
        const val HANDLE_REACH = 0.09
        const val HANDLE_HEIGHT = 0.03
        val HANDLE_WIDTH = 0.14..0.45
        const val BUTTONS_REACH = 0.115
        const val EVEN_LEAST = 0.012
        const val EVEN_DIFFERENCE = 0.02
    }
}
