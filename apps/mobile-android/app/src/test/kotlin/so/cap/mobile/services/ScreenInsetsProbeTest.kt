package so.cap.mobile.services

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Test
import so.cap.kit.InsetRect
import so.cap.kit.InsetSpan
import so.cap.kit.ScreenInsets
import so.cap.kit.StatusBars
import so.cap.kit.StudioTrack

class ScreenInsetsProbeTest {
    @Test
    fun aStatusBarMeasuredInOneOrientationIsNotReusedForTheOther() {
        assertEquals(
            84,
            ScreenInsetsProbe.fallbackHeight(84, measuredTurned = false, turned = false),
        )
        assertEquals(63, ScreenInsetsProbe.fallbackHeight(63, measuredTurned = true, turned = true))
        val landscape = ScreenInsetsProbe.fallbackHeight(84, measuredTurned = false, turned = true)
        val portrait = ScreenInsetsProbe.fallbackHeight(63, measuredTurned = true, turned = false)
        assertEquals(0, landscape)
        assertEquals(0, portrait)
        val track = StudioTrack(2400, 1080)
        assertNull(StatusBars.geometry(ScreenInsets(2400, 1080, landscape, emptyList()), track))
        assertNotNull(StatusBars.geometry(ScreenInsets(2400, 1080, 63, emptyList()), track))
    }

    private val upright = DisplayState(0, 1080, 2424)
    private val turned = DisplayState(1, 1080, 2424)
    private val portrait = ScreenInsets(1080, 2424, 142, listOf(InsetRect(485, 0, 595, 142)))
    private val landscape = ScreenInsets(2424, 1080, 137, listOf(InsetRect(0, 485, 142, 595)))

    @Test
    fun aTurnAfterAPauseStartsAtItsPlaceInTheVideo() {
        val readings =
            listOf(
                MeasuredInsets(1_000_000, upright, portrait),
                MeasuredInsets(9_000_000, turned, landscape),
                MeasuredInsets(14_000_000, upright, portrait),
            )
        val pauses = listOf(CapturePause(3_000_000, 6_000_000), CapturePause(12_000_000))

        assertEquals(
            listOf(InsetSpan(0.0, portrait), InsetSpan(5.0, landscape), InsetSpan(8.0, portrait)),
            ScreenInsetsProbe.spans(readings, originUs = 1_000_000, pauses = pauses),
        )
    }

    @Test
    fun aLaterReadingForTheSameDisplayCorrectsAStaleOneInPlace() {
        val stale = ScreenInsets(1080, 2424, 137, listOf(InsetRect(0, 485, 142, 595)))
        var spans = listOf(MeasuredInsets(0, upright, portrait))
        spans = ScreenInsetsProbe.recording(spans, MeasuredInsets(5_000_000, turned, landscape))
        spans = ScreenInsetsProbe.recording(spans, MeasuredInsets(6_600_000, upright, stale))
        spans = ScreenInsetsProbe.recording(spans, MeasuredInsets(7_300_000, upright, portrait))

        assertEquals(
            listOf(
                MeasuredInsets(0, upright, portrait),
                MeasuredInsets(5_000_000, turned, landscape),
                MeasuredInsets(6_600_000, upright, portrait),
            ),
            spans,
        )
    }

    @Test
    fun anUnchangedReadingAddsNothingAndANewDisplayStartsAStretch() {
        val first = listOf(MeasuredInsets(0, upright, portrait))
        assertEquals(
            first,
            ScreenInsetsProbe.recording(first, MeasuredInsets(1_000_000, upright, portrait)),
        )
        val unfolded = DisplayState(0, 2208, 1840)
        val inner = ScreenInsets(2208, 1840, 110, emptyList())
        assertEquals(
            first + MeasuredInsets(2_000_000, unfolded, inner),
            ScreenInsetsProbe.recording(first, MeasuredInsets(2_000_000, unfolded, inner)),
        )
        assertEquals(
            listOf(MeasuredInsets(0, upright, portrait)),
            ScreenInsetsProbe.recording(emptyList(), MeasuredInsets(0, upright, portrait)),
        )
    }
}
