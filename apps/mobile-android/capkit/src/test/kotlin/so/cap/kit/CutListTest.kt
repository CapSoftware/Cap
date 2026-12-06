package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class CutListTest {
    private fun project(
        duration: Double = 10.0,
        clips: List<EditRange>? = null,
        zooms: List<ZoomSegment> = emptyList(),
    ) =
        StudioProject(
                id = "p",
                title = "Studio",
                createdAt = 0,
                recording = StudioRecording(duration, StudioTrack(1080, 1920), microphone = true),
            )
            .let { if (clips == null) it else it.copy(clips = clips) }
            .copy(zoomSegments = zooms)

    private fun assertZoom(start: Double, end: Double, zoom: ZoomSegment) {
        assertEquals(start, zoom.start, 1e-9)
        assertEquals(end, zoom.end, 1e-9)
    }

    @Test
    fun suggestsSilencesForRemovalAndFillersForReview() {
        val words =
            listOf(
                SpokenWord("So,", 0.2, 0.5, 0.9),
                SpokenWord("um,", 0.9, 1.2, 0.6),
                SpokenWord("today", 1.3, 1.7, 0.9),
            )

        val cuts =
            CutList.build(
                EditTimeline(10.0),
                listOf(EditRange(4.0, 6.0)),
                words,
                removeFillers = false,
            )

        assertEquals(
            listOf(
                Cut(0.85, 1.25, CutKind.FILLER, "um,", remove = false),
                Cut(4.0, 6.0, CutKind.SILENCE, "", remove = true),
            ),
            cuts.map {
                it.copy(
                    start = Math.round(it.start * 100) / 100.0,
                    end = Math.round(it.end * 100) / 100.0,
                )
            },
        )
        assertTrue(
            CutList.build(EditTimeline(10.0), emptyList(), words, removeFillers = true)
                .single()
                .remove
        )
    }

    @Test
    fun aFillerCutNeverReachesIntoTheNextWord() {
        val words = listOf(SpokenWord("uh", 1.0, 1.3, 0.5), SpokenWord("right", 1.32, 1.6, 0.9))

        val cut =
            CutList.build(EditTimeline(10.0), emptyList(), words, removeFillers = true).single()

        assertEquals(0.95, cut.start, 1e-9)
        assertEquals(1.32, cut.end, 1e-9)
    }

    @Test
    fun aFillerWithNoDurationIsWidenedToTheGapBetweenItsNeighbours() {
        val words =
            listOf(
                SpokenWord("so", 33.0, 33.6, 0.9),
                SpokenWord("um", 34.0, 34.0, 0.5),
                SpokenWord("anyway", 34.4, 34.8, 0.9),
            )

        val cut =
            CutList.build(EditTimeline(60.0), emptyList(), words, removeFillers = false).single()

        assertEquals(33.6, cut.start, 1e-9)
        assertEquals(34.4, cut.end, 1e-9)
        assertFalse(cut.uncertain)
        assertFalse(cut.remove)
    }

    @Test
    fun aFillerWithNoDurationAndNoGapAroundItIsOnlyMarkedAsUncertain() {
        val words =
            listOf(
                SpokenWord("so", 45.5, 46.0, 0.9),
                SpokenWord("uh", 46.0, 46.0, 0.5),
                SpokenWord("yes", 46.0, 46.4, 0.9),
            )

        val cut =
            CutList.build(EditTimeline(60.0), emptyList(), words, removeFillers = true).single()

        assertTrue(cut.uncertain)
        assertFalse(cut.remove)
        assertEquals(46.0, cut.start, 1e-9)
        assertEquals(46.0, cut.end, 1e-9)
    }

    @Test
    fun aFillerWithNoDurationNextToAnUntimedWordIsOnlyMarkedAsUncertain() {
        val words =
            listOf(
                SpokenWord("So", 33.0, 33.0, 0.9),
                SpokenWord("um", 34.0, 34.0, 0.5),
                SpokenWord("anyway", 34.8, 35.2, 0.9),
            )

        val cut =
            CutList.build(EditTimeline(60.0), emptyList(), words, removeFillers = false).single()

        assertTrue(cut.uncertain)
        assertEquals(34.0, cut.start, 1e-9)
        assertEquals(34.0, cut.end, 1e-9)
    }

    @Test
    fun aFillerWithNoDurationBeforeALongPauseIsOnlyMarkedAsUncertain() {
        val words =
            listOf(
                SpokenWord("so", 33.0, 33.4, 0.9),
                SpokenWord("um", 34.0, 34.0, 0.5),
                SpokenWord("anyway", 40.0, 40.3, 0.9),
            )

        val cut =
            CutList.build(EditTimeline(60.0), emptyList(), words, removeFillers = false).single()

        assertTrue(cut.uncertain)
        assertEquals(0.0, cut.end - cut.start, 1e-9)
    }

    @Test
    fun overlappingCutsAreCountedOnceInTheRemovedTime() {
        val cuts =
            listOf(
                Cut(1.0, 3.0, CutKind.SILENCE, "", remove = true),
                Cut(2.0, 4.0, CutKind.FILLER, "um", remove = true),
                Cut(5.0, 6.0, CutKind.SILENCE, "", remove = false),
            )

        assertEquals(3.0, CutList.removedSeconds(cuts), 1e-9)
    }

    @Test
    fun onlySuggestsCutsInsideTheKeptClips() {
        val timeline = EditTimeline(10.0, listOf(EditRange(0.0, 3.0), EditRange(5.0, 10.0)))

        val cuts =
            CutList.build(
                timeline,
                listOf(EditRange(2.0, 6.0), EditRange(3.2, 4.8)),
                listOf(SpokenWord("um", 3.5, 3.8, 0.5)),
                removeFillers = true,
            )

        assertEquals(listOf(EditRange(2.0, 3.0), EditRange(5.0, 6.0)), cuts.map { it.range })
    }

    @Test
    fun cuttingSubtractsRangesFromTheClips() {
        val cut = project().cutting(listOf(EditRange(6.0, 6.5), EditRange(2.0, 3.0)))

        assertEquals(
            listOf(EditRange(0.0, 2.0), EditRange(3.0, 6.0), EditRange(6.5, 10.0)),
            cut.clips,
        )
    }

    @Test
    fun cuttingAcrossAClipBoundaryTrimsBothClips() {
        val cut =
            project(clips = listOf(EditRange(0.0, 4.0), EditRange(5.0, 10.0)))
                .cutting(listOf(EditRange(3.0, 6.0)))

        assertEquals(listOf(EditRange(0.0, 3.0), EditRange(6.0, 10.0)), cut.clips)
    }

    @Test
    fun zoomsAfterACutMoveEarlierByTheRemovedTime() {
        val cut =
            project(zooms = listOf(ZoomSegment(1.0, 1.8), ZoomSegment(5.0, 7.0)))
                .cutting(listOf(EditRange(2.0, 3.0)))

        assertZoom(1.0, 1.8, cut.zoomSegments[0])
        assertZoom(4.0, 6.0, cut.zoomSegments[1])
    }

    @Test
    fun aZoomSpanningACutShrinksByTheRemovedTime() {
        val cut =
            project(zooms = listOf(ZoomSegment(1.0, 4.0, 2.0, 0.2, 0.8)))
                .cutting(listOf(EditRange(2.0, 3.0)))

        assertEquals(ZoomSegment(1.0, 3.0, 2.0, 0.2, 0.8), cut.zoomSegments.single())
    }

    @Test
    fun aZoomInsideACutIsDropped() {
        val cut =
            project(zooms = listOf(ZoomSegment(2.0, 2.8), ZoomSegment(6.0, 7.0)))
                .cutting(listOf(EditRange(1.5, 3.0)))

        assertEquals(1, cut.zoomSegments.size)
        assertZoom(4.5, 5.5, cut.zoomSegments.single())
    }

    @Test
    fun zoomsAreRemappedThroughAnEarlierTrim() {
        val trimmed =
            project(clips = listOf(EditRange(1.0, 10.0)), zooms = listOf(ZoomSegment(5.0, 7.0)))

        val cut = trimmed.cutting(listOf(EditRange(2.0, 3.0)))

        assertEquals(listOf(EditRange(1.0, 2.0), EditRange(3.0, 10.0)), cut.clips)
        assertZoom(4.0, 6.0, cut.zoomSegments.single())
        assertEquals(8.0, cut.timeline.outputDuration, 1e-9)
    }

    @Test
    fun aZoomEndingInsideTheLastCutEndsAtTheNewLength() {
        val cut =
            project(zooms = listOf(ZoomSegment(7.0, 10.0))).cutting(listOf(EditRange(9.0, 10.0)))

        assertZoom(7.0, 9.0, cut.zoomSegments.single())
        assertEquals(9.0, cut.timeline.outputDuration, 1e-9)
    }

    @Test
    fun cuttingEverythingLeavesTheProjectAlone() {
        val original = project(zooms = listOf(ZoomSegment(1.0, 2.0)))

        assertEquals(original, original.cutting(listOf(EditRange(0.0, 10.0))))
        assertEquals(original, original.cutting(emptyList()))
    }
}
