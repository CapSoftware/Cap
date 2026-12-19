package so.cap.media

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class VideoTimelineTest {
    private val timeline = VideoTimeline(30)

    @Test
    fun theFirstSampleBecomesZero() {
        assertNull(timeline.offsetUs)
        assertEquals(0L, timeline.ticks(5_000_000_000))
        assertEquals(5_000_000_000L, timeline.offsetUs)
        assertEquals(3_000L, timeline.ticks(5_000_033_333))
        assertEquals(6_000L, timeline.ticks(5_000_066_667))
        assertEquals(180_000L, timeline.ticks(5_002_000_000))
        assertEquals(2_033_333L, timeline.endUs)
    }

    @Test
    fun aSampleThatDoesNotMoveTimeForwardIsPlacedOneTickOn() {
        timeline.ticks(1_000_000)
        assertEquals(3_000L, timeline.ticks(1_033_333))
        assertEquals(3_001L, timeline.ticks(1_033_333))
        assertEquals(3_002L, timeline.ticks(1_000_000))
        assertEquals(6_000L, timeline.ticks(1_066_667))
        assertEquals(100_000L, timeline.endUs)
    }

    @Test
    fun withoutAStopTheRecordingEndsOneFrameAfterTheLastSample() {
        timeline.ticks(700)
        timeline.ticks(1_000_700)
        assertEquals(1_033_333L, timeline.finish(null))
    }

    @Test
    fun aStillScreenIsHeldToTheStop() {
        timeline.ticks(10_000_000)
        timeline.ticks(18_000_000)
        assertEquals(8_400_000L, timeline.finish(18_400_000))
        assertEquals(756_000L, VideoTimeline.ticks90k(8_400_000))
    }

    @Test
    fun aStopWithinAFrameOfTheEndChangesNothing() {
        timeline.ticks(0)
        assertEquals(33_333L, timeline.finish(60_000))
        assertEquals(33_333L, timeline.finish(66_666))
        assertEquals(66_667L, timeline.finish(66_667))
    }

    @Test
    fun aStopFarFromTheSamplesIsIgnored() {
        timeline.ticks(1_000_000)
        assertEquals(33_333L, timeline.finish(6_033_333))
        assertEquals(33_333L, timeline.finish(500_000))
        assertEquals(5_033_332L, timeline.finish(6_033_332))
    }

    @Test
    fun finishBeforeAnySampleIsZero() {
        assertEquals(0L, timeline.finish(9_000_000))
    }

    @Test
    fun aPauseIsCutOutOfTheTimeline() {
        timeline.ticks(1_000_000)
        timeline.ticks(1_033_333)
        timeline.pause(1_066_666)
        timeline.resume(9_000_000)
        assertEquals(7_933_334L, timeline.pausedUs)
        assertEquals(6_000L, timeline.ticks(9_000_000))
        assertEquals(9_000L, timeline.ticks(9_033_333))
        assertEquals(133_332L, timeline.endUs)
        assertEquals(266_666L, timeline.finish(9_200_000))
    }

    @Test
    fun aPauseOnAStillScreenCutsOnlyThePausedTime() {
        timeline.ticks(1_000_000)
        timeline.pause(2_000_000)
        timeline.resume(9_000_000)
        assertEquals(7_000_000L, timeline.pausedUs)
        assertEquals(90_000L, timeline.ticks(9_000_000))
    }

    @Test
    fun aFrameStampedAfterThePauseDoesNotShortenTheCut() {
        timeline.ticks(1_000_000)
        timeline.ticks(2_020_000)
        timeline.pause(2_000_000)
        timeline.resume(5_000_000)
        assertEquals(3_000_000L, timeline.pausedUs)
    }

    @Test
    fun aStillScreenAndABusyCameraCutTheSameTwoPauses() {
        val screen = VideoTimeline(30)
        val camera = VideoTimeline(30)
        screen.ticks(1_000_000)
        (1_000_000L..2_500_000L step 33_333).forEach { camera.ticks(it) }
        listOf(screen, camera).forEach {
            it.pause(2_500_000)
            it.resume(4_000_000)
        }
        screen.ticks(4_100_000)
        (4_000_000L..6_000_000L step 33_333).forEach { camera.ticks(it) }
        listOf(screen, camera).forEach {
            it.pause(6_000_000)
            it.resume(9_000_000)
        }
        assertEquals(4_500_000L, screen.pausedUs)
        assertEquals(screen.pausedUs, camera.pausedUs)
        assertEquals(camera.ticks(9_500_000), screen.ticks(9_500_000))
    }

    @Test
    fun anOpenPauseCountsAsElapsedPausedTime() {
        timeline.ticks(1_000_000)
        timeline.pause(2_000_000)

        assertEquals(3_000_000L, timeline.pausedUsAt(5_000_000))
        assertEquals(0L, timeline.pausedUs)

        timeline.resume(5_000_000)
        assertEquals(3_000_000L, timeline.pausedUsAt(6_000_000))
    }

    @Test
    fun aFrameCapturedBeforeThePauseIsKeptWhenItArrivesDuringIt() {
        timeline.ticks(1_000_000)
        timeline.pause(1_100_000)
        assertTrue(timeline.takes(1_066_666))
        assertFalse(timeline.takes(1_100_000))
        assertEquals(6_000L, timeline.ticks(1_066_666))
        assertEquals(100_000L, timeline.endUs)
        timeline.resume(5_000_000)
        assertEquals(3_900_000L, timeline.pausedUs)
    }

    @Test
    fun aFrameCapturedDuringThePauseIsDroppedWhenItArrivesAfterTheResume() {
        timeline.ticks(1_000_000)
        timeline.pause(2_000_000)
        timeline.resume(5_000_000)
        assertFalse(timeline.takes(4_990_000))
        assertTrue(timeline.takes(5_000_000))
    }

    @Test
    fun aPauseBeforeTheFirstSampleKeepsOnlyFramesCapturedBeforeIt() {
        timeline.pause(2_000_000)
        assertTrue(timeline.takes(1_990_000))
        assertFalse(timeline.takes(2_000_000))
        timeline.resume(3_000_000)
        assertEquals(0L, timeline.pausedUs)
        assertFalse(timeline.takes(2_990_000))
    }

    @Test
    fun aResumeBeforeTheFirstSampleChangesNothing() {
        timeline.resume(4_000_000)
        assertEquals(0L, timeline.pausedUs)
        assertEquals(0L, timeline.ticks(5_000_000))
    }
}
