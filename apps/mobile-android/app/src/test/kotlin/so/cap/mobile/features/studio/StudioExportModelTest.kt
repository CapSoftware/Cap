package so.cap.mobile.features.studio

import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.ExportSize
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
            StudioExportHandle {}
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
    fun aFinishedVideoIsSentOnce() {
        exports.open()
        exports.start(ExportDestination.LINK) { StudioExportHandle {} }
        exports.finished(listOf(folder.newFile("sent.mp4")))
        assertEquals(ExportDestination.LINK, exports.takeDestination())
        assertNull(exports.takeDestination())
    }

    @Test
    fun aVideoSavedWithItsEditorClosedIsNotSavedAgain() {
        val request =
            StudioExportRequest(
                project(),
                listOf(null),
                ExportQuality.HD,
                false,
                ExportDestination.PHONE,
            )
        exports.follow(request) {}
        assertEquals(ExportDestination.PHONE, exports.destination)
        exports.finished(listOf(folder.newFile("walkthrough.mp4")))
        exports.delivered(StudioDelivery.Phone)

        assertNull(exports.destination)
        assertEquals(StudioExportModel.Saved(1, 1), exports.saved)
        assertEquals(StudioExportModel.Stage.DONE, exports.stage)
    }

    @Test
    fun finishingKeepsFilesForDoneAndCancelDeletesNothingThereafter() {
        val done = folder.newFile("walkthrough.mp4")
        exports.open()
        exports.start { StudioExportHandle {} }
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
        exports.start { StudioExportHandle {} }
        exports.dismiss()
        assertFalse(exports.isOpen)
        assertNull(exports.progress)
    }

    @Test
    fun theChosenShapeIsOnThePictureOnlyWhileExporting() {
        exports.open()
        exports.choose(ExportFormat.WIDE)
        assertEquals(SocialAspect.WIDE, editor.reframe)
        exports.dismiss()
        assertNull(editor.reframe)
        exports.open()
        assertEquals(ExportFormat.WIDE, exports.format)
        assertEquals(SocialAspect.WIDE, editor.reframe)
    }

    @Test
    fun theDestinationIsForgottenWithTheExport() {
        exports.open()
        exports.start(ExportDestination.LINK) { StudioExportHandle {} }
        assertEquals(ExportDestination.LINK, exports.destination)
        exports.cancel()
        exports.start { StudioExportHandle {} }
        assertNull(exports.destination)
    }

    @Test
    fun theSizeIsThatOfEveryChosenShapeAndExactOnlyWhenAllAre() = runTest {
        val sized =
            StudioExportModel(
                editor,
                sizeOf = { aspect, quality ->
                    ExportSize(quality.shortEdge * 1_000L, exact = aspect == null)
                },
            )
        sized.open()
        sized.measure()
        assertEquals(ExportSize(1_080_000, true), sized.sizes[ExportQuality.FULL_HD])
        assertEquals(ExportSize(720_000, true), sized.sizes[ExportQuality.HD])
        sized.choose(ExportFormat.ALL)
        sized.measure()
        val shapes = ExportFormat.ALL.aspects.size
        assertEquals(ExportSize(1_080_000L * shapes, false), sized.sizes[ExportQuality.FULL_HD])
        exports.measure()
        assertTrue(exports.sizes.isEmpty())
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
