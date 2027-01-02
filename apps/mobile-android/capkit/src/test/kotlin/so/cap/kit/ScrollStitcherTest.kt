package so.cap.kit

import kotlin.math.min
import kotlin.math.sin
import kotlin.random.Random
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

private const val WIDTH = 360
private const val HEIGHT = 780
private const val CONTROL = 130
private const val USABLE = HEIGHT - CONTROL

private class Picture(val width: Int, val height: Int, fill: Int = WHITE) {
    val pixels = IntArray(width * height) { fill }

    fun box(left: Int, top: Int, w: Int, h: Int, colour: Int) {
        for (y in maxOf(0, top) until min(height, top + h)) {
            for (x in maxOf(0, left) until min(width, left + w)) pixels[y * width + x] = colour
        }
    }

    /** A line of marks as varied as text, from [seed]. */
    fun line(left: Int, top: Int, w: Int, size: Int, seed: Int, colour: Int = INK) {
        val random = Random(seed)
        var x = left
        while (x < left + w) {
            val glyph = 2 + random.nextInt(size / 2)
            if (random.nextInt(6) > 0) {
                box(x, top + random.nextInt(size / 3), 2, size * 2 / 3, colour)
                box(x, top + random.nextInt(size), glyph, 2, colour)
            }
            x += glyph + 2
        }
    }

    fun copy(from: Picture, fromTop: Int, top: Int, rows: Int) {
        for (row in 0 until rows) {
            val source = fromTop + row
            val target = top + row
            if (source !in 0 until from.height || target !in 0 until height) continue
            from.pixels.copyInto(pixels, target * width, source * width, (source + 1) * width)
        }
    }

    fun row(row: Int): List<Int> = pixels.asList().subList(row * width, (row + 1) * width)

    companion object {
        const val WHITE = -1
        const val INK = -0xF3F3F6
        const val GREY = -0x111112
    }
}

private fun article(height: Int, seed: Int = 1): Picture {
    val page = Picture(WIDTH, height)
    val random = Random(seed)
    var y = 12
    var n = 0
    while (y < height) {
        when (random.nextInt(9)) {
            0 -> {
                page.line(16, y, 240, 22, seed * 7919 + n++)
                y += 44
            }
            1 -> {
                for (row in 0 until 150) {
                    for (x in 16 until WIDTH - 16) {
                        if (y + row < height) {
                            val shade = (128 + 100 * sin((x + n * 31) / 17.0 + row / 9.0)).toInt()
                            page.pixels[(y + row) * WIDTH + x] =
                                -0x1000000 or shade or (row shl 8) or (n * 40 % 255 shl 16)
                        }
                    }
                }
                n++
                y += 170
            }
            else -> {
                page.line(16, y, 200 + random.nextInt(120), 11, seed * 7919 + n++)
                y += if (random.nextInt(4) == 0) 34 else 18
            }
        }
    }
    return page
}

/** A phone showing [page], with whatever the app and Cap put over it. */
private class Phone(
    val page: Picture,
    val usable: Int = USABLE,
    val decorate: Picture.(offset: Int, tick: Int) -> Unit = { _, _ -> },
) {
    val stitcher = ScrollStitcher(usable)
    val outcomes = mutableListOf<StitchStep.Outcome>()
    private val result = mutableMapOf<Int, List<Int>>()
    private var tick = 0

    fun screen(offset: Int, control: Boolean): Picture {
        val screen = Picture(WIDTH, HEIGHT)
        screen.copy(page, offset, 0, HEIGHT)
        screen.decorate(offset, tick++)
        if (control) {
            screen.box(8, usable, WIDTH - 16, CONTROL - 8, Picture.GREY)
            screen.line(20, usable + 20, 200, 14, tick)
        }
        return screen
    }

    fun show(offset: Int) = accept(screen(offset, control = true), stitcher::add)

    fun show(picture: Picture) = accept(picture, stitcher::add)

    fun settle() {
        stitcher.settle()?.let { step -> store(step, checkNotNull(last)) }
    }

    fun scroll(from: Int, to: Int, step: Int) {
        var at = from
        val direction = if (to > from) step else -step
        while (at != to) {
            at = if (step >= kotlin.math.abs(to - at)) to else at + direction
            show(at)
        }
        show(at)
    }

    fun done(offset: Int): Picture = done(screen(offset, control = false))

    fun done(last: Picture): Picture {
        accept(last, stitcher::finish)
        val out = Picture(WIDTH, stitcher.rows)
        for (row in 0 until out.height) {
            val pixels = checkNotNull(result[stitcher.top + row]) { "row $row is missing" }
            for (x in 0 until WIDTH) out.pixels[row * WIDTH + x] = pixels[x]
        }
        return out
    }

    private var last: Picture? = null

    private fun accept(picture: Picture, take: (ScrollFrame) -> StitchStep): StitchStep {
        last = picture
        val step =
            take(
                ScrollFrame.of(WIDTH, HEIGHT) { row, into ->
                    picture.pixels.copyInto(into, 0, row * WIDTH, (row + 1) * WIDTH)
                }
            )
        outcomes += step.outcome
        store(step, picture)
        return step
    }

    private fun store(step: StitchStep, picture: Picture) {
        if (step.restarted) result.clear()
        for (copy in step.copies) {
            for (row in 0 until copy.rows) {
                result[copy.pageTop + row] = picture.row(copy.frameTop + row)
            }
        }
    }
}

private fun assertSame(expected: Picture, actual: Picture, allowed: Int = 0) {
    assertEquals(expected.height, actual.height)
    val wrong = (0 until expected.height).filter { expected.row(it) != actual.row(it) }
    assertTrue("${wrong.size} rows differ, first ${wrong.take(5)}", wrong.size <= allowed)
}

private fun Picture.part(top: Int, end: Int): Picture =
    Picture(width, end - top).also { it.copy(this, top, 0, end - top) }

class ScrollStitcherTest {
    @Test
    fun aPageScrolledToItsEndComesOutWhole() {
        val page = article(6_000)
        val phone = Phone(page)
        phone.show(0)
        phone.scroll(0, 6_000 - HEIGHT, 37)

        assertSame(page, phone.done(6_000 - HEIGHT))
        assertTrue(phone.outcomes.all { it == StitchStep.Outcome.PLACED })
    }

    @Test
    fun anUnevenFlingComesOutWhole() {
        val page = article(9_000, seed = 4)
        val phone = Phone(page)
        phone.show(0)
        val random = Random(9)
        var at = 0
        while (at < 9_000 - HEIGHT) {
            at = min(9_000 - HEIGHT, at + random.nextInt(0, USABLE * 2 / 3))
            phone.show(at)
        }

        assertSame(page, phone.done(at))
    }

    @Test
    fun fixedBarsAppearOnceAndNeverInTheMiddle() {
        val page = article(5_000, seed = 2)
        val phone =
            Phone(page) { _, _ ->
                box(0, 0, WIDTH, 60, Picture.GREY)
                line(16, 20, 160, 18, 555)
                box(0, HEIGHT - 170, WIDTH, 170, Picture.GREY)
                line(20, HEIGHT - 160, 300, 16, 777)
                line(20, HEIGHT - 60, 300, 16, 778)
            }
        phone.show(0)
        phone.scroll(0, 5_000 - HEIGHT, 41)

        val out = phone.done(5_000 - HEIGHT)

        val expected = page.part(0, 5_000)
        expected.copy(phone.screen(0, control = false), 0, 0, 60)
        expected.copy(phone.screen(0, control = false), HEIGHT - 170, 5_000 - 170, 170)
        assertSame(expected, out)
    }

    @Test
    fun aFloatingButtonIsNotSmearedDownThePage() {
        val page = article(5_000, seed = 3)
        val phone =
            Phone(page) { _, _ ->
                box(WIDTH - 72, HEIGHT - 190, 56, 56, -0x1000000)
                line(WIDTH - 60, HEIGHT - 170, 30, 14, 99, Picture.WHITE)
            }
        phone.show(0)
        phone.scroll(0, 3_500, 29)

        val out = phone.done(3_500)

        val expected = page.part(0, 3_500 + HEIGHT)
        expected.copy(phone.screen(3_500, control = false), HEIGHT - 190, 3_500 + HEIGHT - 190, 56)
        assertSame(expected, out)
    }

    @Test
    fun aScrollBarIsNotLeftDownTheSide() {
        val page = article(5_000, seed = 6)
        var bar = false
        val phone =
            Phone(page) { offset, _ ->
                if (bar) box(WIDTH - 5, offset * USABLE / 5_000 + 20, 4, 90, -0x666667)
            }
        phone.show(0)
        bar = true
        phone.scroll(0, 5_000 - HEIGHT, 33)
        bar = false
        phone.show(5_000 - HEIGHT)

        assertSame(page, phone.done(5_000 - HEIGHT))
    }

    @Test
    fun rowsThatAllLookAlikeAreNotSkippedOrDoubled() {
        val page = Picture(WIDTH, 6_000)
        for (row in 0 until 6_000 / 72) {
            page.box(16, row * 72 + 16, 40, 40, Picture.GREY)
            page.line(72, row * 72 + 18, 200, 12, 42)
            page.line(72, row * 72 + 40, 160, 9, 43)
            page.box(0, row * 72 + 71, WIDTH, 1, Picture.GREY)
        }
        val phone = Phone(page)
        phone.show(0)
        phone.scroll(0, 6_000 - HEIGHT, 31)

        assertSame(page, phone.done(6_000 - HEIGHT))
    }

    @Test
    fun rowsThatDifferByAFewLettersSurviveAFastFling() {
        val page = Picture(WIDTH, 7_200)
        for (row in 0 until 100) {
            page.line(72, row * 72 + 18, 200, 12, 42)
            page.line(72, row * 72 + 40, 60, 9, 1_000 + row)
            page.box(0, row * 72 + 71, WIDTH, 1, Picture.GREY)
        }
        val phone = Phone(page)
        phone.show(0)
        var speed = 10
        var at = 0
        while (at < 7_200 - HEIGHT) {
            speed = min(380, speed + 45)
            at = min(7_200 - HEIGHT, at + speed)
            phone.show(at)
        }

        assertSame(page, phone.done(at))
    }

    @Test
    fun aMovingPictureDoesNotStopThePageAroundItFromLiningUp() {
        val page = article(5_000, seed = 6)
        val phone =
            Phone(page) { offset, tick ->
                for (top in listOf(400, 2_300)) {
                    box(16, top - offset, WIDTH - 32, 300, -0x1000000 or (tick * 9_000))
                    line(30, top - offset + (tick * 7 % 250), 260, 30, tick, Picture.WHITE)
                }
            }
        phone.show(0)
        phone.scroll(0, 5_000 - HEIGHT, 33)

        val out = phone.done(5_000 - HEIGHT)

        assertEquals(5_000, out.height)
        val still = (0 until 5_000).filter { it !in 400 until 700 && it !in 2_300 until 2_600 }
        assertEquals(emptyList<Int>(), still.filter { page.row(it) != out.row(it) })
    }

    @Test
    fun scrollingBackUpAndDownAgainAddsNothingTwice() {
        val page = article(5_000, seed = 5)
        val phone = Phone(page)
        phone.show(0)
        phone.scroll(0, 1_500, 40)
        phone.scroll(1_500, 300, 60)
        phone.scroll(300, 5_000 - HEIGHT, 40)

        assertSame(page, phone.done(5_000 - HEIGHT))
    }

    @Test
    fun stoppingHalfWayBackUpKeepsEverythingSeen() {
        val page = article(5_000, seed = 5)
        val phone = Phone(page)
        phone.show(0)
        phone.scroll(0, 2_000, 40)
        phone.scroll(2_000, 900, 60)

        val out = phone.done(900)

        assertTrue(out.height > 2_000 + USABLE - USABLE / 10)
        assertSame(page.part(0, out.height), out)
    }

    @Test
    fun scrollingUpFromTheMiddleAddsToTheTop() {
        val page = article(5_000, seed = 8)
        val header: Picture.(Int, Int) -> Unit = { _, _ ->
            box(0, 0, WIDTH, 56, Picture.GREY)
            line(16, 18, 160, 18, 555)
        }
        val phone = Phone(page, decorate = header)
        phone.show(2_000)
        phone.scroll(2_000, 700, 35)
        phone.scroll(700, 2_600, 45)

        val out = phone.done(2_600)

        val expected = page.part(700, 2_600 + HEIGHT)
        expected.header(0, 0)
        assertSame(expected, out)
    }

    @Test
    fun aJumpTooFarIsLostUntilThePageComesBack() {
        val page = article(8_000, seed = 11)
        val phone = Phone(page)
        phone.show(0)
        phone.scroll(0, 1_000, 40)

        val jumped = phone.show(4_000)
        val again = phone.show(4_030)
        phone.settle()
        val back = phone.show(1_300)

        assertEquals(StitchStep.Outcome.LOST, jumped.outcome)
        assertEquals(StitchStep.Outcome.LOST, again.outcome)
        assertEquals(StitchStep.Outcome.PLACED, back.outcome)
        phone.scroll(1_300, 8_000 - HEIGHT, 40)
        assertSame(page, phone.done(8_000 - HEIGHT))
    }

    @Test
    fun aPageLostAtRestWasNotHurried() {
        val phone = Phone(article(8_000, seed = 11))
        phone.show(0)
        phone.scroll(0, 1_000, 40)
        phone.show(4_000)
        assertFalse(phone.stitcher.hurried)

        phone.show(1_000)
        phone.show(1_040)
        phone.show(4_000)
        assertTrue(phone.stitcher.hurried)
    }

    @Test
    fun whatWasGoodIsKeptWhenThePageNeverComesBack() {
        val page = article(8_000, seed = 11)
        val phone = Phone(page)
        phone.show(0)
        phone.scroll(0, 1_000, 40)

        val out = phone.done(5_000)

        assertTrue(out.height >= 1_000 + USABLE - USABLE / 10)
        assertSame(page.part(0, out.height), out)
    }

    @Test
    fun findingThePageFirstStartsFromThere() {
        val page = article(4_000, seed = 12)
        val phone = Phone(page)
        phone.show(article(900, seed = 77))
        phone.show(0)
        phone.settle()
        phone.scroll(0, 4_000 - HEIGHT, 40)

        assertSame(page, phone.done(4_000 - HEIGHT))
    }

    @Test
    fun partsCapturedBeforeTheyWereDrawnAreFilledInLater() {
        val page = article(6_000, seed = 13)
        val phone =
            Phone(page) { offset, _ ->
                if (offset in 1..5_000) {
                    val drawn = offset + USABLE - 120
                    box(0, drawn - offset, WIDTH, HEIGHT, Picture.WHITE)
                }
            }
        phone.show(0)
        phone.scroll(0, 6_000 - HEIGHT, 25)

        assertSame(page, phone.done(6_000 - HEIGHT), allowed = 24)
    }

    @Test
    fun aPictureThatLoadsLateIsReplacedPlainPartsAndAll() {
        val drawn = article(4_000, seed = 13)
        drawn.box(40, 1_500, 120, 40, Picture.INK)
        drawn.line(40, 1_540, 120, 60, seed = 4)
        drawn.box(40, 1_600, 120, 40, Picture.INK)
        val early =
            Picture(WIDTH, 4_000).apply {
                copy(drawn, 0, 0, 4_000)
                box(40, 1_500, 120, 140, Picture.WHITE)
            }
        val phone = Phone(early)
        phone.show(0)
        phone.scroll(0, 1_000, 40)
        val loaded = Phone(drawn)
        for (offset in 1_000..1_400 step 40) phone.show(loaded.screen(offset, control = true))

        assertSame(drawn.part(0, 1_400 + HEIGHT), phone.done(loaded.screen(1_400, false)))
    }

    @Test
    fun theVeryEndIsKeptWhenThePageSettlesARowBack() {
        val page = article(4_000, seed = 14)
        val phone = Phone(page)
        phone.show(0)
        phone.scroll(0, 2_000, 40)

        assertSame(page.part(0, 1_999 + HEIGHT), phone.done(1_999))
    }

    @Test
    fun aStretchedFrameIsNotUsed() {
        val page = article(3_000, seed = 14)
        val phone = Phone(page)
        phone.show(0)
        phone.scroll(0, 3_000 - HEIGHT, 40)
        val stretched = Picture(WIDTH, HEIGHT)
        for (y in 0 until HEIGHT) {
            stretched.copy(page, 3_000 - HEIGHT + (y * 0.94).toInt(), y, 1)
        }
        phone.show(stretched)

        assertSame(page, phone.done(3_000 - HEIGHT))
    }

    @Test
    fun noiseTooFaintToSeeDoesNotBreakTheMatch() {
        val page = article(4_000, seed = 15)
        val noise = Random(3)
        val phone =
            Phone(page) { _, _ ->
                for (i in pixels.indices) pixels[i] = pixels[i] xor (noise.nextInt() and 0x010101)
            }
        phone.show(0)
        phone.scroll(0, 4_000 - HEIGHT, 40)

        val out = phone.done(4_000 - HEIGHT)

        assertEquals(4_000, out.height)
        val far =
            out.pixels.indices.count { i ->
                listOf(0, 8, 16).any {
                    kotlin.math.abs(
                        (out.pixels[i] shr it and 0xFF) - (page.pixels[i] shr it and 0xFF)
                    ) > 1
                }
            }
        assertEquals(0, far)
    }

    @Test
    fun thePageStopsAtItsLimit() {
        val page = article(4_000)
        val stitcher = ScrollStitcher(USABLE, maxRows = 1_500)
        var outcome = StitchStep.Outcome.PLACED
        var at = 0
        while (outcome != StitchStep.Outcome.FULL) {
            val top = at
            outcome =
                stitcher
                    .add(
                        ScrollFrame.of(WIDTH, HEIGHT) { row, into ->
                            page.pixels.copyInto(
                                into,
                                0,
                                (top + row) * WIDTH,
                                (top + row + 1) * WIDTH,
                            )
                        }
                    )
                    .outcome
            at += 40
        }

        assertEquals(1_500, stitcher.rows)
    }
}
