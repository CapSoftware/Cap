package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class TimelineTest {
    private val cut =
        EditTimeline(20.0, listOf(EditRange(0.0, 6.0), EditRange(8.0, 12.0), EditRange(12.0, 20.0)))

    @Test
    fun theTimeUnderTheFingersStaysThereWhileTheScaleChanges() {
        val axis = TimelineAxis(time = 10.0, scale = 40.0, centre = 200.0)
        val finger = 320.0
        val held = axis.time(finger)

        val closer = axis.scaled(to = 100.0, around = finger)

        assertEquals(finger, closer.position(held), 1e-9)
        assertEquals(100.0, closer.scale, EXACT)
        assertEquals(axis.time(200.0), axis.scaled(100.0, 200.0).time, EXACT)
    }

    @Test
    fun theScaleRunsFromTheWholeVideoToSingleFrames() {
        val scale = TimelineScale(duration = 300.0, width = 412.0, tile = 36.0)
        assertTrue(300.0 * scale.minimum < 412.0 / 2)
        assertEquals(36.0, scale.maximum / 30.0, 1e-9)
        assertTrue(scale.initial in scale.minimum..scale.maximum)

        val blink = TimelineScale(duration = 0.1, width = 412.0, tile = 36.0)
        assertTrue(blink.minimum <= blink.maximum)
        assertEquals(blink.clamp(1.0), blink.minimum, EXACT)
    }

    @Test
    fun rulerLabelsNeverCrowd() {
        for (scale in listOf(0.6, 3.0, 17.0, 60.0, 400.0, 1080.0)) {
            val ruler = TimelineRuler(scale, spacing = 64.0)
            assertTrue("$scale", ruler.step * scale >= 64.0 || ruler.step == 600.0)
        }
        assertEquals(1.0, TimelineRuler(80.0, 64.0).step, EXACT)
        assertEquals(4, TimelineRuler(1.0, 5.0).first(from = 21.0))
        assertEquals(0, TimelineRuler(1.0, 5.0).first(from = -3.0))
    }

    @Test
    fun trimmingTheStartKeepsTheEndStill() {
        val drag = TrimDrag(cut, clip = 1, edge = TrimEdge.START, grabbed = 6.2)
        val source = drag.source(finger = 7.2)
        assertEquals(9.0, source, 1e-9)
        assertEquals(7.2, drag.finger(source), 1e-9)

        val trimmed = drag.trimmed(source)
        val before = TimelineAxis(6.0, 50.0, 200.0)
        val after = TimelineAxis(6.0 + drag.shift(trimmed), 50.0, 200.0)

        assertEquals(
            before.position(cut.spans[1].end),
            after.position(trimmed.spans[1].end),
            1e-9,
        )
        assertEquals(before.position(7.0), after.position(trimmed.spans[1].start), 1e-9)
    }

    @Test
    fun trimmingTheEndMovesOnlyWhatFollows() {
        val drag = TrimDrag(cut, clip = 0, edge = TrimEdge.END, grabbed = 6.0)
        val trimmed = drag.trimmed(drag.source(finger = 4.0))
        assertEquals(0.0, drag.shift(trimmed), EXACT)
        assertEquals(4.0, trimmed.spans[0].end, 1e-9)
        assertEquals(4.0, trimmed.spans[1].start, 1e-9)
    }

    @Test
    fun anEdgeLandsOnceAndLetsGoOnlyWhenTheFingerIsClearlyPast() {
        val snap = TimelineSnap(listOf(5.0, 9.0), origin = 9.0)
        assertEquals(4.0, snap.snap(4.0, reach = 0.2), EXACT)
        assertFalse(snap.landed)
        assertEquals(5.0, snap.snap(4.85, reach = 0.2), EXACT)
        assertTrue(snap.landed)
        assertEquals(5.0, snap.snap(5.1, reach = 0.2), EXACT)
        assertFalse(snap.landed)
        assertEquals(5.0, snap.snap(5.28, reach = 0.2), EXACT)
        assertEquals(5.35, snap.snap(5.35, reach = 0.2), EXACT)
        assertNull(snap.held)
        assertEquals(9.0, snap.snap(8.9, reach = 0.2), EXACT)
        assertFalse(snap.landed)
    }

    @Test
    fun crowdedTargetsLeaveRoomBetweenThem() {
        val snap = TimelineSnap(listOf(10.0, 12.0, 14.0), origin = 0.0)
        assertEquals(12.0, snap.snap(11.7, reach = 3.0), EXACT)
        assertEquals(12.0, snap.snap(12.5, reach = 3.0), EXACT)
        assertEquals(13.0, snap.snap(13.0, reach = 3.0), EXACT)
        assertEquals(14.0, snap.snap(16.5, reach = 3.0), EXACT)
    }

    @Test
    fun twoTargetsAsGoodAsInOnePlaceStillPull() {
        val snap = TimelineSnap(listOf(5.0, 5.001, 9.0), origin = 0.0)
        assertEquals(5.0, snap.snap(4.85, reach = 0.2), EXACT)
        assertEquals(6.0, snap.snap(6.0, reach = 0.2), EXACT)
        assertEquals(5.001, snap.snap(5.15, reach = 0.2), EXACT)
    }

    @Test
    fun trimTargetsStayInsideTheClipsReach() {
        val targets =
            TimelineTargets.trim(
                cut,
                clip = 1,
                edge = TrimEdge.START,
                playhead = 7.5,
                zooms = listOf(ZoomSegment(7.0, 9.0), ZoomSegment(15.0, 16.0)),
                silences = listOf(EditRange(6.5, 7.5), EditRange(11.95, 14.0)),
            )
        assertEquals(setOf(6.0, 8.0, 9.5, 9.0, 11.0, 6.5, 7.5), targets.toSet())
    }

    @Test
    fun blockTargetsAreInTheFinishedVideosTime() {
        val targets =
            TimelineTargets.block(
                cut,
                blocks = listOf(EditRange(1.0, 2.0), EditRange(13.0, 15.0)),
                moving = 0,
                playhead = 3.0,
                silences = listOf(EditRange(5.0, 9.0)),
            )
        assertEquals(setOf(0.0, 18.0, 3.0, 6.0, 10.0, 5.0, 7.0, 13.0, 15.0), targets.toSet())
    }

    @Test
    fun aBlockStopsAtItsNeighboursAndSnapsByEitherEnd() {
        val body = BlockDrag(BlockDrag.Part.BODY, EditRange(2.0, 4.0), 1.0, 9.0, 0.5, grabbed = 3.0)
        assertEquals(EditRange(1.0, 3.0), body.moved(0.0) { it })
        assertEquals(EditRange(7.0, 9.0), body.moved(20.0) { it })
        assertEquals(EditRange(4.0, 6.0), body.moved(4.9) { if (it in 5.8..6.2) 6.0 else it })

        val end = BlockDrag(BlockDrag.Part.END, EditRange(2.0, 4.0), 1.0, 9.0, 0.5, grabbed = 4.1)
        assertEquals(EditRange(2.0, 2.5), end.moved(0.0) { it })
        assertEquals(EditRange(2.0, 5.0), end.moved(5.1) { it })
    }

    @Test
    fun aLiftedClipMovesPastItsNeighboursAndBack() {
        val shuffle = ClipShuffle(count = 4, lifted = 1, pitch = 60.0)
        assertFalse(shuffle.drag(20.0))
        assertTrue(shuffle.drag(70.0))
        assertEquals(listOf(0, 2, 1, 3), shuffle.slots)
        assertTrue(shuffle.drag(500.0))
        assertEquals(3, shuffle.slot)
        assertTrue(shuffle.drag(-500.0))
        assertEquals(listOf(1, 0, 2, 3), shuffle.slots)
    }

    @Test
    fun movingAClipKeepsTheChosenOrderEverywhere() {
        val moved = checkNotNull(cut.moving(clipAt = 2, to = 0))
        assertEquals(
            listOf(EditRange(12.0, 20.0), EditRange(0.0, 6.0), EditRange(8.0, 12.0)),
            moved.clips,
        )
        assertEquals(18.0, moved.outputDuration, EXACT)
        assertEquals(12.0, moved.sourceTime(0.0), EXACT)
        assertEquals(1.0, moved.sourceTime(9.0), EXACT)
        assertEquals(9.0, moved.outputTime(1.0), EXACT)
        assertEquals(14.0, moved.outputTime(7.0), EXACT)
        assertEquals(listOf(EditRange(6.0, 8.0)), moved.removedRanges)
        assertEquals(0.0, moved.earliestStart(1), EXACT)
        assertEquals(8.0, moved.latestEnd(1), EXACT)
        assertEquals(12.0, moved.earliestStart(0), EXACT)
        assertNull(cut.moving(0, 0))
        assertNull(cut.moving(0, 3))

        val project =
            StudioProject(
                id = "p",
                title = "",
                createdAt = 0,
                recording = StudioRecording(20.0, StudioTrack(1080, 2340)),
                clips = cut.clips,
                zoomSegments = listOf(ZoomSegment(11.0, 13.0)),
            )
        val edited = project.editing(moved)
        assertEquals(moved.clips, edited.timeline.clips)
        assertEquals(listOf(ZoomSegment(1.0, 3.0)), edited.zoomSegments)
        assertEquals(
            listOf(EditRange(12.0, 20.0), EditRange(1.0, 6.0), EditRange(8.0, 12.0)),
            edited.cutting(listOf(EditRange(0.0, 1.0))).clips,
        )
        val captions =
            CaptionTrack(
                listOf(SpokenWord("one", 1.0, 1.5, 1.0), SpokenWord("two", 13.0, 13.5, 1.0)),
                moved,
            )
        assertEquals(listOf("two", "one"), captions.pages.flatMap { it.words }.map { it.text })
    }

    @Test
    fun overlappingClipsFromAnOldFileAreStillMerged() {
        val timeline = EditTimeline.arranged(10.0, listOf(EditRange(4.0, 9.0), EditRange(1.0, 5.0)))
        assertEquals(listOf(EditRange(1.0, 9.0)), timeline.clips)
    }

    @Test
    fun filmstripFramesAreSharedBetweenZoomLevels() {
        assertEquals(1, FilmstripPlan.step(0.01))
        assertEquals(32, FilmstripPlan.step(1.0))
        assertEquals(32, FilmstripPlan.step(1.9))
        assertEquals(64, FilmstripPlan.step(2.0))
        assertEquals(64, FilmstripPlan.slot(2.4, 32))
        assertEquals(2.0, FilmstripPlan.time(64), EXACT)
        assertTrue(300 * 32 / FilmstripPlan.overview(300.0) <= 12)
    }

    @Test
    fun theFilmstripStartsOnScreenThenFillsFromAnOverviewToTheRest() {
        val have = mutableSetOf<Int>()
        val clips = listOf(EditRange(0.0, 300.0))
        val visible = listOf(EditRange(100.0, 110.0))
        fun next(limit: Int = Int.MAX_VALUE) =
            FilmstripPlan.missing(300.0, visible, 32, clips, limit, has = { it in have })

        assertEquals(listOf(0, 105 * 32, 104 * 32, 106 * 32), next(4))
        have += next(4)
        assertTrue(next().all { it % FilmstripPlan.overview(300.0) == 0 })
        assertEquals(4, next(4).size)
        have += next()
        val screen = next()
        assertEquals((100..110).map { it * 32 }.toSet() - have, screen.toSet())
        assertEquals(103 * 32, screen.first())
        have += screen
        assertTrue(next().all { FilmstripPlan.time(it) in 90.0..120.0 })
        have += next()
        for (level in listOf(128, 64, 32)) {
            val rest = next()
            assertTrue(rest.isNotEmpty() && rest.all { it % level == 0 })
            have += rest
        }
        assertTrue(next().isEmpty())
        assertTrue(FilmstripPlan.missing(0.0, visible, 32, clips, 9, has = { false }).isEmpty())
    }

    @Test
    fun theFilmComesFromKeyFramesAndOnlyTheScreenGetsExactPictures() {
        assertEquals(64, FilmstripPlan.keyStep(2.0))
        assertEquals(64, FilmstripPlan.keyStep(2.1))
        assertEquals(32, FilmstripPlan.keyStep(1.0))
        assertEquals(1, FilmstripPlan.keyStep(0.0))
        val visible = listOf(EditRange(100.0, 110.0))
        fun film(exact: Boolean): List<Int> {
            val have = LinkedHashSet<Int>()
            while (true) {
                val next =
                    FilmstripPlan.missing(
                        300.0,
                        visible,
                        32,
                        listOf(EditRange(0.0, 300.0)),
                        limit = 6,
                        keys = 2.0,
                        exact = exact,
                        has = { it in have },
                    )
                if (next.isEmpty()) return have.toList()
                have += next
            }
        }
        val moving = film(exact = false)
        assertEquals((0..150).map { it * 64 }.toSet(), moving.toSet())
        val rested = film(exact = true)
        assertEquals((101..109 step 2).map { it * 32 }.toSet(), rested.toSet() - moving.toSet())
        val far = moving.indexOfFirst { it > 280 * 32 }
        assertTrue("$far", far < 24)
        assertEquals(64, FilmstripPlan.level(listOf(0, 64, 192), 32))
        assertEquals(32, FilmstripPlan.level(listOf(0, 64, 96), 32))
        assertEquals(FilmstripPlan.COARSEST, FilmstripPlan.level(listOf(0), 32))
    }

    @Test
    fun lanesThatDoNotFitTurnSlimBeforeTheyGo() {
        fun lanes(room: Double) = LaneRoom.heights(listOf(26.0, 22.0, 20.0), room, 6.0, 4.0, 4.0)
        assertEquals(listOf(26.0, 22.0, 20.0), lanes(86.0))
        assertEquals(listOf(26.0, 22.0, 4.0), lanes(85.0))
        assertEquals(listOf(26.0, 4.0, 4.0), lanes(48.0))
        assertEquals(listOf(4.0, 4.0, 4.0), lanes(26.0))
        assertEquals(listOf(4.0, 4.0), lanes(17.0))
        assertTrue(lanes(-3.0).isEmpty())
        assertTrue(LaneRoom.heights(emptyList(), 40.0, 6.0, 4.0, 4.0).isEmpty())
    }

    @Test
    fun aPeakIsTheLoudestMomentAtAnyZoom() {
        val levels = ByteArray(1000) { if (it == 640) 200.toByte() else 10 }
        val peaks = AudioPeaks(levels)
        assertEquals(20.0, peaks.duration, EXACT)
        for (width in listOf(0.1, 1.0, 7.0)) {
            assertEquals(200 / 255f, peaks.peak(12.8 - width / 2, 12.8 + width / 2), 0f)
        }
        assertEquals(10 / 255f, peaks.peak(3.0, 3.2), 0f)
        assertEquals(0f, peaks.peak(21.0, 22.0), 0f)
        assertEquals(0f, AudioPeaks(ByteArray(0)).peak(0.0, 1.0), 0f)
    }

    @Test
    fun peaksAndPausesComeFromTheSamples() {
        val rate = 8_000
        val samples =
            ShortArray(rate * 2 * 3) { index ->
                val second = index / 2 / (rate / 2)
                val loud = second != 2 && second != 3
                if (loud && index % 4 < 2) 16_000 else 40
            }
        val builder = AudioPeaks.Builder(rate, channels = 2)
        builder.add(samples, samples.size)
        val peaks = builder.build()

        assertEquals(3.0, peaks.duration, 0.03)
        assertTrue(peaks.peak(0.2, 0.4) > 0.6f)
        assertTrue(peaks.peak(1.2, 1.4) < 0.1f)
        val pause = peaks.pauses.single()
        assertEquals(1.0, pause.start, 0.03)
        assertEquals(2.0, pause.end, 0.03)
        assertTrue(AudioPeaks(ByteArray(500) { 90 }).pauses.isEmpty())
    }

    @Test
    fun filmMovesEveryFrameBetweenLateReports() {
        val clock = PlaybackClock(0.0)
        var reported = 0.0
        var previous = 0.0
        for (frame in 1..240) {
            if (frame % 3 == 0) reported = frame / 60.0
            val time = clock.advance(1 / 60.0, reported, limit = 10.0)
            if (frame < 3) assertEquals(0.0, time, EXACT)
            else
                assertTrue(
                    "$frame moved ${time - previous}",
                    time > previous && time - previous < 0.021,
                )
            previous = time
        }
        assertEquals(4.0, previous, 0.05)
        assertEquals(8.0, clock.advance(1 / 60.0, 8.0, limit = 10.0), EXACT)
        assertEquals(10.0, clock.advance(0.05, 10.0, limit = 10.0).coerceAtLeast(10.0), EXACT)
    }

    @Test
    fun filmWaitsForAPlayerThatHasNotStarted() {
        val clock = PlaybackClock(3.0)
        repeat(60) { assertEquals(3.0, clock.advance(1 / 60.0, 3.0, limit = 10.0), EXACT) }
        clock.advance(1 / 60.0, 3.02, limit = 10.0)
        repeat(120) { clock.advance(1 / 60.0, 3.02, limit = 10.0) }
        assertEquals(3.02, clock.time, 0.001)
    }

    @Test
    fun undoKnowsWhatItTakesBack() {
        val project =
            StudioProject(
                id = "p",
                title = "",
                createdAt = 0,
                recording = StudioRecording(20.0, StudioTrack(1080, 2340)),
            )
        val split = project.editing(checkNotNull(project.timeline.splitting(8.0)))
        val moved = split.editing(checkNotNull(split.timeline.moving(0, 1)))
        val trimmed = split.editing(split.timeline.trimmingEnd(0, 5.0))
        val zoomed = checkNotNull(project.addingZoom(3.0))
        assertEquals(StudioChange.SPLIT, StudioChange.between(project, split))
        assertEquals(StudioChange.MOVE_CLIP, StudioChange.between(split, moved))
        assertEquals(StudioChange.TRIM, StudioChange.between(split, trimmed))
        assertEquals(
            StudioChange.SPEED,
            StudioChange.between(split, split.changingSpeed(1, 2.0)),
        )
        val fast = split.changingSpeed(2.0)
        assertEquals(
            StudioChange.TRIM,
            StudioChange.between(fast, fast.editing(fast.timeline.trimmingEnd(0, 5.0))),
        )
        assertEquals(
            StudioChange.DELETE_CLIP,
            StudioChange.between(split, split.editing(checkNotNull(split.timeline.deleting(0)))),
        )
        assertEquals(
            StudioChange.CUT,
            StudioChange.between(project, project.cutting(listOf(EditRange(4.0, 5.0)))),
        )
        assertEquals(StudioChange.ADD_ZOOM, StudioChange.between(project, zoomed))
        assertEquals(
            StudioChange.MOVE_ZOOM,
            StudioChange.between(zoomed, zoomed.movingZoom(0, 4.0, 6.0)),
        )
        assertEquals(
            StudioChange.DELETE_ZOOM,
            StudioChange.between(zoomed, zoomed.deletingZoom(0)),
        )
        assertEquals(
            StudioChange.CAMERA,
            StudioChange.between(project, project.copy(camera = CameraConfiguration(hide = true))),
        )
        val history = UndoHistory(project).applying(split)
        assertEquals(project, history.previous)
        assertEquals(split, checkNotNull(history.undone()).next)
    }

    @Test
    fun aDraggedTimeShowsTenths() {
        assertEquals("0:12.4", CapFormat.precise(12.46))
        assertEquals("0:01.0", CapFormat.precise(1.0))
        assertEquals("1:02:03.9", CapFormat.precise(3723.9))
        assertEquals("0:00.0", CapFormat.precise(-1.0))
    }

    @Test
    fun theLevelBetweenTwoMomentsIsBetweenTheirLevels() {
        val peaks = AudioPeaks(byteArrayOf(0, 100, 100))
        assertEquals(50 / 255f, peaks.level(0.02), 1e-4f)
        assertEquals(100 / 255f, peaks.level(0.04), 1e-4f)
        assertEquals(0f, peaks.level(9.0), 0f)
    }

    @Test
    fun aFastClipIsShorterAndTrimsUnderTheFinger() {
        val timeline =
            EditTimeline.arranged(20.0, listOf(EditRange(10.0, 20.0, 2.0), EditRange(0.0, 10.0)))
        val (fast, slow) = timeline.spans
        assertEquals(5.0, fast.end, EXACT)
        assertEquals(15.0, slow.end, EXACT)
        assertEquals(2.0, fast.rate, EXACT)
        assertEquals(14.0, fast.sourceAt(2.0), EXACT)
        val drag = TrimDrag(timeline, 0, TrimEdge.END, grabbed = 5.2)
        val trimmed = drag.trimmed(drag.source(4.2))
        assertEquals(18.0, trimmed.clips[0].end, EXACT)
        assertEquals(4.0, trimmed.spans[0].end, EXACT)
        assertEquals(2.0, trimmed.clips[0].speed, EXACT)
    }

    private companion object {
        const val EXACT = 1e-9
    }

    @Test
    fun aStretchOfTheRecordingIsJoinedAcrossSplitsAndPartedByCutsAndMoves() {
        val split =
            EditTimeline(10.0, listOf(EditRange(0.0, 4.0), EditRange(4.0, 10.0, speed = 2.0)))
        assertEquals(listOf(EditRange(3.0, 5.0)), split.played(3.0, 6.0))
        val moved = EditTimeline.arranged(10.0, listOf(EditRange(5.0, 10.0), EditRange(0.0, 4.0)))
        assertEquals(
            listOf(EditRange(0.0, 1.0), EditRange(8.0, 9.0)),
            moved.played(3.0, 6.0),
        )
        assertEquals(emptyList<EditRange>(), moved.played(4.0, 5.0))
    }

    @Test
    fun aTrackIsOnlyShownWhenItIsNotThereAllTheTime() {
        val whole = EditTimeline(10.0)
        assertEquals(emptyList<EditRange>(), whole.playedInPart(0.1, 9.9))
        assertEquals(listOf(EditRange(0.0, 4.0)), whole.playedInPart(0.0, 4.0))
        assertEquals(listOf(EditRange(6.0, 10.0)), whole.playedInPart(6.0, Double.MAX_VALUE))
    }

    @Test
    fun zoomsStayInPlayingOrderWhenClipsSwapAndCanStillBeMoved() {
        val cut =
            StudioProject(
                    "a",
                    "",
                    0,
                    StudioRecording(10.0, StudioTrack(100, 200)),
                    zoomSegments = listOf(ZoomSegment(1.0, 2.0), ZoomSegment(6.0, 8.0)),
                )
                .let { it.editing(checkNotNull(it.timeline.splitting(5.0))) }
        val swapped = cut.editing(checkNotNull(cut.timeline.moving(0, 1)))
        assertEquals(listOf(1.0, 6.0), swapped.zoomSegments.map { it.start })
        assertEquals(listOf(3.0, 7.0), swapped.zoomSegments.map { it.end })
        val moved = swapped.movingZoom(0, 2.0, 4.0)
        assertEquals(2.0, moved.zoomSegments.first().start, 1e-9)
    }

    @Test
    fun editingByWordsHasItsOwnNamesForUndo() {
        val plain = StudioProject("a", "", 0, StudioRecording(10.0, StudioTrack(100, 200)))
        val cut = plain.cutting(listOf(EditRange(4.0, 5.0)))
        assertEquals(
            StudioChange.BRING_BACK,
            StudioChange.between(cut, cut.restoring(EditRange(4.0, 5.0))),
        )
        val fixed = plain.copy(wordFixes = listOf(WordFix(1.0, "cat", "Cap")))
        assertEquals(StudioChange.FIX_WORD, StudioChange.between(plain, fixed))
    }

    @Test
    fun hidingSomethingHasItsOwnNamesForUndo() {
        val plain = StudioProject("a", "", 0, StudioRecording(10.0, StudioTrack(100, 200)))
        val area =
            HiddenArea("one", 1.0, 5.0, listOf(HideKey(1.0, HideBox(0.1, 0.1, 0.2, 0.1), true)))
        val hidden = plain.hiding(area)
        assertEquals(StudioChange.HIDE, StudioChange.between(plain, hidden))
        val shorter = hidden.trimmingHidden("one", 2.0, 5.0)
        assertEquals(StudioChange.RETIME_HIDDEN, StudioChange.between(hidden, shorter))
        fun changed(change: (HiddenArea) -> HiddenArea) =
            StudioChange.between(hidden, hidden.changingHidden("one", change))
        val lower = HideBox(0.1, 0.3, 0.2, 0.1)
        assertEquals(StudioChange.MOVE_HIDDEN, changed { it.moving(1.0, lower) })
        assertEquals(
            StudioChange.RESIZE_HIDDEN,
            changed { it.resizing(1.0, HideBox(0.1, 0.1, 0.3, 0.1)) },
        )
        assertEquals(StudioChange.RESTYLE_HIDDEN, changed { it.copy(style = HideStyle.SOLID) })
        assertEquals(StudioChange.UNHIDE, StudioChange.between(hidden, plain))
    }
}
