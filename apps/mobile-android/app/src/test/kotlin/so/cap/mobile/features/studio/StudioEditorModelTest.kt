package so.cap.mobile.features.studio

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import so.cap.kit.EditRange
import so.cap.kit.EditTimeline
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack
import so.cap.kit.TrimEdge
import so.cap.mobile.app.ModelClock
import so.cap.mobile.features.edit.PreviewPlayback

class StudioEditorModelTest {
    private val clock = ModelClock()

    private fun model(duration: Double = 42.0): StudioEditorModel =
        StudioEditorModel(
            StudioProject(
                id = "project",
                title = "Walkthrough",
                createdAt = 0,
                recording =
                    StudioRecording(
                        duration = duration,
                        screen = StudioTrack(1080, 2340),
                        camera = StudioTrack(720, 1280),
                        microphone = true,
                    ),
            ),
            clock.scope,
        ) {}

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

        assertEquals(listOf(EditRange(5.0, 42.0)), model.timeline.clips)
        assertTrue(model.canUndo)
        model.undo()
        assertEquals(listOf(EditRange(0.0, 42.0)), model.timeline.clips)
    }

    @Test
    fun splittingKeepsTheClipAtThePlayheadSelected() {
        val model = model()
        model.seek(10.0)
        model.select(0)

        model.split()

        assertEquals(listOf(EditRange(0.0, 10.0), EditRange(10.0, 42.0)), model.timeline.clips)
        assertEquals(1, model.selectedClip)
        assertEquals(1, model.activeClip)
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
    fun aVeryNarrowClipStillHasAPlayheadCentre() {
        assertEquals(5.5f, playheadCentre(5.0f, 5.0f, 6.0f), 0.001f)
        assertEquals(2f, playheadCentre(0.0f, 1.0f, 10.0f), 0.001f)
        assertEquals(9f, playheadCentre(10.0f, 1.0f, 10.0f), 0.001f)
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
    fun openingAPanelPausesPlayback() {
        val model = model()
        model.togglePlay()
        assertTrue(model.isPlaying)

        model.choose(StudioEditorModel.Tool.BACKGROUND)

        assertTrue(!model.isPlaying)
    }
}
