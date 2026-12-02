package so.cap.mobile.features.studio

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import so.cap.kit.AspectRatio
import so.cap.kit.CameraPosition
import so.cap.kit.CameraXPosition
import so.cap.kit.CameraYPosition
import so.cap.kit.ReframeOverride
import so.cap.kit.SocialAspect
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack
import so.cap.kit.reframed
import so.cap.mobile.app.ModelClock

class StudioEditorModelTest {
    private val initial =
        StudioProject(
            id = "p",
            title = "Studio Recording",
            createdAt = 0,
            recording =
                StudioRecording(12.0, StudioTrack(1080, 2340), StudioTrack(720, 1280), true),
        )
    private val saved = mutableListOf<StudioProject>()
    private val model = StudioEditorModel(initial, ModelClock().scope) { saved += it }
    private val topLeft = CameraPosition(CameraXPosition.LEFT, CameraYPosition.TOP)

    @Test
    fun aCameraMoveIn16By9OnlyChangesTheWideFile() {
        model.showReframe(SocialAspect.WIDE)
        assertEquals(AspectRatio.WIDE, model.shown.aspectRatio)

        model.changeShown(model.shown.copy(camera = model.shown.camera.copy(position = topLeft)))

        assertEquals(topLeft, model.shown.camera.position)
        assertEquals(
            mapOf(SocialAspect.WIDE to ReframeOverride(cameraPosition = topLeft)),
            model.project.reframes,
        )
        assertEquals(initial.camera, model.project.camera)
        assertEquals(initial.aspectRatio, model.project.aspectRatio)
        assertEquals(
            initial.reframed(SocialAspect.VERTICAL),
            model.project.reframed(SocialAspect.VERTICAL).copy(reframes = emptyMap()),
        )
        assertEquals(listOf(model.project), saved)
        model.undo()
        assertTrue(model.project.reframes.isEmpty())
    }

    @Test
    fun aSliderDragInSquareBecomesOneUndoableChange() {
        model.showReframe(SocialAspect.SQUARE)

        model.adjustShown(
            model.shown.copy(background = model.shown.background.copy(padding = 30.0))
        )
        model.adjustShown(
            model.shown.copy(background = model.shown.background.copy(padding = 40.0))
        )

        assertEquals(40.0, model.shown.background.padding, 0.0)
        assertTrue(saved.isEmpty())
        model.finishAdjusting()
        assertEquals(
            mapOf(SocialAspect.SQUARE to ReframeOverride(padding = 40.0)),
            model.project.reframes,
        )
        assertEquals(initial.background.padding, model.project.background.padding, 0.0)
        assertEquals(1, saved.size)
        model.undo()
        assertEquals(initial, model.project)
    }

    @Test
    fun theOriginalChipEditsTheProjectItself() {
        model.showReframe(SocialAspect.VERTICAL)
        model.showReframe(null)

        model.changeShown(model.shown.copy(camera = model.shown.camera.copy(position = topLeft)))

        assertEquals(topLeft, model.project.camera.position)
        assertTrue(model.project.reframes.isEmpty())
    }
}
