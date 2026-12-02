package so.cap.mobile.features.studio

import java.io.File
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

    private val editor =
        StudioEditorModel(
            StudioProject(
                id = "p",
                title = "Studio Recording",
                createdAt = 0,
                recording =
                    StudioRecording(12.0, StudioTrack(1080, 2340), StudioTrack(720, 1280), true),
            ),
            ModelClock().scope,
        ) {}
    private val attempts = mutableListOf<String>()
    private val full = mutableSetOf<String>()
    private val exports =
        StudioExportModel(editor) { file ->
            attempts += file.name
            file.name !in full
        }

    private fun files(): List<File> =
        listOf("Studio 9x16.mp4", "Studio 1x1.mp4", "Studio 16x9.mp4").map { folder.newFile(it) }

    @Test
    fun theSheetOpensOnTheAspectTheEditorIsShowing() {
        editor.showReframe(SocialAspect.SQUARE)

        exports.open()

        assertTrue(exports.isOpen)
        assertEquals(ExportFormat.SQUARE, exports.format)
        exports.choose(ExportFormat.VERTICAL)
        assertEquals(SocialAspect.VERTICAL, editor.reframe)
        exports.choose(ExportFormat.ALL)
        assertEquals(SocialAspect.VERTICAL, editor.reframe)
        assertFalse(exports.canUpload)
        exports.choose(ExportFormat.ORIGINAL)
        assertNull(editor.reframe)
        assertTrue(exports.canUpload)
    }

    @Test
    fun aSecondTapWhileExportingStartsNothingAndCancelStillReachesTheFirst() {
        val first = files()
        var begun = 0
        exports.choose(ExportFormat.ALL)

        exports.start { aspects ->
            begun++
            assertEquals(ExportFormat.ALL.aspects, aspects)
            StudioBatch(aspects.zip(first) { aspect, file -> StudioBatchItem(aspect, file) })
        }
        exports.start {
            begun++
            StudioBatch(emptyList())
        }

        assertEquals(1, begun)
        assertEquals(ExportProgress(ExportFormat.ALL.aspects, 0, 0f), exports.progress)
        exports.progressed(1, 0.5f)
        assertEquals(ExportProgress(ExportFormat.ALL.aspects, 1, 0.5f), exports.progress)
        exports.cancel()
        assertNull(exports.progress)
        first.forEach { assertFalse(it.name, it.exists()) }
    }

    @Test
    fun aPartlyFailedSaveSaysHowManyAndARetrySavesOnlyTheRest() = runBlocking {
        val made = files()
        full += made[2].name
        exports.open()

        assertEquals(StudioExportModel.Saved(2, 3), exports.save(made))

        assertEquals(listOf(made[2]), exports.unsaved)
        assertTrue(exports.isOpen)
        full.clear()
        assertEquals(StudioExportModel.Saved(1, 1), exports.save(exports.unsaved))
        assertEquals(made.map { it.name } + made[2].name, attempts)
        assertTrue(exports.unsaved.isEmpty())
        assertFalse(exports.isOpen)
    }

    @Test
    fun startingAgainForgetsWhatAnEarlierSaveMissed() {
        val made = files()
        full += made[0].name
        runBlocking { exports.save(made) }
        exports.choose(ExportQuality.HD)
        assertTrue(exports.unsaved.isEmpty())
        runBlocking { exports.save(made) }
        assertEquals(listOf(made[0]), exports.unsaved)
        exports.start { StudioBatch(emptyList()) }

        assertTrue(exports.unsaved.isEmpty())
    }

    @Test
    fun eachFileShowsDoneCurrentOrWaiting() {
        val progress = ExportProgress(ExportFormat.ALL.aspects, 1, 0.25f)

        assertEquals(listOf(1f, 0.25f, 0f), (0..2).map(progress::of))
    }
}
