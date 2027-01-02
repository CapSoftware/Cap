package so.cap.mobile.features.studio

import java.io.IOException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.cancel
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import so.cap.kit.AspectRatio
import so.cap.kit.CameraPosition
import so.cap.kit.CameraXPosition
import so.cap.kit.CameraYPosition
import so.cap.kit.CapInPicture
import so.cap.kit.EditRange
import so.cap.kit.EditTimeline
import so.cap.kit.LumaFrame
import so.cap.kit.ReframeOverride
import so.cap.kit.SocialAspect
import so.cap.kit.StudioChange
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack
import so.cap.kit.StudioZoom
import so.cap.kit.TrimEdge
import so.cap.kit.ZoomSegment
import so.cap.kit.reframed
import so.cap.mobile.app.ModelClock
import so.cap.mobile.features.edit.PreviewPlayback

class StudioEditorModelTest {
    private val clock = ModelClock()
    private val saved = mutableListOf<StudioProject>()

    private fun project(vararg zooms: ZoomSegment) =
        StudioProject(
            id = "p",
            title = "Studio Recording",
            createdAt = 0,
            recording = StudioRecording(20.0, StudioTrack(1080, 2340)),
            zoomSegments = zooms.toList(),
        )

    private fun model(vararg zooms: ZoomSegment) = opened(project(*zooms))

    private fun opened(project: StudioProject, scope: CoroutineScope = clock.scope) =
        StudioEditorModel(project, scope) { saved += it }

    private fun screen(typing: Boolean): List<LumaFrame> {
        val pixels = ByteArray(WIDTH * HEIGHT) { 235.toByte() }
        fun fill(x: Int, y: Int, w: Int, h: Int, luma: Int) {
            for (row in y until y + h) for (col in x until x + w) pixels[row * WIDTH + col] =
                luma.toByte()
        }
        fill(FIELD_LEFT, FIELD_TOP, FIELD_WIDTH, FIELD_HEIGHT, 250)
        return List(FRAMES) { step ->
            val typed = step - TYPING_FROM
            if (typing && typed in 0 until CHARACTERS) fill(12 + typed * 6, 63, 4, 8, 30)
            LumaFrame(step * STEP, WIDTH, HEIGHT, pixels.copyOf())
        }
    }

    private suspend fun analyse(frames: List<LumaFrame>, report: (Float) -> Unit) =
        findZooms(DURATION, report) { emit -> frames.forEach(emit) }

    private fun ZoomSegment.isOnTheField() =
        x * WIDTH in FIELD_LEFT.toDouble()..(FIELD_LEFT + FIELD_WIDTH).toDouble() &&
            y * HEIGHT in FIELD_TOP.toDouble()..(FIELD_TOP + FIELD_HEIGHT).toDouble()

    @Test
    fun suggestionsArriveWithoutMovingTheSelectedZoom() {
        val model = model(ZoomSegment(10.0, 12.0))
        val frames = screen(typing = true)
        val resume = CompletableDeferred<Unit>()
        model.suggestZooms { report ->
            findZooms(DURATION, report) { emit ->
                frames.take(HALF).forEach(emit)
                resume.await()
                frames.drop(HALF).forEach(emit)
            }
        }
        assertEquals(
            StudioEditorModel.ZoomAnalysis.Running((frames[HALF - 1].time / DURATION).toFloat()),
            model.analysis,
        )
        model.choose(StudioEditorModel.Tool.ZOOM)
        model.select(TimelineSelection.Zoom(0))

        resume.complete(Unit)

        val (suggestion, kept) = model.project.zoomSegments
        assertTrue(suggestion.suggested)
        assertTrue("$suggestion", suggestion.isOnTheField() && suggestion.end <= kept.start)
        assertEquals(ZoomSegment(10.0, 12.0), kept)
        assertEquals(1, model.selectedZoom)
        assertEquals(StudioEditorModel.ZoomAnalysis.Finished(1), model.analysis)
        assertEquals(model.project, saved.last())
    }

    @Test
    fun aSelectedZoomIsDeletedInOneUndoStepAndComesBack() {
        val zooms = arrayOf(ZoomSegment(1.0, 3.0, suggested = true), ZoomSegment(5.0, 7.0))
        val model = model(*zooms)
        model.select(TimelineSelection.Zoom(1))

        model.deleteZoom()

        assertEquals(listOf(zooms[0]), model.project.zoomSegments)
        assertEquals(TimelineSelection.Nothing, model.selection)
        model.undo()
        assertEquals(zooms.toList(), model.project.zoomSegments)
        assertFalse(model.canUndo)
    }

    @Test
    fun selectingAPausedZoomShowsItFullyIn() {
        val model = model(ZoomSegment(4.0, 8.0, amount = 2.0))

        model.select(TimelineSelection.Zoom(0))

        assertEquals(1f, model.zoom.progress.toFloat(), 0.001f)
        model.seek(6.0)
        model.select(TimelineSelection.Nothing)
        model.select(TimelineSelection.Zoom(0))
        assertEquals(6.0, model.outputTime, 0.0)
    }

    @Test
    fun selectingAZoomRemembersWhatWasOnScreen() {
        val model = model(ZoomSegment(4.0, 8.0, amount = 2.0))

        model.select(TimelineSelection.Zoom(0))

        assertEquals(StudioZoom.NONE, model.zoomBefore)
        model.select(TimelineSelection.Nothing)
        assertNull(model.zoomBefore)
    }

    @Test
    fun selectingSomethingClosesTheToolAndAToolClearsTheSelection() {
        val model = model(ZoomSegment(4.0, 8.0))
        model.choose(StudioEditorModel.Tool.BACKGROUND)
        model.select(TimelineSelection.Zoom(0))
        assertNull(model.tool)

        model.choose(StudioEditorModel.Tool.SHAPE)

        assertEquals(TimelineSelection.Nothing, model.selection)
        assertEquals(StudioEditorModel.Tool.SHAPE, model.tool)
    }

    @Test
    fun theCameraIsOnlySelectableWhenThereIsOne() {
        val without = model()
        without.choose(StudioEditorModel.Tool.CAMERA)
        assertEquals(TimelineSelection.Nothing, without.selection)

        reframing.choose(StudioEditorModel.Tool.CAMERA)
        assertEquals(TimelineSelection.Camera, reframing.selection)
        assertNull(reframing.tool)
    }

    @Test
    fun playRepeatsTheSelectedZoomUntilItIsLetGo() {
        val model = model(ZoomSegment(4.0, 8.0))
        model.select(TimelineSelection.Zoom(0))
        model.togglePlay()

        model.played(8.0)

        assertEquals(4.0, model.outputTime, 0.0)
        assertTrue(model.isPlaying)
        model.select(TimelineSelection.Nothing)
        model.played(8.5)
        assertEquals(8.5, model.outputTime, 0.0)
        assertTrue(model.isPlaying)
    }

    @Test
    fun aClipThatRunsToTheEndRepeatsFromItsOwnStart() {
        val model = model()
        model.seek(10.0)
        model.split()
        model.togglePlay()

        model.ended()

        assertEquals(10.0, model.outputTime, 0.0)
        assertTrue(model.isPlaying)
    }

    @Test
    fun aFrameStepPausesAndMovesByExactlyOneFrame() {
        val model = model()
        model.seek(2.0)
        model.togglePlay()

        model.step(1)

        assertFalse(model.isPlaying)
        assertEquals(61.0 / 30, model.outputTime, 0.0001)
        model.step(-2)
        assertEquals(59.0 / 30, model.outputTime, 0.0001)
        model.seek(0.0)
        model.step(-1)
        assertEquals(0.0, model.outputTime, 0.0)
    }

    private fun StudioEditorModel.suggestUntilStopped(stopped: CompletableDeferred<Unit>) =
        suggestZooms {
            try {
                CompletableDeferred<List<ZoomSegment>>().await()
            } finally {
                stopped.complete(Unit)
            }
        }

    @Test
    fun stoppingTheAnalysisLeavesTheProjectAlone() {
        val model = model()
        val stopped = CompletableDeferred<Unit>()
        model.suggestUntilStopped(stopped)
        model.stopSuggesting()
        assertTrue(stopped.isCompleted)
        assertEquals(StudioEditorModel.ZoomAnalysis.Idle, model.analysis)
        assertTrue(saved.isEmpty())
    }

    @Test
    fun leavingTheEditorStopsTheAnalysis() {
        val model = model()
        val stopped = CompletableDeferred<Unit>()
        model.suggestUntilStopped(stopped)
        clock.scope.cancel()
        assertTrue(stopped.isCompleted)
        assertEquals(StudioEditorModel.ZoomAnalysis.Idle, model.analysis)
        assertTrue(saved.isEmpty())
    }

    @Test
    fun anAnalysisCutShortRunsAgainOnReturnButNotOnceItHasFinished() {
        val leaving = CoroutineScope(clock.dispatcher)
        val stopped = CompletableDeferred<Unit>()
        opened(project(), leaving).suggestZoomsOnOpen {
            try {
                awaitCancellation()
            } finally {
                stopped.complete(Unit)
            }
        }
        leaving.cancel()
        assertTrue(stopped.isCompleted)
        assertTrue(saved.isEmpty())

        val returned = opened(project())
        returned.suggestZoomsOnOpen { report -> analyse(screen(typing = true), report) }
        assertEquals(StudioEditorModel.ZoomAnalysis.Finished(1), returned.analysis)
        assertTrue(returned.project.zoomSegments.single().isOnTheField())
        returned.choose(StudioEditorModel.Tool.ZOOM)
        returned.select(TimelineSelection.Zoom(0))
        returned.deleteZoom()
        assertEquals(emptyList<ZoomSegment>(), saved.last().zoomSegments)
        assertTrue(saved.last().zoomsSuggested)

        var analysedAgain = false
        val reopened = opened(saved.last())
        reopened.suggestZoomsOnOpen { report ->
            analysedAgain = true
            analyse(screen(typing = true), report)
        }
        assertFalse(analysedAgain)
        assertEquals(StudioEditorModel.ZoomAnalysis.Idle, reopened.analysis)
        assertEquals(emptyList<ZoomSegment>(), reopened.project.zoomSegments)
    }

    @Test
    fun zoomsAddedOnOpeningAreSaidOnceAndTakenBackWithOneTap() {
        val model = model()
        model.suggestZoomsOnOpen { report -> analyse(screen(typing = true), report) }
        assertEquals(1, model.project.zoomSegments.size)
        assertEquals(StudioEditorModel.Note.Prepared(1, endLeftOut = false), model.note)
        assertFalse(model.canUndo)
        model.undoNote()
        assertNull(model.note)
        assertTrue(model.canUndo)
        assertEquals(emptyList<ZoomSegment>(), model.project.zoomSegments)
        assertTrue(model.project.zoomsSuggested)
        assertTrue(saved.last().zoomsSuggested)
    }

    private fun stoppedFromCap(): StudioProject {
        val project = project()
        val end = project.recording.duration
        return project.copy(
            recording =
                project.recording.copy(cap = CapInPicture(listOf(EditRange(end - 1.5, end))))
        )
    }

    @Test
    fun theWayToStopIsLeftOutOnOpeningSaidOnceAndBroughtBackWithOneTap() {
        val fresh = stoppedFromCap()
        val end = fresh.recording.duration
        val model = opened(fresh)
        assertEquals(end - 1.5, model.timeline.outputDuration, 1e-9)
        assertFalse(model.canUndo)

        model.suggestZoomsOnOpen { report -> analyse(screen(typing = true), report) }
        assertEquals(StudioEditorModel.Note.Prepared(1, endLeftOut = true), model.note)
        assertEquals(end - 1.5, saved.last().timeline.outputDuration, 1e-9)

        model.undoNote()
        assertNull(model.note)
        assertEquals(listOf(EditRange(0.0, end)), model.project.clips)
        assertEquals(emptyList<ZoomSegment>(), model.project.zoomSegments)

        assertEquals(end, opened(saved.last()).timeline.outputDuration, 1e-9)
    }

    @Test
    fun theWayToStopIsSaidWhenThereIsNothingToZoomInOnOrTheAnalysisFails() {
        val still = opened(stoppedFromCap())
        still.suggestZoomsOnOpen { report -> analyse(screen(typing = false), report) }
        assertEquals(StudioEditorModel.Note.Prepared(0, endLeftOut = true), still.note)

        val unreadable = opened(stoppedFromCap())
        unreadable.suggestZoomsOnOpen { throw IOException("unreadable") }
        assertEquals(StudioEditorModel.Note.Prepared(0, endLeftOut = true), unreadable.note)
        unreadable.undoNote()
        val again = opened(saved.last())
        assertEquals(again.project.recording.duration, again.timeline.outputDuration, 1e-9)
    }

    @Test
    fun anAnalysisThatFindsNothingAddsNoUndoStep() {
        val model = model()
        model.suggestZoomsOnOpen { report -> analyse(screen(typing = false), report) }
        assertEquals(StudioEditorModel.ZoomAnalysis.Finished(0), model.analysis)
        assertFalse(model.canUndo)
        assertTrue(saved.single().zoomsSuggested)
    }

    @Test
    fun aFailedAnalysisLeavesTheProjectAlone() {
        val model = model(ZoomSegment(1.0, 3.0, suggested = true))
        model.suggestZooms { throw IOException("unreadable") }
        assertEquals(StudioEditorModel.ZoomAnalysis.Failed, model.analysis)
        assertEquals(listOf(ZoomSegment(1.0, 3.0, suggested = true)), model.project.zoomSegments)
        assertFalse(model.canUndo)
    }

    private val withCamera =
        StudioProject(
            id = "p",
            title = "Studio Recording",
            createdAt = 0,
            recording =
                StudioRecording(12.0, StudioTrack(1080, 2340), StudioTrack(720, 1280), true),
        )
    private val reframing = StudioEditorModel(withCamera, ModelClock().scope) { saved += it }
    private val topLeft = CameraPosition(CameraXPosition.LEFT, CameraYPosition.TOP)

    @Test
    fun aCameraMoveIn16By9OnlyChangesTheWideFile() {
        reframing.showReframe(SocialAspect.WIDE)
        assertEquals(AspectRatio.WIDE, reframing.shown.aspectRatio)

        reframing.changeShown(
            reframing.shown.copy(camera = reframing.shown.camera.copy(position = topLeft))
        )

        assertEquals(topLeft, reframing.shown.camera.position)
        assertEquals(
            mapOf(SocialAspect.WIDE to ReframeOverride(cameraPosition = topLeft)),
            reframing.project.reframes,
        )
        assertEquals(withCamera.camera, reframing.project.camera)
        assertEquals(withCamera.aspectRatio, reframing.project.aspectRatio)
        assertEquals(
            withCamera.reframed(SocialAspect.VERTICAL),
            reframing.project.reframed(SocialAspect.VERTICAL).copy(reframes = emptyMap()),
        )
        assertEquals(listOf(reframing.project), saved)
        reframing.undo()
        assertTrue(reframing.project.reframes.isEmpty())
    }

    @Test
    fun aSliderDragInSquareBecomesOneUndoableChange() {
        reframing.showReframe(SocialAspect.SQUARE)

        reframing.adjustShown(
            reframing.shown.copy(background = reframing.shown.background.copy(padding = 30.0))
        )
        reframing.adjustShown(
            reframing.shown.copy(background = reframing.shown.background.copy(padding = 40.0))
        )

        assertEquals(40.0, reframing.shown.background.padding, 0.0)
        assertTrue(saved.isEmpty())
        reframing.finishAdjusting()
        assertEquals(
            mapOf(SocialAspect.SQUARE to ReframeOverride(padding = 40.0)),
            reframing.project.reframes,
        )
        assertEquals(withCamera.background.padding, reframing.project.background.padding, 0.0)
        assertEquals(1, saved.size)
        reframing.undo()
        assertEquals(withCamera, reframing.project)
    }

    @Test
    fun theOriginalChipEditsTheProjectItself() {
        reframing.showReframe(SocialAspect.VERTICAL)
        reframing.showReframe(null)

        reframing.changeShown(
            reframing.shown.copy(camera = reframing.shown.camera.copy(position = topLeft))
        )

        assertEquals(topLeft, reframing.project.camera.position)
        assertTrue(reframing.project.reframes.isEmpty())
    }

    @Test
    fun reachingTheEndHoldsTheLastFrameLikeAPause() {
        val model = model()
        val calls = mutableListOf<String>()
        model.playback =
            object : PreviewPlayback {
                override fun show(timeline: EditTimeline, output: Double) {}

                override fun seek(output: Double, exact: Boolean) {}

                override fun seekSource(time: Double, exact: Boolean) {}

                override fun play() {
                    calls += "play"
                }

                override fun pause() {
                    calls += "pause"
                }
            }
        model.togglePlay()

        model.ended()

        assertEquals(listOf("play", "pause"), calls)
        assertFalse(model.isPlaying)
        assertEquals(model.timeline.outputDuration, model.outputTime, 0.0)
    }

    @Test
    fun clipsAreNotTrimmableUntilOneIsSelected() {
        val model = model()

        assertNull(model.tool)
        assertNull(model.selectedClip)
        assertNull(model.activeClip)

        model.select(0)

        assertEquals(0, model.selectedClip)
        assertEquals(0, model.activeClip)
    }

    @Test
    fun aTrimGestureBecomesOneUndoStep() {
        val model = model()
        model.select(0)

        model.beginTrim()
        model.trim(0, TrimEdge.START, 4.0)
        model.trim(0, TrimEdge.START, 5.0)
        model.endTrim(0, TrimEdge.START)

        assertEquals(listOf(EditRange(5.0, 20.0)), model.timeline.clips)
        assertTrue(model.canUndo)
        model.undo()
        assertEquals(listOf(EditRange(0.0, 20.0)), model.timeline.clips)
    }

    @Test
    fun splittingKeepsTheClipAtThePlayheadSelected() {
        val model = model()
        model.seek(10.0)
        model.select(0)

        model.split()

        assertEquals(listOf(EditRange(0.0, 10.0), EditRange(10.0, 20.0)), model.timeline.clips)
        assertEquals(1, model.selectedClip)
        assertEquals(1, model.activeClip)
    }

    @Test
    fun undoAndRedoSayWhatTheyChanged() {
        val model = model()
        assertNull(model.undoChange)
        model.splitAt(10.0)
        model.moveClip(1, 0)
        assertEquals(listOf(EditRange(10.0, 20.0), EditRange(0.0, 10.0)), model.timeline.clips)
        assertEquals(TimelineSelection.Clip(0), model.selection)
        assertEquals(StudioChange.MOVE_CLIP, model.undoChange)

        model.undo()

        assertEquals(StudioEditorModel.Note.Undone(StudioChange.MOVE_CLIP), model.note)
        assertEquals(StudioChange.SPLIT, model.undoChange)
        model.redo()
        assertEquals(StudioEditorModel.Note.Redone(StudioChange.MOVE_CLIP), model.note)
        assertNull(model.redoChange)
        model.undo()
        model.undo()
        model.dismissNote()
        model.undo()
        assertNull(model.note)
    }

    @Test
    fun aDraggedZoomIsOneUndoStepAndLeavesThePlayheadAlone() {
        val model = model(ZoomSegment(4.0, 6.0))
        model.seek(5.0)

        model.dragZoom(0, 5.0, 7.0)
        model.dragZoom(0, 8.0, 10.0)
        model.finishAdjusting()

        assertEquals(8.0, model.project.zoomSegments.single().start, 0.0)
        assertEquals(5.0, model.outputTime, 0.0)
        assertEquals(StudioChange.MOVE_ZOOM, model.undoChange)
        model.undo()
        assertEquals(ZoomSegment(4.0, 6.0), model.project.zoomSegments.single())
        assertFalse(model.canUndo)
    }

    @Test
    fun aPickedClipComesUnderThePlayheadByTheShortestWay() {
        val model = model()
        model.splitAt(8.0)
        model.seek(12.0)

        model.select(TimelineSelection.Clip(0))
        assertEquals(8.0, model.outputTime, 0.05)
        assertTrue(model.outputTime < 8.0)

        model.seek(2.0)
        model.select(TimelineSelection.Clip(1))
        assertEquals(8.0, model.outputTime, 0.0)
    }

    @Test
    fun deletingTheSelectedClipReturnsToTheRoot() {
        val model = model()
        model.seek(10.0)
        model.select(0)
        model.split()

        model.deleteSelected()

        assertEquals(listOf(EditRange(0.0, 10.0)), model.timeline.clips)
        assertNull(model.selectedClip)
        assertNull(model.activeClip)
    }

    @Test
    fun panelsCloseBackToTheRootToolRow() {
        val model = model()

        model.choose(StudioEditorModel.Tool.BACKGROUND)
        assertEquals(StudioEditorModel.Tool.BACKGROUND, model.tool)
        model.closePanel()

        assertNull(model.tool)
    }

    @Test
    fun openingAPanelKeepsPlaying() {
        val model = model()
        model.togglePlay()
        assertTrue(model.isPlaying)

        model.choose(StudioEditorModel.Tool.BACKGROUND)

        assertTrue(model.isPlaying)
    }

    @Test
    fun aCutIsHeardAcrossTheJoinAsSoonAsItIsMade() {
        val model = model()
        model.seek(12.0)

        model.cut(listOf(EditRange(6.0, 8.0)))

        assertEquals(listOf(EditRange(0.0, 6.0), EditRange(8.0, 20.0)), model.timeline.clips)
        assertTrue(model.isPlaying)
        assertEquals(4.8, model.outputTime, 1e-9)
        model.played(7.1)
        assertTrue(model.isPlaying)
        model.played(7.2)
        assertFalse(model.isPlaying)

        model.undo()
        assertEquals(listOf(EditRange(0.0, 20.0)), model.timeline.clips)
        assertFalse(model.canUndo)
    }

    @Test
    fun tryingACutChangesNothing() {
        val model = model()

        model.tryCutting(listOf(EditRange(6.0, 8.0)))
        assertEquals(18.0, model.timeline.outputDuration, 1e-9)
        model.played(6.5)
        assertEquals(8.5, model.playheadSource, 1e-9)

        model.pause()
        assertFalse(model.isTrying)
        assertEquals(20.0, model.timeline.outputDuration, 1e-9)
        assertEquals(8.5, model.outputTime, 1e-9)
        assertFalse(model.canUndo)
        assertTrue(saved.isEmpty())
    }

    @Test
    fun cuttingWhatIsBeingHeardDoesNotInterruptIt() {
        val model = model()
        model.tryCutting(listOf(EditRange(6.0, 8.0)))
        model.played(5.5)

        model.cut(listOf(EditRange(6.0, 8.0)))

        assertFalse(model.isTrying)
        assertTrue(model.isPlaying)
        assertEquals(5.5, model.outputTime, 1e-9)
        assertEquals(18.0, model.timeline.outputDuration, 1e-9)
        assertEquals(1, saved.size)
    }

    @Test
    fun anotherChangeEndsTheTrial() {
        val model = model()
        model.tryCutting(listOf(EditRange(6.0, 8.0)))

        model.change(model.history.current.copy(title = "New"))

        assertFalse(model.isTrying)
        assertEquals(20.0, model.timeline.outputDuration, 1e-9)
        assertEquals("New", model.project.title)
    }

    @Test
    fun whatIsBroughtBackIsShown() {
        val model = model()
        model.cut(listOf(EditRange(6.0, 8.0)))
        model.pause()

        model.restore(listOf(EditRange(5.9, 8.1)))

        assertEquals(listOf(EditRange(0.0, 20.0)), model.timeline.clips)
        assertEquals(5.9, model.outputTime, 1e-9)
        model.undo()
        assertEquals(18.0, model.timeline.outputDuration, 1e-9)
    }

    private companion object {
        const val DURATION = 20.0
        const val WIDTH = 90
        const val HEIGHT = 200
        const val FIELD_LEFT = 10
        const val FIELD_TOP = 60
        const val FIELD_WIDTH = 70
        const val FIELD_HEIGHT = 14
        const val FRAMES = 30
        const val HALF = 10
        const val STEP = 0.2
        const val TYPING_FROM = 5
        const val CHARACTERS = 10
    }

    @Test
    fun changingTheSpeedKeepsThePlayheadOnItsMoment() {
        val model = model()
        model.seek(10.0)
        model.changeSpeed(2.0)
        assertEquals(listOf(EditRange(0.0, 20.0, 2.0)), model.project.clips)
        assertEquals(2.0, model.clipSpeed, 0.0)
        assertEquals(5.0, model.outputTime, 1e-9)
        assertEquals(10.0, model.playheadSource, 1e-9)
        model.undo()
        assertEquals(10.0, model.outputTime, 1e-9)
        assertEquals(1.0, model.clipSpeed, 0.0)
    }

    @Test
    fun speedingUpTheQuietPartsIsOneUndoableStep() {
        val model = model()
        model.speedUpQuietParts(listOf(EditRange(4.0, 8.0)))
        assertEquals(17.0, model.timeline.outputDuration, 1e-9)
        model.undo()
        assertEquals(listOf(EditRange(0.0, 20.0)), model.project.clips)
        assertFalse(model.canUndo)
    }
}
