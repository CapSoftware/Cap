package so.cap.mobile.features.studio

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import so.cap.kit.EditRange
import so.cap.kit.EditTimeline

class ExportSoundTest {
    private fun pieces(vararg clips: EditRange) =
        soundPieces(EditTimeline(4.0045, clips.toList()), 48_000)

    @Test
    fun aTrimTakesItsExactFrames() {
        val piece = pieces(EditRange(0.329, 1.289)).single()

        assertEquals(15_792L, piece.first)
        assertEquals(61_872L, piece.end)
        assertEquals(46_080, piece.length)
        assertFalse(piece.cutBefore || piece.cutAfter)
    }

    @Test
    fun manyCutsEndTogetherWithThePicture() {
        val clips = (0 until 40).map { EditRange(it * 0.1 + 0.0104, it * 0.1 + 0.0771) }
        val timeline = EditTimeline(4.0045, clips)

        val frames = soundPieces(timeline, 48_000).sumOf { it.length.toLong() }

        assertEquals(Math.round(timeline.outputDuration * 48_000), frames)
    }

    @Test
    fun aFastClipFillsLessTimeThanItReads() {
        val piece = pieces(EditRange(1.0, 3.0, 4.0)).single()

        assertEquals(96_000L, piece.end - piece.first)
        assertEquals(24_000, piece.length)
    }

    @Test
    fun onlyRealCutsAreFaded() {
        val (first, second, third) =
            pieces(EditRange(0.0, 1.0), EditRange(1.0, 2.0), EditRange(3.0, 4.0))

        assertFalse(first.cutBefore || first.cutAfter)
        assertFalse(second.cutBefore)
        assertTrue(second.cutAfter && third.cutBefore)
        assertFalse(third.cutAfter)
        assertTrue(pieces(EditRange(0.0, 1.0), EditRange(1.0, 2.0, 2.0))[0].cutAfter)
    }

    @Test
    fun aClipMovedEarlierIsACutToo() {
        val (first, second) = pieces(EditRange(2.0, 3.0), EditRange(0.0, 1.0))

        assertTrue(first.cutAfter && second.cutBefore)
    }

    @Test
    fun aDecoderStartsAgainWhereTheEditGoesBack() {
        val runs = forwardRuns(listOf(5, 6, 6, 9, 0, 1, 7, 7, 3)).map { it.toList() }

        assertEquals(listOf(listOf(5, 6, 9), listOf(0, 1, 7), listOf(3)), runs)
    }

    @Test
    fun onlyTheMeasuredSoftwareModuleIsCorrected() {
        val name = "com.google.android.media.swcodec"

        assertTrue(misreportsDelay(name, 350820300, true))
        assertFalse(misreportsDelay(null, 350820300, true))
        assertFalse(misreportsDelay(name, 350820300, false))
        assertFalse(misreportsDelay(name, 350820301, true))
        assertFalse(misreportsDelay(name, 351504020, true))
        assertFalse(misreportsDelay("com.android.media.swcodec", 350820300, true))
    }
}
