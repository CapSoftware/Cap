package so.cap.kit

import kotlin.math.abs
import kotlin.random.Random
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class PictureMapTest {
    private class Picture(val width: Int, val height: Int, paper: Int) {
        val pixels = IntArray(width * height) { paper }

        fun fill(x: Int, y: Int, wide: Int, tall: Int, colour: Int): Picture {
            for (row in y until y + tall) for (column in x until x + wide) {
                pixels[row * width + column] = colour
            }
            return this
        }

        fun words(x: Int, y: Int, wide: Int, tall: Int, colour: Int): Picture {
            var at = x
            while (at + 6 < x + wide) {
                fill(at, y, 6, tall, colour)
                at += 14
            }
            return this
        }

        fun map(): PictureMap = PictureScanner(width, height).apply { add(pixels, height) }.finish()
    }

    private val white = 0xFFFFFFFF.toInt()
    private val ink = 0xFF202020.toInt()
    private val blue = 0xFF2050E0.toInt()

    private fun phone(paper: Int = white, content: Int = ink) =
        Picture(1080, 2400, paper)
            .words(60, 40, 120, 34, content)
            .words(860, 40, 160, 34, content)
            .words(60, 300, 700, 44, content)

    @Test
    fun theStatusBarIsFoundAboveThePageAndTheHandleBelowIt() {
        val picture = phone().fill(400, 2366, 280, 10, ink)

        val map = picture.map()

        assertEquals(114.0, checkNotNull(map.statusBarBottom).toDouble(), 6.0)
        assertEquals(2342.0, checkNotNull(map.navigationBarTop).toDouble(), 6.0)
        val deep =
            Picture(1080, 2424, ink)
                .words(44, 52, 90, 36, white)
                .words(890, 52, 120, 36, white)
                .words(60, 200, 40, 40, white)
        assertEquals(140.0, checkNotNull(deep.map().statusBarBottom).toDouble(), 6.0)
    }

    @Test
    fun threeButtonsAreABarAndAListItemAtTheBottomIsNot() {
        val buttons =
            phone()
                .fill(230, 2320, 40, 40, ink)
                .fill(520, 2320, 40, 40, ink)
                .fill(810, 2320, 40, 40, ink)
        assertEquals(2280.0, checkNotNull(buttons.map().navigationBarTop).toDouble(), 6.0)

        assertNull(phone().words(60, 2320, 500, 40, ink).map().navigationBarTop)
        assertNull(phone().map().navigationBarTop)
    }

    @Test
    fun aHeadingAtTheTopIsNotAStatusBar() {
        assertNull(Picture(1080, 2400, white).words(60, 40, 700, 50, ink).map().statusBarBottom)
        assertNull(Picture(1000, 1000, white).words(60, 40, 90, 30, ink).map().statusBarBottom)
    }

    @Test
    fun unevenBordersAreEvenedToTheSmallest() {
        val picture = Picture(1000, 800, white).fill(100, 60, 600, 500, blue)

        val even = checkNotNull(picture.map().evenBorders(ScreenshotRect(0.0, 0.0, 1000.0, 800.0)))

        assertEquals(40.0, even.x, 3.0)
        assertEquals(0.0, even.y, 3.0)
        assertEquals(720.0, even.width, 5.0)
        assertEquals(620.0, even.height, 5.0)
        assertNull(picture.map().evenBorders(even.copy(x = even.x + 1, y = 0.0)))
        val full = Picture(1000, 800, white).fill(0, 60, 1000, 500, blue)
        assertNull(full.map().evenBorders(ScreenshotRect(0.0, 0.0, 1000.0, 800.0)))
    }

    @Test
    fun aHighlightFindsTheLineOfTextUnderAFingerThatIsALittleOff() {
        val map =
            Picture(1080, 2400, white)
                .words(100, 500, 800, 40, ink)
                .words(100, 570, 800, 40, ink)
                .map()

        val line = checkNotNull(map.textLine(150.0, 600.0, 548.0))
        assertTrue("$line", line.y in 485.0..500.0 && line.bottom in 540.0..556.0)
        assertEquals(150.0, line.x, 0.0)
        assertEquals(450.0, line.width, 0.0)
        assertNull(map.textLine(150.0, 600.0, 1400.0))
    }

    @Test
    fun aTapOnWritingFindsTheWholePieceAndStopsAtTheNextColumn() {
        val map =
            Picture(1080, 2400, white)
                .words(100, 500, 300, 40, ink)
                .words(700, 500, 200, 40, ink)
                .map()

        val run = checkNotNull(map.textRun(AnnotationPoint(240.0, 520.0)))
        assertTrue("$run", run.x in 84.0..100.0 && run.right in 388.0..412.0)
        assertNull(map.textRun(AnnotationPoint(560.0, 520.0)))
        assertNull(map.textRun(AnnotationPoint(240.0, 900.0)))
    }

    @Test
    fun aCardEdgeIsAMagnetAndLettersAreNot() {
        val map =
            Picture(1080, 2400, white)
                .fill(100, 600, 880, 400, blue)
                .words(100, 1400, 800, 40, ink)
                .map()
        val box = ScreenshotRect(106.0, 606.0, 860.0, 380.0)

        val lines = map.edges(box, AnnotationPoint(106.0, 606.0), 16.0)
        assertEquals(100.0, lines.vertical.single(), 2.0)
        assertEquals(600.0, lines.horizontal.single(), 2.0)

        val words = ScreenshotRect(110.0, 1380.0, 600.0, 90.0)
        assertEquals(SnapLines.NONE, map.edges(words, AnnotationPoint(110.0, 1380.0), 12.0))
    }

    @Test
    fun aCoverKeepsTheMoodOfAnAreaAndNoneOfItsWriting() {
        val written = Picture(1080, 1080, white).words(200, 500, 600, 48, ink).map()
        val other = Picture(1080, 1080, white)
        for (x in 200 until 800 step 14) other.fill(x + (x / 14 % 3) * 3, 500, 6, 48, ink)
        val covers = written.covers(Random(1))
        val others = other.map().covers(Random(2))

        for (type in MaskType.entries) {
            val cover = covers.getValue(type)
            assertTrue(cover.scale * cover.width >= 1080)
            val same = cover.pixels.zip(others.getValue(type).pixels.asIterable())
            val apart = same.map { (a, b) -> abs((a and 0xFF) - (b and 0xFF)) }.average()
            val between =
                cover.pixels
                    .zip(written.covers(Random(3)).getValue(type).pixels.asIterable())
                    .map { (a, b) -> abs((a and 0xFF) - (b and 0xFF)) }
                    .average()
            assertEquals("$type tells the two apart", between, apart, 1.5)
        }
        assertTrue(written.coverCell >= 1080 * 0.09)
    }

    @Test
    fun coloursAreCountedAndTheLivelyOneLeadsTheSuggestions() {
        val map = Picture(1000, 1000, white).fill(0, 0, 200, 200, blue).map()

        assertEquals(Rgb(255, 255, 255), map.palette.first().colour)
        assertEquals(0.96, map.palette.first().share, 0.01)
        val suggested = ScreenshotLooks.suggested(map.palette)
        assertTrue(suggested.size >= 4)
        val first = suggested.first() as BackgroundSource.Gradient
        assertEquals(Rgb(0x20, 0x50, 0xE0).hsl.hue, first.from.hsl.hue, 3.0)
        assertNotNull(ScreenshotLooks.suggested(emptyList()).firstOrNull())
    }

    @Test
    fun aTallPictureIsReadInPieces() {
        val scanner = PictureScanner(1080, 5000)
        val whole = Picture(1080, 5000, white).words(100, 4500, 600, 40, ink)
        for (top in 0 until 5000 step 700) {
            val rows = minOf(700, 5000 - top)
            scanner.add(whole.pixels.copyOfRange(top * 1080, (top + rows) * 1080), rows)
        }

        val pieces = scanner.finish()
        val once = whole.map()

        assertEquals(once.palette, pieces.palette)
        assertEquals(once.textLine(150.0, 500.0, 4520.0), pieces.textLine(150.0, 500.0, 4520.0))
    }

    @Test
    fun looksLeaveTheSameRoomRoundAPhoneShotAndATallPage() {
        for ((width, height) in listOf(1080 to 2400, 2400 to 1080, 1080 to 30_000, 800 to 800)) {
            val size = StudioTrack(width, height)
            for (look in ScreenshotLooks.all(size, emptyList(), DeviceStyle())) {
                if (look.kind == LookKind.PLAIN) continue
                val base = StudioLayout.baseSize(size, look.background, AspectRatio.AUTO)
                val room = (base.width - width) / 2
                assertTrue(
                    "$width x $height ${look.kind} $room",
                    room / minOf(width, height) < 0.18,
                )
                assertTrue(
                    "$width x $height ${look.kind} $room",
                    room / minOf(width, height) > 0.05,
                )
            }
        }
        assertTrue(
            ScreenshotLooks.all(StudioTrack(1080, 30_000), emptyList(), DeviceStyle()).none {
                it.kind == LookKind.PHONE
            }
        )
    }

    @Test
    fun aThumbnailShowsTheWholeShotWithRoomAroundIt() {
        val mark = Annotation("m", AnnotationType.ARROW, 0.0, 0.0, 10.0, 10.0)
        val shot = ScreenshotProject("s", 1080, 2400, annotations = listOf(mark))
        val looks = ScreenshotLooks.all(shot.visibleTrack, emptyList(), DeviceStyle())

        for (look in looks) {
            val sample = ScreenshotLooks.sample(shot, look.background)
            assertTrue(sample.annotations.isEmpty())
            assertEquals(shot.whole, sample.visible)
            if (look.kind == LookKind.PLAIN) continue
            assertEquals(AspectRatio.TALL, sample.aspectRatio)
            assertTrue(sample.background.padding > look.background.padding)
        }
        val page = shot.copy(height = 30_000)
        val top = ScreenshotLooks.sample(page, looks.first().background).visible
        assertEquals(0.0, top.y, 0.0)
        assertEquals(1080 * 2.4, top.height, 1.0)
    }

    @Test
    fun aFrameOnItsWayBelongsToTheOneItIsGoingTo() {
        val from = BackgroundConfiguration(BackgroundSource.None, 0.0, 0.0, 0.0)
        val to = BackgroundConfiguration(Studio.INK_WALLPAPER, 20.0, 10.0, 40.0)

        assertEquals(to.copy(padding = 5.0, rounding = 2.5, shadow = 10.0), from.towards(to, 0.25))
        assertEquals(to, from.towards(to, 1.0))
    }
}
