package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class ExportNeedsTest {
    /** Ten seconds at thirty a second: a still page, then five seconds of scrolling. */
    private val recorded =
        SampleTimes(
            LongArray(300) { it * 1_000_000L / 30 },
            BooleanArray(300) { it % 60 == 0 },
            IntArray(300) {
                when {
                    it % 60 == 0 -> 60_000
                    it < 150 -> 100
                    else -> 20_000
                }
            },
        )

    private fun frames(vararg clips: EditRange) =
        ExportPlan(EditTimeline(10.0, clips.toList()), recorded).frames()

    private fun needs(
        frames: List<ExportFrame>,
        share: Double = 1.0,
        most: Int = 8_000_000,
        moving: (ExportFrame) -> Boolean = { false },
    ) = ExportNeeds(frames, 30, ExportSource(recorded, share), null, most, moving)

    @Test
    fun aStillPageGetsLessThanAScrollingOne() {
        val needs = needs(frames(EditRange(0.0, 10.0)))
        assertTrue(needs.bitrate(60) < 800_000)
        assertTrue(needs.bitrate(240) > 4_500_000)
    }

    @Test
    fun theSizeIsWhatWasRecordedTimesTheShareThatIsNeeded() {
        val all = recorded.bytes(0, 300).toDouble()
        val whole = frames(EditRange(0.0, 10.0))
        assertEquals(1.0, needs(whole, most = 12_000_000).bytes / all, 0.2)
        assertEquals(0.5, needs(whole, share = 0.5).bytes / all, 0.1)
    }

    @Test
    fun onlyWhatIsKeptCounts() {
        val scrolling = needs(frames(EditRange(6.0, 9.0))).bytes
        assertEquals(1.0, scrolling / recorded.bytes(180, 270).toDouble(), 0.1)
    }

    @Test
    fun nothingGetsMoreThanTheMost() {
        val needs = needs(frames(EditRange(0.0, 10.0)), share = 9.0, most = 2_000_000)
        assertEquals(2_000_000, needs.bitrate(240))
        assertTrue(needs.bytes <= 2_500_000)
    }

    @Test
    fun aZoomOverAStillPageGetsEnoughToMove() {
        val needs = needs(frames(EditRange(0.0, 10.0))) { it.outputUs in 2_000_000..2_600_000 }
        assertTrue(needs.bitrate(70) > 1_500_000)
        assertTrue(needs.bitrate(20) < 800_000)
    }

    @Test
    fun aClipThatStartsInsideAGroupPaysForAWholePicture() {
        val needs = needs(frames(EditRange(1.0, 1.5)))
        assertTrue("${needs.bytes}", needs.bytes > 60_000)
    }
}
