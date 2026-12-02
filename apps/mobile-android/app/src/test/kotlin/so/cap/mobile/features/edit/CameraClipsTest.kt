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
            listOf(CameraClip(leadMs = 400, startMs = 0, endMs = null)),
            cameraClips(EditTimeline(10.0), 0.4),
        )
    }

    @Test
    fun aCameraThatStartedEarlierSkipsAhead() {
        assertEquals(
            listOf(CameraClip(leadMs = 0, startMs = 300, endMs = null)),
            cameraClips(EditTimeline(10.0), -0.3),
        )
    }

    @Test
    fun onlyClipsThatStartBeforeTheCameraWait() {
        val timeline = EditTimeline(10.0, listOf(EditRange(0.2, 1.0), EditRange(3.0, 5.0)))

        assertEquals(
            listOf(
                CameraClip(leadMs = 200, startMs = 0, endMs = 600),
                CameraClip(leadMs = 0, startMs = 2600, endMs = 4600),
            ),
            cameraClips(timeline, 0.4),
        )
    }

    @Test
    fun aClipThatEndsBeforeTheCameraStartsHidesTheCameraThroughout() {
        val timeline = EditTimeline(10.0, listOf(EditRange(0.0, 0.3), EditRange(1.0, 10.0)))

        assertEquals(
            listOf(
                CameraClip(leadMs = 300, startMs = 0, endMs = null),
                CameraClip(leadMs = 0, startMs = 600, endMs = null),
            ),
            cameraClips(timeline, 0.4),
        )
    }

    @Test
    fun theCameraWaitsOnlyWhereItsClipStartsBeforeTheCameraDid() {
        val clips = listOf(EditRange(0.2, 1.0), EditRange(3.0, 5.0))

        assertTrue(cameraWaits(clips, 0.4, 0.1))
        assertFalse(cameraWaits(clips, 0.4, 0.2))
        assertFalse(cameraWaits(clips, 0.4, 0.9))
    }

    @Test
    fun aTrimmedStartAfterTheCameraNeverWaits() {
        val clips = listOf(EditRange(3.0, 5.0))

        assertFalse(cameraWaits(clips, 0.4, 0.0))
        assertFalse(cameraWaits(clips, 0.4, 0.3))
    }
}
