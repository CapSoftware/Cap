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

    @Test
    fun anExportCameraSequenceFillsTheTimeAfterTheCameraEnds() {
        assertEquals(
            listOf(
                CameraSequencePiece.Gap(300),
                CameraSequencePiece.Hold(100),
                CameraSequencePiece.Media(0, 2000),
                CameraSequencePiece.Gap(7600),
            ),
            cameraSequencePieces(listOf(EditRange(0.0, 10.0)), 0.4, 2.0),
        )
    }

    @Test
    fun anExportCameraSequenceStaysAsLongAsItsScreenClip() {
        val pieces = cameraSequencePieces(listOf(EditRange(0.0, 10.0)), -0.3, 2.0)

        assertEquals(
            listOf(CameraSequencePiece.Media(300, 2000), CameraSequencePiece.Gap(8300)),
            pieces,
        )
        assertEquals(10_000L, pieces.sumOf { it.durationMs })
    }

    @Test
    fun anExportCameraSequenceIsAllGapWhereTheCameraHasNoFootage() {
        assertEquals(
            listOf(CameraSequencePiece.Gap(10_000)),
            cameraSequencePieces(listOf(EditRange(0.0, 10.0)), 11.0, null),
        )
    }

    @Test
    fun theCameraWaitsOnlyWhereItsClipStartsBeforeTheCameraDid() {
        val clips = listOf(EditRange(0.2, 1.0), EditRange(3.0, 5.0))

        assertTrue(!cameraCovers(clips, 0.4, 0.05))
        assertTrue(cameraCovers(clips, 0.4, 0.2))
        assertTrue(cameraCovers(clips, 0.4, 0.9))
    }

    @Test
    fun theCameraHidesAgainWhereItsFootageEnds() {
        val clips = listOf(EditRange(0.0, 10.0))

        assertTrue(cameraCovers(clips, 0.4, 0.5, 2.0))
        assertFalse(cameraCovers(clips, 0.4, 2.5, 2.0))
        assertTrue(cameraCovers(clips, -0.3, 1.6, 2.0))
        assertFalse(cameraCovers(clips, -0.3, 1.7, 2.0))
    }

    @Test
    fun anExportHoldsTheCameraFirstFrameUntilACameraThatOpenedLateStarts() {
        val clips = listOf(EditRange(0.0, 10.0))

        assertEquals(
            listOf(
                CameraSequencePiece.Hold(38),
                CameraSequencePiece.Media(0, 2000),
                CameraSequencePiece.Gap(7962),
            ),
            cameraSequencePieces(clips, 0.038, 2.0),
        )
        assertTrue(cameraCovers(clips, 0.038, 0.0, 2.0))
        assertTrue(cameraCovers(clips, 0.038, 0.02, 2.0))
    }

    @Test
    fun anExportHoldsTheFirstFrameOnlyForTheLastMomentBeforeTheCameraStarts() {
        val clips = listOf(EditRange(0.0, 10.0))

        assertFalse(cameraCovers(clips, 0.4, 0.25, 2.0))
        assertTrue(cameraCovers(clips, 0.4, 0.35, 2.0))
    }

    @Test
    fun anExportNeverHoldsTheFirstFrameOfAClipWithNoCameraFootage() {
        val clips = listOf(EditRange(0.0, 0.3), EditRange(1.0, 10.0))

        assertEquals(
            CameraSequencePiece.Gap(300),
            cameraSequencePieces(clips, 0.35, 2.0).first(),
        )
        assertFalse(cameraCovers(clips, 0.35, 0.29, 2.0))
    }

    @Test
    fun anExportWithoutAStillLeavesTheLeadEmpty() {
        val clips = listOf(EditRange(0.0, 10.0))

        assertEquals(
            CameraSequencePiece.Gap(38),
            cameraSequencePieces(clips, 0.038, 2.0, holdMs = 0).first(),
        )
        assertFalse(cameraCovers(clips, 0.038, 0.0, 2.0, holdMs = 0))
    }

    @Test
    fun aTrimmedStartAfterTheCameraNeverWaits() {
        val clips = listOf(EditRange(3.0, 5.0))

        assertTrue(cameraCovers(clips, 0.4, 0.0))
        assertTrue(cameraCovers(clips, 0.4, 0.3))
    }
}
