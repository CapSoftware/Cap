package so.cap.media

import org.junit.Assert.assertEquals
import org.junit.Test
import so.cap.media.VideoTimeline.Sample.DROP
import so.cap.media.VideoTimeline.Sample.KEEP
import so.cap.media.VideoTimeline.Sample.REQUEST_SYNC

class ResumeBoundaryTest {
    private val timeline = VideoTimeline(30)

    @Test
    fun aQueuedKeyframeFromThePauseIsReplacedBeforeAcceptingVideo() {
        timeline.ticks(1_000_000)
        timeline.pause(2_000_000)
        timeline.resume(3_000_000)

        assertEquals(DROP, timeline.videoSample(2_899_188, false))
        assertEquals(DROP, timeline.videoSample(2_932_762, true))
        assertEquals(REQUEST_SYNC, timeline.videoSample(3_016_295, false))
        assertEquals(DROP, timeline.videoSample(3_050_880, false))
        assertEquals(KEEP, timeline.videoSample(3_084_000, true))
        assertEquals(KEEP, timeline.videoSample(3_117_000, false))
        assertEquals(1_000_000L, timeline.pausedUs)
    }

    @Test
    fun aKeyframeDuringAnOpenPauseDoesNotRequestMoreFrames() {
        timeline.ticks(1_000_000)
        timeline.pause(2_000_000)
        assertEquals(DROP, timeline.videoSample(2_100_000, true))
        timeline.resume(3_000_000)
        assertEquals(KEEP, timeline.videoSample(3_000_000, true))
        timeline.pause(3_500_000)
        assertEquals(DROP, timeline.videoSample(3_600_000, true))
    }

    @Test
    fun pausingAgainBeforeTheKeyframeDoesNotLetDependentFramesThrough() {
        timeline.ticks(1_000_000)
        timeline.pause(2_000_000)
        timeline.resume(3_000_000)
        timeline.pause(3_100_000)
        assertEquals(DROP, timeline.videoSample(3_050_000, false))
        assertEquals(DROP, timeline.videoSample(3_200_000, true))
        timeline.resume(4_000_000)
        assertEquals(KEEP, timeline.videoSample(4_000_000, true))
    }
}
