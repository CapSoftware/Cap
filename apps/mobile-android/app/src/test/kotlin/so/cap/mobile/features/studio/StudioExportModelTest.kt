package so.cap.mobile.features.studio

import kotlin.time.Duration.Companion.seconds
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack
import so.cap.mobile.app.ModelClock

class StudioExportModelTest {
    @get:Rule val folder = TemporaryFolder()

    private val clock = ModelClock()
    private val editor =
        StudioEditorModel(
            StudioProject(
                id = "project",
                title = "Walkthrough",
                createdAt = 0,
                recording =
                    StudioRecording(
                        duration = 42.0,
                        screen = StudioTrack(1080, 2340),
                        camera = StudioTrack(720, 1280),
                        microphone = true,
                    ),
            ),
            clock.scope,
        ) {}
    private val exports = StudioExportModel(editor)

    @Test
    fun openingShowsChoicesOverAClosedEditorPanel() {
        editor.choose(StudioEditorModel.Tool.BACKGROUND)
        editor.select(0)

        exports.open()

        assertTrue(exports.isOpen)
        assertEquals(StudioExportModel.Stage.CHOOSING, exports.stage)
        assertEquals(ExportQuality.FULL_HD, exports.quality)
        assertNull(editor.tool)
        assertNull(editor.selectedClip)
        assertNull(exports.progress)
        assertNull(exports.file)
    }

    @Test
    fun progressOnlyMovesWhenTheExporterReportsIt() {
        exports.open()
        exports.start { StudioExportHandle {} }

        assertEquals(0f, exports.progress ?: -1f, 0.001f)
        clock.advance(5.seconds)
        assertEquals(0f, exports.progress ?: -1f, 0.001f)

        exports.progressed(0.62f)

        assertEquals(0.62f, exports.progress ?: -1f, 0.001f)
    }

    @Test
    fun finishingKeepsTheFileForTheDoneActions() {
        val done = folder.newFile("walkthrough.mp4")
        exports.open()
        exports.start { StudioExportHandle {} }

        exports.finished(done)

        assertEquals(StudioExportModel.Stage.DONE, exports.stage)
        assertSame(done, exports.file)
        assertNull(exports.progress)
    }

    @Test
    fun cancellingReachesTheRunningExportAndReturnsToChoices() {
        var cancelled = 0
        exports.open()
        exports.start { StudioExportHandle { cancelled++ } }
        exports.progressed(0.4f)

        exports.cancel()

        assertEquals(1, cancelled)
        assertEquals(StudioExportModel.Stage.CHOOSING, exports.stage)
        assertTrue(exports.isOpen)
        assertNull(exports.progress)
        assertNull(exports.file)
    }

    @Test
    fun aFailureReturnsToChoicesWithoutAFile() {
        exports.open()
        exports.start { StudioExportHandle {} }

        exports.failed()

        assertEquals(StudioExportModel.Stage.CHOOSING, exports.stage)
        assertTrue(exports.isOpen)
        assertNull(exports.progress)
        assertNull(exports.file)
    }

    @Test
    fun aSecondStartWhileExportingDoesNothing() {
        var begins = 0
        exports.open()
        exports.start {
            begins++
            StudioExportHandle {}
        }

        exports.start {
            begins++
            StudioExportHandle {}
        }

        assertEquals(1, begins)
    }

    @Test
    fun dismissingCancelsAndCloses() {
        var cancelled = 0
        exports.open()
        exports.start { StudioExportHandle { cancelled++ } }

        exports.dismiss()

        assertEquals(1, cancelled)
        assertFalse(exports.isOpen)
        assertEquals(StudioExportModel.Stage.CHOOSING, exports.stage)
    }
}
