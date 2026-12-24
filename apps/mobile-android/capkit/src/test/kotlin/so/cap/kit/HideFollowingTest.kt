package so.cap.kit

import java.awt.Color
import java.awt.Font
import java.awt.RenderingHints
import java.awt.image.BufferedImage
import java.awt.image.DataBufferByte
import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.exp
import kotlin.math.max
import kotlin.math.sin
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class HideFollowingTest {
    /** A page of contact rows drawn once at full size, looked at through a phone-sized window. */
    private class Page(seed: Int, private val chat: Boolean = false) {
        private val image =
            BufferedImage(WIDTH, ROWS * ROW, BufferedImage.TYPE_BYTE_GRAY).apply {
                val g = createGraphics()
                g.setRenderingHint(
                    RenderingHints.KEY_TEXT_ANTIALIASING,
                    RenderingHints.VALUE_TEXT_ANTIALIAS_ON,
                )
                g.color = Color.WHITE
                g.fillRect(0, 0, WIDTH, height)
                val random = java.util.Random(seed.toLong())
                for (row in 0 until ROWS) {
                    val top = row * ROW
                    if (chat) {
                        val left = if (row % 3 == 0) 60 else 330
                        g.color = Color.LIGHT_GRAY
                        g.fillRoundRect(left, top + 12, 690, 150, 60, 60)
                        g.color = Color.BLACK
                        g.font = Font(Font.SANS_SERIF, Font.PLAIN, 40)
                        g.drawString(
                            "See you at ${random.nextInt(12) + 1}, by the door",
                            left + 40,
                            top + 70,
                        )
                        continue
                    }
                    g.color = Color.BLACK
                    g.font = Font(Font.SANS_SERIF, Font.PLAIN, 46)
                    g.drawString(
                        "${NAMES[random.nextInt(NAMES.size)]} ${random.nextInt(90) + 10}",
                        180,
                        top + 80,
                    )
                    g.color = Color.GRAY
                    g.font = Font(Font.SANS_SERIF, Font.PLAIN, 36)
                    g.drawString("07700 ${900_000 + random.nextInt(99_999)}", 180, top + 135)
                    g.fillOval(50, top + 45, 90, 90)
                }
                g.dispose()
            }
        private val pixels = (image.raster.dataBuffer as DataBufferByte).data

        /** [glass] is how much of the page shows through the header. */
        fun at(time: Double, scroll: Double, glass: Double = 0.0): LumaFrame {
            val offset = scroll.toInt()
            val width = WIDTH / STEP
            val height = HEIGHT / STEP
            val luma = ByteArray(width * height)
            for (y in 0 until height) {
                for (x in 0 until width) {
                    var sum = 0
                    for (dy in 0 until STEP) {
                        for (dx in 0 until STEP) {
                            val line = y * STEP + dy
                            val page =
                                pixels[(line + offset) * WIDTH + x * STEP + dx].toInt() and 0xFF
                            val header = if ((x / 9) % 4 == 1 && line in 60..110) 40 else 235
                            sum +=
                                if (line >= HEADER) page
                                else (header + (page - header) * glass).toInt()
                        }
                    }
                    luma[y * width + x] = (sum / (STEP * STEP)).toByte()
                }
            }
            return LumaFrame(time, width, height, luma)
        }
    }

    private val page = Page(1)
    private val other = Page(2, chat = true)
    private val rate = 30.0

    private fun row(index: Int, scroll: Double) =
        HideBox(
            160.0 / WIDTH,
            (index * ROW + 95 - scroll) / HEIGHT,
            560.0 / WIDTH,
            60.0 / HEIGHT,
        )

    private fun recording(frame: (Double) -> LumaFrame) = HideFrames { from, to, backwards, each ->
        val times =
            generateSequence(0) { it + 1 }
                .map { it / rate }
                .dropWhile { it < from - 1e-9 }
                .takeWhile { it <= to + 1e-9 }
                .toList()
        for (time in if (backwards) times.reversed() else times) if (!each(frame(time))) break
    }

    private fun area(time: Double, end: Double, box: HideBox, start: Double = time) =
        HiddenArea("a", start, end, listOf(HideKey(time, box, placed = true)))

    private fun assertFollows(
        found: HiddenArea,
        range: ClosedFloatingPointRange<Double>,
        slack: Double = 3.0,
        expected: (Double) -> HideBox,
    ) {
        var worst = 0.0
        var time = range.start
        while (time <= range.endInclusive) {
            val box = found.boxAt(time)
            val want = expected(time)
            worst = max(worst, abs(box.y - want.y) * HEIGHT)
            worst = max(worst, abs(box.x - want.x) * WIDTH)
            time += 1 / rate
        }
        assertTrue("off by $worst px", worst <= slack)
    }

    private fun HiddenArea.with(followed: HidePath) = following(EditRange(start, end), followed)

    @Test
    fun aBoxStaysOnItsRowThroughSlowAndFastScrolling() = runTest {
        val scroll = { t: Double -> 900 + 850 * sin(t * PI / 2) }
        val area = area(0.0, 6.0, row(9, scroll(0.0)))

        val found = area.with(HideFollowing.follow(area, recording { page.at(it, scroll(it)) }))

        assertTrue(found.lost.toString(), found.lost.isEmpty())
        assertFollows(found, 0.0..6.0) { row(9, scroll(it).toInt().toDouble()) }
    }

    /** Rows of a list look alike, and one can pass in the time of a frame or two. */
    @Test
    fun aBoxStaysOnItsRowWhenTheListIsAlreadyMovingOrIsFlung() = runTest {
        val moving = { t: Double -> 2400 - 900 * t }
        val flung = { t: Double -> if (t < 0.3) 900.0 else 900 + 870 * (1 - exp(-(t - 0.3) * 3)) }
        for (scroll in listOf(moving, flung)) {
            val index = ((scroll(0.0) + 1100) / ROW).toInt()
            val area = area(0.0, 1.2, row(index, scroll(0.0)))

            val found = area.with(HideFollowing.follow(area, recording { page.at(it, scroll(it)) }))

            assertTrue(found.lost.toString(), found.lost.isEmpty())
            assertFollows(found, 0.0..1.2) { row(index, scroll(it).toInt().toDouble()) }
        }
    }

    @Test
    fun aRowThatLeavesThePictureIsCoveredAgainTheMomentItComesBack() = runTest {
        val scroll = { t: Double -> 2600 * (1 - kotlin.math.cos(t * PI / 3)) / 2 }
        val area = area(0.0, 6.0, row(5, 0.0))

        val found = area.with(HideFollowing.follow(area, recording { page.at(it, scroll(it)) }))

        assertTrue(found.boxAt(3.0).bottom < 0)
        assertFollows(found, 0.0..6.0, slack = 4.0) { row(5, scroll(it).toInt().toDouble()) }
    }

    /** Row 5 goes up until it is under the header, rests there for a while and comes back. */
    private fun underTheHeader(time: Double): Double {
        val rest = 5 * ROW + 95.0 - 70
        return when {
            time < 1 -> 300.0
            time < 2 -> 300 + (rest - 300) * (time - 1)
            time < 3 -> rest
            else -> rest - (rest - 300) * (time - 3)
        }
    }

    private fun LumaFrame.noisy(): LumaFrame {
        val random = java.util.Random((time * 1000).toLong())
        val grains =
            ByteArray(luma.size) {
                ((luma[it].toInt() and 0xFF) + random.nextInt(5) - 2).coerceIn(0, 255).toByte()
            }
        return LumaFrame(time, width, height, grains)
    }

    @Test
    fun aRowThatSlidesUnderAHeaderIsCoveredOnlyWhereItShows() = runTest {
        val area = area(0.0, 4.0, row(5, 300.0))
        val frames = recording { page.at(it, underTheHeader(it)).noisy() }

        val found = area.with(HideFollowing.follow(area, frames))

        assertTrue(found.lost.toString(), found.lost.isEmpty())
        for (frame in 0..120) {
            val time = frame / rate
            val hidden = row(5, underTheHeader(time).toInt().toDouble())
            val cover = found.coverOver(time, time)?.takeIf { it.visible }
            val header = HEADER.toDouble() / HEIGHT
            val showing = HideBox.of(hidden.x, max(header, hidden.y), hidden.right, hidden.bottom)
            // Below the digits there is only paper, and how much of it depends on the font.
            val paper = page.at(time, underTheHeader(time)).isBlank(showing)
            if (hidden.bottom > header && !(cover == null && paper)) {
                assertTrue("$time: $showing by $cover", cover!!.covers(showing, 3.0 / HEIGHT))
                assertTrue("$time: $cover", cover.y > header - 14.0 / HEIGHT)
            } else assertNull("$time", cover)
        }
    }

    private fun LumaFrame.isBlank(box: HideBox): Boolean =
        ((box.y * height).toInt() until (box.bottom * height).toInt()).all { row ->
            ((box.x * width).toInt() until (box.right * width).toInt()).all { column ->
                (luma[row * width + column].toInt() and 0xFF) == 255
            }
        }

    @Test
    fun aRowThatStillShowsThroughAHeaderStaysCovered() = runTest {
        val area = area(0.0, 4.0, row(5, 300.0))
        val frames = recording { page.at(it, underTheHeader(it), glass = 0.12).noisy() }

        val found = area.with(HideFollowing.follow(area, frames))

        val number = { time: Double ->
            row(5, underTheHeader(time).toInt().toDouble()).let {
                HideBox(180.0 / WIDTH, it.y + 14.0 / HEIGHT, 290.0 / WIDTH, 26.0 / HEIGHT)
            }
        }
        for (frame in 0..120) {
            val time = frame / rate
            val cover = found.coverOver(time, time)
            val reported = found.lost.any { time in it.start - 0.1..it.end + 0.1 }
            assertTrue("$time", reported || cover!!.covers(number(time), 3.0 / HEIGHT))
        }
    }

    @Test
    fun aBoxOnAFixedHeaderDoesNotScrollWithThePage() = runTest {
        val area = area(0.0, 3.0, HideBox(0.1, 40.0 / HEIGHT, 0.5, 90.0 / HEIGHT))

        val found = area.with(HideFollowing.follow(area, recording { page.at(it, it * 700) }))

        assertFollows(found, 0.0..3.0, slack = 1.0) { area.keys.single().box }
    }

    @Test
    fun anotherScreenKeepsTheLastPlaceCoveredAndIsReportedUntilTheRowIsBack() = runTest {
        val frames = recording { if (it in 1.0..3.0) other.at(it, 1111.0) else page.at(it, 300.0) }
        val area = area(0.0, 4.0, row(6, 300.0))

        val found = area.with(HideFollowing.follow(area, frames))

        assertFollows(found, 0.0..4.0, slack = 1.0) { row(6, 300.0) }
        val lost = found.lost.single()
        assertEquals(1.0, lost.start, 0.05)
        assertEquals(3.0, lost.end, 0.05)
    }

    @Test
    fun aRowThatIsSomewhereElseWhenItComesBackIsFoundThere() = runTest {
        val frames = recording {
            if (it in 1.0..2.0) other.at(it, 1111.0)
            else page.at(it, if (it < 1.5) 300.0 else 760.0)
        }
        val area = area(0.0, 4.0, row(7, 300.0))

        val found = area.with(HideFollowing.follow(area, frames))

        assertFollows(found, 2.1..4.0, slack = 2.0) { row(7, 760.0) }
        val justBefore = found.boxAt(1.95)
        assertTrue(justBefore.covers(row(7, 300.0), 0.002))
        assertTrue(justBefore.covers(row(7, 760.0), 0.002))
    }

    @Test
    fun aHandPlacedFixIsKeptAndTheDoubtBeforeItStaysCovered() = runTest {
        val frames = recording { if (it < 2.0) page.at(it, 300.0) else other.at(it, 0.0) }
        val placed = area(0.0, 4.0, row(6, 300.0)).placing(3.0, row(3, 0.0))

        val found = placed.with(HideFollowing.follow(placed, frames))

        assertFollows(found, 0.0..1.9, slack = 1.0) { row(6, 300.0) }
        assertFollows(found, 2.1..4.0, slack = 1.0) { row(3, 0.0) }
        assertEquals(2, found.placedKeys.size)
    }

    @Test
    fun itSaysHowLongTheSameThingWasOnScreenBeforeItWasHidden() = runTest {
        val scroll = { t: Double -> 200 + t * 220 }
        val frames = recording { if (it < 1.0) other.at(it, 0.0) else page.at(it, scroll(it)) }
        val area = area(3.0, 4.0, row(9, scroll(3.0)))

        val earlier = HideFollowing.earlier(area, frames)

        assertNotNull(earlier)
        assertEquals(1.0, earlier!!.from, 0.1)
        val shown = area.copy(start = earlier.from, keys = earlier.keys + area.keys)
        assertFollows(shown, 1.1..3.0) { row(9, scroll(it).toInt().toDouble()) }
    }

    @Test
    fun aThingThatJustAppearedHasNothingEarlierToHide() = runTest {
        val frames = recording { if (it < 2.0) other.at(it, 0.0) else page.at(it, 300.0) }
        val area = area(2.0, 3.0, row(6, 300.0))

        assertNull(HideFollowing.earlier(area, frames))
    }

    @Test
    fun aPageThatFadesInIsHiddenFromItsFirstFaintFrame() = runTest {
        val opening = { time: Double -> ((time - 1.0) / 0.3).coerceIn(0.0, 1.0) }
        val frames = recording { page.at(it, 300.0).faded(opening(it)) }
        val area = area(1.4, 2.0, row(6, 300.0))

        val earlier = HideFollowing.earlier(area, frames)

        assertNotNull(earlier)
        assertTrue("from ${earlier!!.from}", earlier.from in 1.0..1.0 + 1.5 / rate)
    }

    @Test
    fun aPageThatFadesAndSlidesAwayStaysHiddenUntilItIsGone() = runTest {
        val away = { time: Double -> ((time - 1.5) / 0.3).coerceIn(0.0, 1.0) }
        val scroll = { time: Double -> 300 + away(time) * 120 }
        val frames = recording { page.at(it, scroll(it)).faded(1 - away(it)) }
        val area = area(1.0, 2.5, row(6, 300.0))

        val found = area.with(HideFollowing.follow(area, frames))

        for (index in 30..53) {
            val time = index / rate
            val there = row(6, scroll(time).toInt().toDouble())
            val cover = found.coverOver(time, time)
            assertTrue("at $time", cover != null && cover.covers(there, 2.0 / HEIGHT))
        }
    }

    @Test
    fun aPageThatIsSweptAwayInAFewFramesTakesTheCoverWithIt() = runTest {
        val width = WIDTH / STEP
        for (speed in listOf(24, 40, 70, 100)) {
            val by = { time: Double -> (speed * ((time - 1) * rate)).toInt().coerceIn(0, width) }
            val frames = recording {
                page.at(it, 300.0).swept(by(it), 0..HEIGHT, other.at(it, 700.0))
            }
            val area = area(0.5, 2.0, row(6, 300.0))

            val found = area.with(HideFollowing.follow(area, frames))

            for (index in 15..45) {
                val time = index / rate
                val there = row(6, 300.0).let { it.copy(x = it.x - by(time).toDouble() / width) }
                if (there.right <= 0) continue
                val seen = HideBox.of(max(0.0, there.x), there.y, there.right, there.bottom)
                val cover = checkNotNull(found.coverOver(time, time))
                assertTrue("$speed: $seen at $time under $cover", cover.covers(seen, 0.008))
            }
        }
    }

    /** What is left of the picture on a plain page while it opens or closes. */
    private fun LumaFrame.faded(amount: Double) =
        LumaFrame(
            time,
            width,
            height,
            ByteArray(luma.size) {
                (235 + ((luma[it].toInt() and 0xFF) - 235) * amount).toInt().toByte()
            },
        )

    @Test
    fun startingBeforeTheBoxWasDrawnFollowsBackwards() = runTest {
        val scroll = { t: Double -> 1200 - t * 300 }
        val area = area(2.0, 3.0, row(8, scroll(2.0)), start = 0.5)

        val found = area.with(HideFollowing.follow(area, recording { page.at(it, scroll(it)) }))

        assertFollows(found, 0.5..3.0) { row(8, scroll(it).toInt().toDouble()) }
    }

    /**
     * What a pinch does to the picture: everything [scale] times as large, away from the middle.
     */
    private fun LumaFrame.pinched(scale: Double): LumaFrame {
        val luma =
            ByteArray(luma.size) { index ->
                val x =
                    ((index % width - width / 2) / scale + width / 2).coerceIn(0.0, width - 1.001)
                val y =
                    ((index / width - height / 2) / scale + height / 2).coerceIn(
                        0.0,
                        height - 1.001,
                    )
                val left = x.toInt()
                val top = y.toInt()
                fun at(column: Int, row: Int) = this.luma[row * width + column].toInt() and 0xFF
                val upper = at(left, top) * (1 - x + left) + at(left + 1, top) * (x - left)
                val lower = at(left, top + 1) * (1 - x + left) + at(left + 1, top + 1) * (x - left)
                (upper * (1 - y + top) + lower * (y - top)).toInt().toByte()
            }
        return LumaFrame(time, width, height, luma)
    }

    private fun HideBox.pinched(scale: Double) =
        HideBox(
            0.5 + (x - 0.5) * scale,
            0.5 + (y - 0.5) * scale,
            width * scale,
            height * scale,
        )

    @Test
    fun aPinchMakesTheBoxLargerWithWhatItHides() = runTest {
        for (largest in listOf(1.1, 1.3, 2.0, 0.6)) {
            val scale = { t: Double -> 1 + (largest - 1) * ((t - 1) / 0.6).coerceIn(0.0, 1.0) }
            val area = area(0.0, 3.0, row(8, 300.0))

            val found =
                area.with(
                    HideFollowing.follow(
                        area,
                        recording { page.at(it, 300.0).pinched(scale(it)) },
                    )
                )

            val number = row(8, 300.0).let { it.copy(x = 180.0 / WIDTH, width = 290.0 / WIDTH) }
            for (frame in 0..90) {
                val time = frame / rate
                val covered = found.boxAt(time).covers(number.pinched(scale(time)), 0.004)
                val reported = found.lost.any { time in it.start - 0.1..it.end + 0.1 }
                assertTrue("uncovered at $time, $largest times as large", covered || reported)
            }
            if (largest > 1) assertTrue("$largest: ${found.lost}", found.lost.isEmpty())
        }
    }

    /** Rows [band] pushed [by] pixels to the left, with [next] coming in from the right. */
    private fun LumaFrame.swept(by: Int, band: IntRange, next: LumaFrame): LumaFrame {
        val luma =
            ByteArray(luma.size) { index ->
                val x = index % width + if (index / width in band) by else 0
                val row = index / width * width
                if (x < width) this.luma[row + x] else next.luma[row + (x - width) % width]
            }
        return LumaFrame(time, width, height, luma)
    }

    @Test
    fun somethingSweptSidewaysIsCoveredOrReported() = runTest {
        val width = WIDTH / STEP
        val bands = listOf(0..HEIGHT, 300..350)
        for ((band, speed) in
            bands.flatMap { band -> listOf(1, 2, 4, 8, 20, 60).map { band to it } }) {
            val by = { t: Double -> (speed * ((t - 1) * rate)).toInt().coerceIn(0, width) }
            val area = area(0.0, 3.0, row(8, 300.0))
            val frames = recording {
                page.at(it, 300.0).swept(by(it), band, other.at(it, 700.0))
            }

            val found = area.with(HideFollowing.follow(area, frames))

            val number = row(8, 300.0).let { it.copy(x = 180.0 / WIDTH, width = 290.0 / WIDTH) }
            for (frame in 0..90) {
                val time = frame / rate
                val right = number.right - by(time).toDouble() / width
                val shown =
                    HideBox.of(max(0.0, right - number.width), number.y, right, number.bottom)
                val covered = right < 0.02 || found.boxAt(time).covers(shown, 0.008)
                val reported = found.lost.any { time in it.start - 0.1..it.end + 0.1 }
                assertTrue("uncovered at $time, $speed px a frame", covered || reported)
            }
        }
    }

    @Test
    fun aStillRecordingNeedsOnlyAFewKeys() = runTest {
        val area = area(0.0, 6.0, row(6, 300.0))
        val path = HideFollowing.follow(area, recording { page.at(it, 300.0) })

        assertTrue("${path.keys.size} keys", path.keys.size <= 3)
    }

    @Test
    fun textLinesAreFoundAndABoxSnapsToTheLineItWasDrawnAround() {
        val lines = TextLines.find(page.at(0.0, 300.0))
        val number = row(5, 300.0)
        val line = HideSnapping.line(0.35, number.y + number.height / 2, lines, 0.0)

        assertNotNull(line)
        assertEquals(180.0, line!!.x * WIDTH, 25.0)
        val rough =
            HideBox.of(line.x - 0.02, line.y + 0.004, line.right + 0.02, line.bottom + 0.005)
        val snapped = HideSnapping.snap(rough, lines, 0.03, 0.015)
        assertEquals(line.x, snapped.x, 1e-9)
        assertEquals(line.y, snapped.y, 1e-9)
        assertEquals(line.right, snapped.right, 1e-9)
        assertEquals(line.bottom, snapped.bottom, 1e-9)
    }

    @Test
    fun aPictureOnItsSideHasItsLinesFoundAtTheSameSize() {
        val page = page.at(0.0, 300.0)
        val wide =
            LumaFrame(
                0.0,
                page.width * 2,
                page.width,
                ByteArray(page.width * page.width * 2) { index ->
                    val x = index % (page.width * 2)
                    val y = index / (page.width * 2)
                    if (x < page.width) page.luma[(y + 100) * page.width + x] else -1
                },
            )

        assertTrue(TextLines.find(wide).size >= 6)
    }

    @Test
    fun aBoxNearTheSideOfThePictureSnapsToIt() {
        val snapped = HideSnapping.snap(HideBox.of(0.01, 0.5, 0.985, 0.6), emptyList(), 0.03, 0.015)
        assertEquals(HideBox.of(0.0, 0.5, 1.0, 0.6), snapped)
        val moved =
            HideSnapping.snap(
                HideBox.of(0.01, 0.5, 0.5, 0.6),
                emptyList(),
                0.03,
                0.015,
                moving = true,
            )
        assertEquals(0.0, moved.x, 1e-9)
        assertEquals(0.49, moved.width, 1e-9)
    }

    private companion object {
        const val WIDTH = 1080
        const val HEIGHT = 2400
        const val STEP = 4
        const val ROW = 190
        const val ROWS = 40
        const val HEADER = 200
        val NAMES =
            listOf("Priya", "Tom", "Beatriz", "Oluwaseun", "Mei", "Jack", "Zofia", "Hamza", "Ines")
    }
}
