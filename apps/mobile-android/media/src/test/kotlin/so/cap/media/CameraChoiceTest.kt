package so.cap.media

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class CameraChoiceTest {
    @Test
    fun fullHdIsChosenWhenTheCameraOffersIt() {
        val sizes = listOf(4032 to 3024, 1920 to 1440, 1920 to 1080, 1280 to 720, 640 to 480)
        assertEquals(1920 to 1080, CameraChoice.size(sizes))
    }

    @Test
    fun withoutFullHdTheLargestSizeThatFitsInsideItIsChosen() {
        val sizes =
            listOf(3840 to 2160, 2560 to 1080, 1920 to 1440, 1600 to 720, 1440 to 1080, 640 to 480)
        assertEquals(1440 to 1080, CameraChoice.size(sizes))
    }

    @Test
    fun aCameraWithOnlyLargerSizesGetsItsSmallest() {
        assertEquals(2560 to 1440, CameraChoice.size(listOf(3840 to 2160, 2560 to 1440)))
    }

    @Test
    fun aCameraWithNoSizesIsNotUsable() {
        assertNull(CameraChoice.size(emptyList()))
    }

    @Test
    fun aFixedThirtyFramesPerSecondIsChosenWhenOffered() {
        val ranges = listOf(15 to 30, 30 to 30, 7 to 30, 60 to 60)
        assertEquals(30 to 30, CameraChoice.frameRate(ranges))
    }

    @Test
    fun otherwiseTheNarrowestRangeThatEndsAtThirtyIsChosen() {
        val ranges = listOf(15 to 30, 24 to 30, 15 to 15, 30 to 60)
        assertEquals(24 to 30, CameraChoice.frameRate(ranges))
    }

    @Test
    fun aCappedRateUsesTheNarrowestRangeThatIncludesIt() {
        val ranges = listOf(15 to 30, 30 to 60, 60 to 60)

        assertEquals(30 to 60, CameraChoice.frameRate(ranges, 45))
    }

    @Test
    fun aRateAboveEveryRangeUsesTheFastestAvailableRange() {
        val ranges = listOf(15 to 15, 15 to 30)

        assertEquals(15 to 30, CameraChoice.frameRate(ranges, 45))
    }

    @Test
    fun aRangeStartingAtThirtyCanStillServeThirtyFramesPerSecond() {
        assertEquals(30 to 60, CameraChoice.frameRate(listOf(15 to 15, 60 to 60, 30 to 60)))
    }
}
