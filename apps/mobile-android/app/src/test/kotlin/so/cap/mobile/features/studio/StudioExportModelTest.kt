package so.cap.mobile.features.studio

import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.SocialAspect
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack
import so.cap.mobile.app.ModelClock

class StudioExportModelTest {
    @get:Rule val folder = TemporaryFolder()
    private val editor = StudioEditorModel(project(), ModelClock().scope) {}
    private val exports = StudioExportModel(editor) { true }

    @Test
    fun openingClosesEditorPanelsAndChoosesTheVisibleAspect() {
        editor.choose(StudioEditorModel.Tool.BACKGROUND)
        editor.showReframe(SocialAspect.SQUARE)
        exports.open()
        assertTrue(exports.isOpen)
        assertNull(editor.tool)
        assertEquals(ExportFormat.SQUARE, exports.format)
        assertEquals(StudioExportModel.Stage.CHOOSING, exports.stage)
    }

    @Test
    fun progressOnlyMovesWhenTheBatchReportsIt() {
        exports.open()
        exports.start {
            assertEquals(listOf<SocialAspect?>(null), it)
            StudioBatch(emptyList())
        }
        assertEquals(ExportProgress(listOf(null), 0, 0f), exports.progress)
        exports.progressed(0, 0.62f)
        assertEquals(ExportProgress(listOf(null), 0, 0.62f), exports.progress)
    }

    @Test
    fun anEditorThatOpensDuringAnExportShowsItAndCanStopIt() {
        var stopped = false
        val request =
            StudioExportRequest(project(), ExportFormat.ALL.aspects, ExportQuality.HD, false)
        exports.follow(request) { stopped = true }
        exports.progressed(1, 0.5f, 42)

        assertTrue(exports.isOpen)
        assertEquals(ExportFormat.ALL, exports.format)
        assertEquals(ExportQuality.HD, exports.quality)
        assertEquals(ExportProgress(ExportFormat.ALL.aspects, 1, 0.5f, 42), exports.progress)
        exports.cancel()
        assertTrue(stopped)
        assertEquals(StudioExportModel.Stage.CHOOSING, exports.stage)
    }

    @Test
    fun finishingKeepsFilesForDoneAndCancelDeletesNothingThereafter() {
        val done = folder.newFile("walkthrough.mp4")
        exports.open()
        exports.start { StudioBatch(emptyList()) }
        exports.finished(listOf(done))
        assertEquals(StudioExportModel.Stage.DONE, exports.stage)
        assertEquals(listOf(done), exports.files)
        assertNull(exports.progress)
    }

    @Test
    fun aPartlyFailedSaveKeepsOnlyTheMissingFilesForRetry() = runBlocking {
        val made = listOf(folder.newFile("one.mp4"), folder.newFile("two.mp4"))
        val failing = StudioExportModel(editor) { it.name != "two.mp4" }
        assertEquals(StudioExportModel.Saved(1, 2), failing.save(made))
        assertEquals(listOf(made[1]), failing.unsaved)
    }

    @Test
    fun dismissingCancelsAndCloses() {
        exports.open()
        exports.start { StudioBatch(emptyList()) }
        exports.dismiss()
        assertFalse(exports.isOpen)
        assertNull(exports.progress)
    }

    private fun project() =
        StudioProject(
            id = "project",
            title = "Walkthrough",
            createdAt = 0,
            recording =
                StudioRecording(42.0, StudioTrack(1080, 2340), StudioTrack(720, 1280), true),
        )
}
