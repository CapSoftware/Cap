package so.cap.media

import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class FramePacerTest {
    private class Screen(private val pacer: FramePacer) {
        val encoded = ArrayList<Long>()

        fun frame(timeNs: Long, nowNs: Long = timeNs) {
            if (pacer.repeats) repeatMissed(nowNs)
            if (pacer.admit(timeNs)) encode(timeNs)
        }

        suspend fun hold(now: () -> Long, untilNs: Long) {
            while (true) {
                delay(pacer.holdDelayMillis(now()))
                val time = now()
                if (time >= untilNs) return
                repeatMissed(time)
            }
        }

        private fun repeatMissed(nowNs: Long) {
            pacer.repeatMissed({ nowNs }, ::encode)
        }

        private fun encode(timeNs: Long): Boolean {
            encoded += timeNs
            pacer.encoded(timeNs)
            return true
        }
    }

    private fun TestScope.nowNs(): Long = testScheduler.currentTime * MS

    private fun segments(framesNs: List<Long>, stopNs: Long): List<Long> {
        val durations = ArrayList<Long>()
        val writer =
            Fmp4Writer(Fmp4Track.Video(1080, 1920, SPS, PPS), 180_000L) { fragment ->
                durations += fragment.duration
            }
        val timeline = VideoTimeline(30)
        for (timeNs in framesNs) {
            val ticks = timeline.ticks(timeNs / 1_000)
            writer.append(SAMPLE, ticks, ticks == 0L || ticks >= writer.nextMark)
        }
        writer.finish(VideoTimeline.ticks90k(timeline.finish(stopNs / 1_000)))
        return durations
    }

    private fun gaps(displayRate: Int, fps: Int, divisor: Int = 1): List<Long> {
        val pacer = FramePacer(fps).also { it.divisor = divisor }
        val jitter = longArrayOf(0, 600_000, -500_000, 300_000, -700_000)
        val admitted =
            (0 until displayRate * 2L)
                .map { it * 1_000_000_000L / displayRate + jitter[(it % 5).toInt()] }
                .filter(pacer::admit)
        return admitted.zipWithNext { from, to -> to - from }
    }

    @Test
    fun aFastScreenIsSampledEvenlyAtSixtyFrames() {
        for (rate in listOf(60, 120)) {
            val gaps = gaps(rate, fps = 60)
            assertTrue("$rate Hz gave ${gaps.size}", gaps.size in 118..120)
            assertTrue(
                "$rate Hz: ${gaps.min()}..${gaps.max()}",
                gaps.all { it in 14 * MS..19 * MS },
            )
        }
    }

    @Test
    fun aHeldBackEncoderGetsEverySecondFrame() {
        val gaps = gaps(60, fps = 60, divisor = 2)
        assertTrue("${gaps.size}", gaps.size in 58..60)
        assertTrue(gaps.all { it in 31 * MS..36 * MS })
    }

    @Test
    fun aCameraWithoutAScheduleCanAlsoBeHeldBack() {
        val pacer = FramePacer(null)
        assertTrue((0L until 10).all(pacer::admit))
        pacer.divisor = 3
        assertEquals(4, (0L until 12).count(pacer::admit))
    }

    @Test
    fun aStillScreenFillsFiveTwoSecondSegmentsInTenSeconds() = runTest {
        val screen = Screen(FramePacer(30))
        screen.frame(0)
        screen.hold({ nowNs() }, 10_000 * MS)
        assertEquals(List(20) { it * 500 * MS }, screen.encoded)
        assertEquals(List(5) { 180_000L }, segments(screen.encoded, 10_000 * MS))
    }

    @Test
    fun aBusyScreenIsThinnedToThirtyFramesASecond() = runTest {
        val screen = Screen(FramePacer(30))
        val source = launch {
            while (testScheduler.currentTime < 1_000) {
                screen.frame(nowNs())
                delay(16)
            }
        }
        screen.hold({ nowNs() }, 10_000 * MS)
        source.join()
        val busy = screen.encoded.filter { it < 1_000 * MS }
        assertEquals(31, busy.size)
        assertTrue(busy.zipWithNext { a, b -> b - a }.all { it >= 32 * MS })
        assertEquals(
            List(18) { busy.last() + (it + 1) * 500 * MS },
            screen.encoded.drop(busy.size),
        )
        val segments = segments(screen.encoded, 10_000 * MS)
        assertEquals(5, segments.size)
        assertEquals(List(3) { 180_000L }, segments.subList(1, 4))
        assertTrue(segments.first() in 180_000L..225_000L)
    }

    @Test
    fun aRepeatingPacerFillsAStillScreenAtThirtyFramesASecond() = runTest {
        val screen = Screen(FramePacer(30, repeatsStillFrames = true))
        screen.frame(0)
        screen.hold({ nowNs() }, 1_000 * MS)
        assertEquals(List(30) { it * 33_333_333L }, screen.encoded)
    }

    @Test
    fun aRepeatingPacerNeverDoublesAFrameAndFillsTheScreenOnceItStops() = runTest {
        val screen = Screen(FramePacer(30, repeatsStillFrames = true))
        val source = launch {
            while (testScheduler.currentTime < 1_000) {
                screen.frame(nowNs())
                delay(16)
            }
        }
        screen.hold({ nowNs() }, 2_000 * MS)
        source.join()
        val gaps = screen.encoded.zipWithNext { a, b -> b - a }
        assertTrue(gaps.all { it in 25 * MS..48 * MS })
        val still = screen.encoded.filter { it > 1_000 * MS }
        assertEquals(29, still.size)
        assertTrue(still.zipWithNext { a, b -> b - a }.all { it == 33_333_333L })
    }

    @Test
    fun aRepeatingPacerWaitsForAFirstFrameThatArrivesLate() = runTest {
        val pacer = FramePacer(30, repeatsStillFrames = true)
        val screen = Screen(pacer)
        delay(10_000)
        assertEquals(FramePacer.IDLE_MILLIS, pacer.holdDelayMillis(nowNs()))
        screen.hold({ nowNs() }, 11_000 * MS)
        assertEquals(emptyList<Long>(), screen.encoded)
        screen.frame(nowNs())
        screen.hold({ nowNs() }, 12_000 * MS)
        assertEquals(11_000 * MS, screen.encoded.first())
        assertTrue(screen.encoded.zipWithNext { a, b -> b - a }.all { it in 25 * MS..34 * MS })
        assertEquals(30, screen.encoded.size)
    }

    @Test
    fun aRealFrameAfterAStallRepeatsTheSlotsItMissedFirst() = runTest {
        val screen = Screen(FramePacer(30, repeatsStillFrames = true))
        screen.frame(0)
        screen.hold({ nowNs() }, 1_000 * MS)
        delay(STALL_MILLIS)
        screen.frame(nowNs() - 5 * MS, nowNs())
        screen.hold({ nowNs() }, 2_000 * MS)
        val gaps = screen.encoded.zipWithNext { a, b -> b - a }
        assertTrue("${gaps.max()}", gaps.all { it in 1..48 * MS })
    }

    @Test
    fun slotsThatFallDueWhileRepeatingAreFilledBeforeTheNextFrame() {
        val pacer = FramePacer(30, repeatsStillFrames = true)
        pacer.admit(0)
        pacer.encoded(0)
        var nowNs = 200 * MS
        val repeated = ArrayList<Long>()
        pacer.repeatMissed({ nowNs }) { slot ->
            repeated += slot
            pacer.encoded(slot)
            nowNs += 20 * MS
            true
        }
        assertTrue("${repeated.size} repeats", repeated.size in 9..16)
        assertTrue(
            "${(nowNs - repeated.last()) / MS} ms after the last repeat",
            nowNs - repeated.last() < 50 * MS,
        )
    }

    @Test
    fun aRenderThreadThatCannotKeepUpSkipsSlotsInsteadOfFallingFurtherBehind() {
        val pacer = FramePacer(30, repeatsStillFrames = true)
        pacer.admit(0)
        pacer.encoded(0)
        var nowNs = 400 * MS
        var last = 0L
        val perWake =
            List(20) {
                var count = 0
                pacer.repeatMissed({ nowNs }) { slot ->
                    check(count < 200) { "still repeating at $nowNs" }
                    count += 1
                    last = slot
                    pacer.encoded(slot)
                    nowNs += 110 * MS
                    true
                }
                count
            }
        assertTrue("$perWake", perWake.all { it <= 16 })
        assertTrue("${(nowNs - last) / MS} ms behind", nowNs - last < 2_000 * MS)
    }

    @Test
    fun withoutARateEveryFrameIsKept() {
        val pacer = FramePacer(null)
        assertTrue((0 until 120).all { pacer.admit(it * 8 * MS) })
    }

    @Test
    fun theHoldWaitsForHalfASecondAfterTheLastFrame() {
        val pacer = FramePacer(30)
        assertEquals(500L, pacer.holdDelayMillis(7 * MS))
        pacer.encoded(100 * MS)
        assertEquals(400L, pacer.holdDelayMillis(200 * MS))
        assertFalse(pacer.idle(599 * MS))
        assertTrue(pacer.idle(600 * MS))
        assertEquals(0L, pacer.holdDelayMillis(700 * MS))
    }

    @Test
    fun theScreenIsScaledToFitTheEncoderWithEvenSides() {
        val phone = ScreenSize.fitting(1440, 3120)
        assertEquals(886 to 1920, phone.width to phone.height)
        val landscape = ScreenSize.fitting(2400, 1080)
        assertEquals(1920 to 864, landscape.width to landscape.height)
        val small = ScreenSize.fitting(721, 1281)
        assertEquals(720 to 1280, small.width to small.height)
    }

    private companion object {
        const val MS = 1_000_000L
        const val STALL_MILLIS = 150L
        val SPS = byteArrayOf(0x67, 0x64, 0x00, 0x28, 0x11, 0x22)
        val PPS = byteArrayOf(0x68, 0x33, 0x44)
        val SAMPLE = byteArrayOf(0, 0, 0, 1, 0x65)
    }
}
