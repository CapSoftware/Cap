package so.cap.mobile.features.studio

import android.content.ContentUris
import android.graphics.Color
import android.net.Uri
import android.provider.MediaStore
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.work.WorkInfo
import java.io.File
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
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack
import so.cap.mobile.CapApplication
import so.cap.mobile.FreshAppState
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
