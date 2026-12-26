package so.cap.mobile.features.edit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import so.cap.kit.EditRange
import so.cap.kit.EditTimeline

class CameraClipsTest {
    @Test
    fun aCameraThatStartedLaterWaitsBeforeItPlays() {
        assertEquals(
            listOf(CameraClip(leadMs = 400, startMs = 0, endMs = null, visibleMs = null)),
            cameraClips(EditTimeline(10.0), 0.4),
        )
    }

    @Test
    fun aCameraThatStartedEarlierSkipsAhead() {
        assertEquals(
            listOf(CameraClip(leadMs = 0, startMs = 300, endMs = null, visibleMs = null)),
            cameraClips(EditTimeline(10.0), -0.3),
        )
    }

    @Test
    fun onlyClipsThatStartBeforeTheCameraWait() {
        val timeline = EditTimeline(10.0, listOf(EditRange(0.2, 1.0), EditRange(3.0, 5.0)))

        assertEquals(
            listOf(
                CameraClip(leadMs = 200, startMs = 0, endMs = 600, visibleMs = null),
                CameraClip(leadMs = 0, startMs = 2600, endMs = 4600, visibleMs = null),
            ),
            cameraClips(timeline, 0.4),
        )
    }

    @Test
    fun aClipThatEndsBeforeTheCameraStartsHidesTheCameraThroughout() {
        val timeline = EditTimeline(10.0, listOf(EditRange(0.0, 0.3), EditRange(1.0, 10.0)))

        assertEquals(
            listOf(
                CameraClip(leadMs = 300, startMs = 0, endMs = null, visibleMs = 0),
                CameraClip(leadMs = 0, startMs = 600, endMs = null, visibleMs = null),
            ),
            cameraClips(timeline, 0.4),
        )
    }

    @Test
    fun aCameraThatEndedIsClippedAndHidesAtItsEnd() {
        val clip = cameraClips(EditTimeline(10.0), 0.4, 2.0).single()

        assertEquals(CameraClip(leadMs = 400, startMs = 0, endMs = 2000, visibleMs = 2000), clip)
        assertTrue(clip.showsAt(0))
        assertTrue(clip.showsAt(1999))
        assertFalse(clip.showsAt(2000))
    }

    @Test
    fun aCameraThatEndedBeforeAClipNeverShowsThere() {
        val timeline = EditTimeline(10.0, listOf(EditRange(3.0, 5.0)))
        val clip = cameraClips(timeline, 0.4, 1.0).single()

        assertEquals(0L, clip.visibleMs)
        assertFalse(clip.showsAt(0))
    }

    @Test
    fun aCameraThatOpenedJustAfterTheScreenShowsItsFirstFrameFromTheStart() {
        val clip = cameraClips(EditTimeline(10.0), 0.038).single()

        assertTrue(clip.showsAt(-clip.leadMs))
        assertFalse(cameraClips(EditTimeline(10.0), 0.4).single().showsAt(-400))
    }

    @Test
    fun aClipWithNoCameraFootageNeverHoldsTheFirstFrame() {
        val timeline = EditTimeline(10.0, listOf(EditRange(0.0, 0.3), EditRange(1.0, 10.0)))

        assertFalse(cameraClips(timeline, 0.35).first().showsAt(-50))
    }
}
