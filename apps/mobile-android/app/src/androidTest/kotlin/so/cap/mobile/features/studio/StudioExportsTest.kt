package so.cap.mobile.features.studio

import android.content.ContentUris
import android.graphics.Bitmap
import android.graphics.Color
import android.media.MediaMetadataRetriever
import android.net.Uri
import android.provider.MediaStore
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.work.WorkInfo
import java.io.File
import kotlin.math.abs
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.filterIsInstance
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.BackgroundConfiguration
import so.cap.kit.BackgroundSource
import so.cap.kit.HiddenArea
import so.cap.kit.HideBox
import so.cap.kit.HideKey
import so.cap.kit.HideStyle
import so.cap.kit.Rgb
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack
import so.cap.mobile.CapApplication
import so.cap.mobile.FreshAppState
import so.cap.mobile.LIST_HEIGHT
import so.cap.mobile.LIST_ROW
import so.cap.mobile.LIST_WIDTH
import so.cap.mobile.listVideo
import so.cap.mobile.services.StudioExportWorker
import so.cap.mobile.solidVideo

@RunWith(AndroidJUnit4::class)
class StudioExportsTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val projects
        get() = app.services.studioProjects

    private val exports
        get() = app.services.studioExports

    private fun request(seconds: Int): StudioExportRequest {
        val id = projects.create()
        solidVideo(app, "exports", 360, 640, listOf(Color.BLUE to seconds * 1_000L))
            .copyTo(projects.screen(id))
        val project =
            StudioProject(
                id = id,
                title = "Walkthrough",
                createdAt = 0,
                recording = StudioRecording(seconds.toDouble(), StudioTrack(360, 640)),
                background = BackgroundConfiguration(padding = 5.0),
            )
        projects.save(project)
        return StudioExportRequest(project, listOf(null), ExportQuality.HD, motionBlur = false)
    }

    private fun <T> onMain(block: suspend () -> T): T = runBlocking {
        withContext(Dispatchers.Main) { block() }
    }

    private suspend fun finished(from: StudioExports) =
        from.state.filterIsInstance<StudioExportState.Finished>().first()

    private fun saved(id: String) = File(projects.directory(id), "export.json")

    @Test
    fun anExportGoesOnWithoutItsEditorAndLeavesNothingBehind() {
        val request = request(2)

        onMain { exports.start(request, null) }
        val result = runBlocking { finished(exports) }.result

        val file = (result as StudioBatchResult.Done).files.single()
        assertTrue(file.length() > 0)
        runBlocking {
            app.services.workManager.getWorkInfosByTagFlow(StudioExportWorker.TAG).first { all ->
                all.isNotEmpty() && all.all { it.state.isFinished }
            }
        }
        assertFalse(saved(request.project.id).exists())
        onMain { exports.seen() }
        assertNull(exports.state.value)
    }

    @Test
    fun aVideoForThePhoneIsSavedWithoutItsEditor() {
        val request = request(1).copy(destination = ExportDestination.PHONE)

        onMain { exports.start(request, null) }

        assertEquals(StudioDelivery.Phone, runBlocking { finished(exports) }.delivery)
        val name = projects.export(request.project).name
        val saved = videos(name)
        saved.forEach { app.contentResolver.delete(it, null, null) }
        assertEquals(1, saved.size)
        onMain { exports.seen() }
    }

    private fun videos(name: String): List<Uri> {
        val all = MediaStore.Video.Media.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY)
        return checkNotNull(
                app.contentResolver.query(
                    all,
                    arrayOf(MediaStore.Video.Media._ID),
                    "${MediaStore.Video.Media.DISPLAY_NAME} = ?",
                    arrayOf(name),
                    null,
                )
            )
            .use { rows ->
                generateSequence { if (rows.moveToNext()) rows.getLong(0) else null }
                    .map { ContentUris.withAppendedId(all, it) }
                    .toList()
            }
    }

    @Test
    fun anEditorThatClosesWhileItFollowsSomethingHiddenLeavesThatToTheExport() {
        val id = projects.create()
        val seconds = 3
        listVideo(projects.screen(id), rows = 24, seconds) { (it / seconds * 2 * LIST_ROW).toInt() }
        val row = HideBox(0.1, 5.05 * LIST_ROW / LIST_HEIGHT, 0.8, 0.9 * LIST_ROW / LIST_HEIGHT)
        val cover = Rgb(200, 30, 160)
        val project =
            StudioProject(
                id = id,
                title = "Hidden",
                createdAt = 0,
                recording =
                    StudioRecording(seconds.toDouble(), StudioTrack(LIST_WIDTH, LIST_HEIGHT)),
                hidden =
                    listOf(
                        HiddenArea(
                            "row",
                            0.0,
                            seconds.toDouble(),
                            listOf(HideKey(0.0, row, placed = true)),
                            HideStyle.SOLID,
                            cover,
                        )
                    ),
                background = BackgroundConfiguration(BackgroundSource.None, 0.0, 0.0, 0.0),
            )
        projects.save(project)
        val editor = CompletableDeferred<StudioProject>()

        onMain {
            exports.start(
                StudioExportRequest(project, listOf(null), ExportQuality.HD, motionBlur = false),
                null,
                editor,
            )
            assertTrue(exports.state.value is StudioExportState.Running)
            editor.cancel()
        }

        val made = runBlocking { finished(exports) }.result as StudioBatchResult.Done
        val last = lastPicture(made.files.single())
        fun covered(rowsUp: Int): Boolean {
            val y = (5.5 - rowsUp) * LIST_ROW / LIST_HEIGHT * last.height
            val pixel = last.getPixel(last.width / 2, y.toInt())
            return abs(Color.red(pixel) - cover.red) < 24 &&
                abs(Color.green(pixel) - cover.green) < 24 &&
                abs(Color.blue(pixel) - cover.blue) < 24
        }
        assertTrue("The row that moved up by two is covered", covered(rowsUp = 2))
        assertFalse("Its first place is not", covered(rowsUp = 0))
        onMain { exports.seen() }
    }

    private fun lastPicture(file: File): Bitmap =
        MediaMetadataRetriever().use {
            it.setDataSource(file.path)
            checkNotNull(it.getFrameAtTime(2_960_000, MediaMetadataRetriever.OPTION_CLOSEST))
        }

    @Test
    fun anExportThatAndroidStoppedStartsAgain() {
        val request = request(2)
        saved(request.project.id).writeText(so.cap.kit.CapJson.json.encodeToString(request))

        assertTrue(onMain { exports.resume(request.project.id, attempts = 1) })
        assertTrue(runBlocking { finished(exports) }.result is StudioBatchResult.Done)
        onMain { exports.seen() }
    }

    @Test
    fun anExportThatKeepsTakingCapDownIsGivenUp() {
        val request = request(1)
        saved(request.project.id).writeText(so.cap.kit.CapJson.json.encodeToString(request))

        assertFalse(onMain { exports.resume(request.project.id, attempts = 3) })
        assertNull(exports.state.value)
    }

    @Test
    fun cancellingStopsAtOnceAndTakesTheFileAway() {
        val request = request(20)
        val out = projects.export(request.project)

        onMain {
            exports.start(request, null)
            exports.state.first { (it as? StudioExportState.Running)?.fraction ?: 0f > 0 }
            exports.cancel()
            assertNull(exports.state.value)
            assertEquals(emptyList<File>(), checkNotNull(out.parentFile).listFiles()?.toList())
        }
        runBlocking {
            app.services.workManager.getWorkInfosByTagFlow(StudioExportWorker.TAG).first { all ->
                all.none { it.state == WorkInfo.State.RUNNING }
            }
        }
    }
}
