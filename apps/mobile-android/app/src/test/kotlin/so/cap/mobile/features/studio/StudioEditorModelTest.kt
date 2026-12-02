package so.cap.mobile.features.studio

import java.io.IOException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.cancel
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack
import so.cap.kit.ZoomSegment
import so.cap.mobile.app.ModelClock

class StudioEditorModelTest {
    private val clock = ModelClock()
    private val saved = mutableListOf<StudioProject>()

    private fun model(vararg zooms: ZoomSegment) =
        StudioEditorModel(
            StudioProject(
                id = "p",
                title = "Studio Recording",
                createdAt = 0,
                recording = StudioRecording(20.0, StudioTrack(1080, 2340)),
                zoomSegments = zooms.toList(),
            ),
            clock.scope,
        ) {
            saved += it
        }

    @Test
    fun suggestionsArriveWithoutMovingTheSelectedZoom() {
        val model = model(ZoomSegment(10.0, 12.0))
        val found = CompletableDeferred<List<ZoomSegment>>()
        model.suggestZooms { report ->
            report(0.5f)
            found.await()
        }
        assertEquals(StudioEditorModel.ZoomAnalysis.Running(0.5f), model.analysis)
        model.choose(StudioEditorModel.Tool.ZOOM)
        model.selectZoom(0)

        found.complete(listOf(ZoomSegment(2.0, 4.0, suggested = true)))

        assertEquals(
            listOf(ZoomSegment(2.0, 4.0, suggested = true), ZoomSegment(10.0, 12.0)),
            model.project.zoomSegments,
        )
        assertEquals(1, model.selectedZoom)
        assertEquals(StudioEditorModel.ZoomAnalysis.Finished(1), model.analysis)
        assertEquals(model.project, saved.last())
    }

    @Test
    fun aSuggestionIsKeptOrDeletedWithOneTap() {
        val model =
            model(ZoomSegment(1.0, 3.0, suggested = true), ZoomSegment(5.0, 7.0, suggested = true))
        model.choose(StudioEditorModel.Tool.ZOOM)
        model.selectZoom(0)
        model.keepZoom()
        assertEquals(ZoomSegment(1.0, 3.0), model.project.zoomSegments[0])
        assertEquals(0, model.selectedZoom)
        model.selectZoom(1)
        model.deleteZoom()
        assertEquals(listOf(ZoomSegment(1.0, 3.0)), model.project.zoomSegments)
        model.undo()
        model.undo()
        assertTrue(model.project.zoomSegments.all { it.suggested })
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
    fun aFailedAnalysisLeavesTheProjectAlone() {
        val model = model(ZoomSegment(1.0, 3.0, suggested = true))
        model.suggestZooms { throw IOException("unreadable") }
        assertEquals(StudioEditorModel.ZoomAnalysis.Failed, model.analysis)
        assertEquals(listOf(ZoomSegment(1.0, 3.0, suggested = true)), model.project.zoomSegments)
        assertFalse(model.canUndo)
    }
}
